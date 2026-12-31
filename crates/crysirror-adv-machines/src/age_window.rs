// SPDX-License-Identifier: MPL-2.0
//! SYS4 hide-window service. Each frame registers two destinations, but
//! there is just one suspended continuation across all script contexts.
use super::*;
use crysirror_core::service::buttons as b;

#[derive(Serialize, Deserialize, PartialEq)]
enum Phase {
    Hiding,
    Hidden,
    Showing,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Yield {
    phase: Phase,
    module: u32,
    pc: u32,
    waiting: bool,
    #[serde(default)]
    marker: Option<u32>,
    choosing: bool,
    menu: Option<crate::hotspot::Wait>,
}

pub(super) fn enter(s: &mut State) -> Result<()> {
    s.age.advance_clock(0, 0);
    let [hide, show] = s.age.callbacks.window;
    if s.age.window.is_none()
        && let Some(pc) = hide
    {
        s.age.window = Some(Yield {
            phase: Phase::Hiding,
            module: s.module,
            pc: s.pc,
            marker: s.age.marker.take(),
            waiting: std::mem::take(&mut s.scene.waiting),
            choosing: std::mem::take(&mut s.scene.choosing),
            menu: s.menu.wait.take(),
        });
        s.pc = pc;
    } else if let Some(pc) = show {
        let parked = s
            .age
            .window
            .as_mut()
            .context("AGE show without suspended window")?;
        parked.phase = Phase::Showing;
        s.pc = pc;
    }
    Ok(())
}

pub(super) fn finish(s: &mut State) -> Result<()> {
    let y = s
        .age
        .window
        .as_ref()
        .context("EndHWL without suspended window")?;
    ensure!(y.module == s.module, "EndHWL owner mismatch");
    ensure!(y.phase != Phase::Hidden, "EndHWL outside window handler");
    let hiding = y.phase == Phase::Hiding;
    s.pc = y.pc;
    s.menu.invalidate_hit();
    if let Some(table) = &mut s.age.messages.choices.table {
        table.hit = None;
        table.pointer = Some(s.age.controller.pointer);
    }
    s.age.advance_clock(0, 0);
    if hiding {
        s.age.window.as_mut().unwrap().phase = Phase::Hidden;
    } else {
        let y = s.age.window.take().unwrap();
        s.age.marker = y.marker;
        s.scene.waiting = y.waiting;
        s.scene.choosing = y.choosing;
        s.menu.wait = y.menu;
    }
    s.scene.dirty = true;
    Ok(())
}

impl Display {
    pub(crate) fn window_hidden(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|y| y.phase == Phase::Hidden)
    }

    // Service the action before automatic advance and the pointer menu.
    // Consume the trigger even if both handlers take fewer than one tick.
    pub(crate) fn service_window(s: &mut State, keys: &mut u64) -> Result<bool> {
        if s.age.history.viewing() {
            // The text view owns the poll; do not run Auto or Skip.
            return Ok(false);
        }
        let actions = s.age.actions(*keys);
        if s.age.window.is_none()
            && s.age
                .messages
                .choices
                .table
                .as_ref()
                .is_some_and(|t| t.waiting)
        {
            service_table(s, actions, *keys)?;
            *keys = 0;
            return Ok(false);
        }
        if s.age.window.is_none()
            && s.age.messages.choices.active.is_some()
            && (actions & 0x20 == 0 || s.age.callbacks.window[0].is_none())
        {
            service_choice(s, actions)?;
            *keys = 0;
            return Ok(false);
        }
        if s.age.window_hidden() {
            if actions != 0 || *keys & (b::MOUSE_LEFT | b::MOUSE_RIGHT) != 0 {
                *keys = 0;
                if s.age.callbacks.window[1].is_some() {
                    enter(s)?;
                } else {
                    s.age.window.as_mut().unwrap().phase = Phase::Showing;
                    finish(s)?;
                }
            }
            return Ok(false);
        }
        if s.age.window.is_none()
            && (s.scene.waiting || s.scene.choosing)
            && actions & 0x20 != 0
            && s.age.callbacks.window[0].is_some()
        {
            *keys = 0;
            enter(s)?;
            return Ok(false);
        }
        Ok(true)
    }
}

// MAIN.EXE 0.87D @41c3a0/@41c410. Unlike the later hotspot tables the
// choice list is global, while its target PC belongs to the displaying frame.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Choices {
    pub(super) pending: Vec<(String, u32)>,
    active: Option<Selection>,
    #[serde(default)]
    table: Option<ChoiceTable>,
    #[serde(default)]
    cancelled: bool,
}
#[derive(Serialize, Deserialize)]
struct Selection {
    slot: u32,
    start: usize,
    pointer: [i32; 2],
    selected: Option<usize>,
    color: [u8; 4],
}
impl Script {
    pub(super) fn text_choice(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        ensure!(
            self.bytes.starts_with(b"SYS3087"),
            "text choices require SYS3087"
        );
        ensure!(
            s.age.messages.choices.active.is_none(),
            "nested AGE text choice"
        );
        if op == 0x8d {
            let label = self.text(s, a[0])?;
            let dest = self.num(s, a[1])? as u32;
            let (bytes, _, loss) = encoding_rs::SHIFT_JIS.encode(&label);
            ensure!(
                !loss && bytes.len() < 256,
                "AGE choice label must fit in 256 bytes"
            );
            let choices = &mut s.age.messages.choices.pending;
            ensure!(choices.len() < 20, "too many AGE text choices");
            choices.push((label, dest));
            return Ok(Output::Continue);
        }
        let slot = s.age.layout(self.num(s, a[0])?);
        let layout = s
            .scene
            .layouts
            .get_mut(&slot)
            .context("undefined AGE choice layout")?;
        let choices = &s.age.messages.choices.pending;
        ensure!(
            !choices.is_empty() && choices.iter().all(|(_, pc)| *pc < self.end),
            "empty AGE choice list or invalid destination"
        );
        let start = layout.runs.len();
        ensure!(start + choices.len() <= 256, "AGE choice layout capacity");
        let size = if s.size > 0 { s.size } else { 24 };
        let color = s.color.unwrap_or([255; 4]);
        let mut y = layout
            .runs
            .last()
            .map_or(0, |r| r.at[1].saturating_add(r.size + size / 2));
        for (label, _) in choices {
            layout.runs.push(Run {
                text: label.clone(),
                at: [size, y],
                size,
                color,
                font: s.age.font.clone(),
                bold: s.age.bold,
                visible: label.chars().count(),
                ticks_before: 0,
                ruby: None,
                style: Default::default(),
            });
            y = y.saturating_add(size + s.spacing);
        }
        s.age.messages.reset_input();
        s.age.messages.choices.active = Some(Selection {
            slot,
            start,
            pointer: s.age.controller.pointer,
            selected: None,
            color,
        });
        s.scene.waiting = true;
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}
fn service_choice(s: &mut State, actions: u32) -> Result<()> {
    let choices = &mut s.age.messages.choices;
    let sel = choices.active.as_mut().context("no AGE choice active")?;
    let layout = s
        .scene
        .layouts
        .get_mut(&sel.slot)
        .context("missing choice layout")?;
    let rows = layout
        .runs
        .get_mut(sel.start..)
        .context("invalid AGE choice range")?;
    ensure!(
        !rows.is_empty() && rows.len() == choices.pending.len(),
        "invalid AGE choice count"
    );
    let old = sel.selected;
    let pointer = s.age.controller.pointer;
    if sel.pointer != pointer {
        sel.pointer = pointer;
        sel.selected = rows.iter().position(|r| {
            let x = layout.rect[0].saturating_add(r.at[0]);
            let y = layout.rect[1].saturating_add(r.at[1]);
            let end = r.text.chars().fold(x, |x, c| {
                x.saturating_add(crate::scene::cell_width(c, r.size))
            });
            (x..=end).contains(&pointer[0]) && (y..=y.saturating_add(r.size)).contains(&pointer[1])
        });
    }
    if actions & 5 != 0 {
        sel.selected = Some(sel.selected.map_or(0, |i| {
            if actions & 1 != 0 {
                i.saturating_sub(1)
            } else {
                i.saturating_add(1).min(rows.len() - 1)
            }
        }));
    }
    if old != sel.selected {
        for (i, r) in rows.iter_mut().enumerate() {
            r.color = sel.color;
            if Some(i) == sel.selected {
                for (src, tint) in r.color.iter_mut().zip([0u16, 0, 255]) {
                    *src = ((u16::from(*src) * 10 + tint * 6) / 16) as u8;
                }
            }
        }
        s.scene.dirty = true;
    }
    if actions & 0x10 != 0
        && let Some(i) = sel.selected
    {
        s.pc = choices
            .pending
            .get(i)
            .context("invalid AGE choice index")?
            .1;
        layout.runs.truncate(sel.start);
        *choices = Choices::default();
        s.scene.waiting = false;
        s.scene.dirty = true;
    }
    Ok(())
}

// SYS4422: this service runs on the second registry at ctx+0xc72c. A
// hotspot-menu cancel must neither discard its records nor cancel its poll.
// The scripts in the inspected SYS4 corpus contain no registration site
// for this table. Keep the decoded text/target records separate from 0x90.
#[derive(Serialize, Deserialize)]
struct ChoiceTable {
    owner: u32,
    at: u32,
    slot: u32,
    poll: Option<u32>,
    start: usize,
    pointer: Option<[i32; 2]>,
    hit: Option<usize>,
    waiting: bool,
}
impl ChoiceTable {
    fn rect(&self, layout: &Layout, i: usize) -> Option<[i32; 4]> {
        let run = layout.runs.get(self.start.checked_add(i)?)?;
        let width = run.text.chars().fold(0i32, |x, c| {
            x.saturating_add(crate::scene::cell_width(c, run.size))
        });
        Some([
            layout.rect[0].saturating_add(run.at[0]),
            layout.rect[1].saturating_add(run.at[1]),
            width,
            run.size,
        ])
    }
}
fn reset_table(s: &mut State, cancel: bool) {
    let choices = &mut s.age.messages.choices;
    let table = choices.table.take();
    choices.cancelled = cancel && table.is_none();
    if let Some(t) = table {
        if t.waiting {
            s.scene.waiting = false;
        }
        if let Some(layout) = s.scene.layouts.get_mut(&t.slot) {
            let end = t.start.saturating_add(choices.pending.len());
            // A callback may itself have cleared/replaced the page.
            if layout.runs.get(t.start..end).is_some_and(|rows| {
                rows.iter()
                    .zip(&choices.pending)
                    .all(|(run, (label, _))| &run.text == label)
            }) {
                layout.runs.drain(t.start..end);
            }
        }
        s.scene.dirty = true;
    }
    choices.pending.clear();
}
impl Script {
    pub(super) fn choice_table_op(
        &self,
        s: &mut State,
        op: u32,
        at: u32,
        a: [Arg; 11],
    ) -> Result<Output> {
        ensure!(
            s.age.messages.choices.active.is_none(),
            "AGE choice table overlaps a legacy choice"
        );
        if op == 0x96 {
            // 0x416700: cancellation before the first arm is consumed once.
            reset_table(s, true);
            return Ok(Output::Continue);
        }
        ensure!(op == 0x95, "invalid AGE choice table opcode");
        if std::mem::take(&mut s.age.messages.choices.cancelled) {
            return Ok(Output::Continue);
        }
        let slot = s.age.layout(self.num(s, a[0])?);
        let poll = self.num(s, a[1])?;
        ensure!(
            slot < 10 && (poll == -1 || (poll as u32) < self.end),
            "invalid choice-table slot or poll address"
        );
        let poll = (poll >= 0).then_some(poll as u32);
        let choices = &mut s.age.messages.choices;
        if let Some(t) = &mut choices.table {
            // 0x4042b0: returning from the poll re-arms without appending
            // duplicate rows, resetting the cursor or losing the hit.
            ensure!(
                t.owner == s.module && t.at == at && t.slot == slot,
                "nested AGE choice-table wait"
            );
            t.poll = poll;
            t.waiting = true;
        } else {
            let layout = s
                .scene
                .layouts
                .get_mut(&slot)
                .context("undefined AGE choice table layout")?;
            let start = layout.runs.len();
            ensure!(
                choices.pending.len() <= 100
                    && start + choices.pending.len() <= 256
                    && choices.pending.iter().all(|(_, pc)| *pc < self.end),
                "invalid AGE choice table"
            );
            let size = if s.size > 0 { s.size } else { 24 };
            let mut y = layout.cursor[1];
            for (label, _) in &choices.pending {
                layout.runs.push(Run {
                    text: label.clone(),
                    at: [layout.reset[0], y],
                    size,
                    color: s.color.unwrap_or([255; 4]),
                    font: s.age.font.clone(),
                    bold: s.age.bold,
                    visible: label.chars().count(),
                    ticks_before: 0,
                    ruby: None,
                    style: crate::scene::RunStyle::new(s.age.mode, s.age.offset, s.age.effect),
                });
                y = y.saturating_add(size + s.spacing);
            }
            choices.table = Some(ChoiceTable {
                owner: s.module,
                at,
                slot,
                poll,
                start,
                pointer: None,
                hit: None,
                waiting: true,
            });
            s.scene.dirty = true;
        }
        // No advance: the idle callback pushes this same dword offset.
        s.pc = at;
        s.scene.waiting = true;
        Ok(Output::Continue)
    }
}
fn service_table(s: &mut State, actions: u32, keys: u64) -> Result<()> {
    let choices = &mut s.age.messages.choices;
    let table = choices
        .table
        .as_mut()
        .context("missing choice-table wait")?;
    ensure!(
        table.owner == s.module && s.pc == table.at,
        "AGE choice table owner mismatch"
    );
    let layout = s
        .scene
        .layouts
        .get(&table.slot)
        .context("lost AGE choice layout")?;
    let old = table.hit;
    let point = s.age.controller.pointer;
    let n = choices.pending.len();
    if table.pointer != Some(point) {
        table.pointer = Some(point);
        table.hit = (0..n).find(|i| {
            table.rect(layout, *i).is_some_and(|[x, y, w, h]| {
                (x..=x.saturating_add(w)).contains(&point[0])
                    && (y..=y.saturating_add(h)).contains(&point[1])
            })
        });
    }
    if actions & 15 != 0 && n > 0 {
        let delta = if actions & 9 != 0 { n - 1 } else { 1 };
        table.hit = Some(table.hit.map_or(0, |i| (i % n + delta) % n));
    }
    s.scene.dirty |= old != table.hit;
    if (actions & 0x10 != 0 || keys & b::MOUSE_LEFT != 0)
        && let Some(i) = table.hit
    {
        let dest = choices
            .pending
            .get(i)
            .context("invalid AGE choice-table hit")?
            .1;
        reset_table(s, false);
        s.pc = dest;
    } else if let Some(dest) = table.poll {
        // 0x408530: only polling is a call. Selection is a tail jump.
        table.waiting = false;
        s.scene.waiting = false;
        s.call(dest)?;
    }
    Ok(())
}
impl Display {
    pub(super) fn draw_choice_highlight(
        &self,
        scene: &crate::scene::Scene,
        layers: &mut crate::scene::Layers,
    ) {
        let Some(table) = &self.messages.choices.table else {
            return;
        };
        let Some(hit) = table.hit else { return };
        let Some(layout) = scene.layouts.get(&table.slot) else {
            return;
        };
        let Some(rect) = table.rect(layout, hit) else {
            return;
        };
        if rect[2] <= 0 {
            return;
        }
        let Some(mut color) = layout
            .runs
            .get(table.start.saturating_add(hit))
            .map(|r| r.color)
        else {
            return;
        };
        // 0x450070 establishes the highlight opacity. Use the layout's
        // foreground for its tint until the native RGB source is known.
        color[3] = 0x60;
        let mut id = 0x7000_0000u32;
        while layers.contains_key(&id) {
            id += 1;
        }
        layers.insert(
            id,
            serde_json::json!({"id":id,"order":[2001,id],"rect":rect,
            "paint":{"kind":"solid","color":color}}),
        );
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    fn sys4(code: &[u32]) -> Script {
        let mut bytes = b"SYS4422 ".to_vec();
        let n = code.len() as u32;
        for word in [4, 0, 2, 2, 0, 0, 28, 0, n, 0, n, 0, n].iter().chain(code) {
            bytes.extend(word.to_le_bytes());
        }
        Script::new(bytes).unwrap()
    }
    fn setup() -> State {
        let mut s = State::default();
        s.scene.layouts.insert(
            1,
            Layout {
                rect: [30, 50, 320, 160],
                reset: [4, 5],
                cursor: [4, 5],
                ..Default::default()
            },
        );
        s.size = 20;
        s.spacing = 5;
        s
    }
    fn poll(s: &mut State, mut keys: u64) {
        assert!(!Display::service_window(s, &mut keys).unwrap());
        assert_eq!(keys, 0);
    }
    #[test]
    fn cancel_is_one_shot_and_does_not_consume_the_main_registry() {
        let mut s = setup();
        s.menu.register(0, [30, 50, 50, 50], [-1, -1, 6]).unwrap();
        let p = sys4(&[0x96, 0x95, 0, 1, 0, 10, 0x95, 0, 1, 0, u32::MAX, 1]);
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        assert_eq!(s.pc, 6);
        assert!(!s.scene.waiting);
        p.step(&mut s).unwrap();
        assert_eq!(s.pc, 6);
        assert!(s.scene.waiting);
        poll(&mut s, 0);
        assert_eq!(s.pc, 6);
        assert!(s.scene.waiting);
        s.pc = 0;
        p.step(&mut s).unwrap();
        assert!(!s.scene.waiting);
        assert!(!s.age.messages.choices.cancelled);
        s.menu.modal(10, 1, -1).unwrap();
        let frame = crysirror_core::service::InputFrame {
            pointer_x: 35,
            pointer_y: 55,
            ..Default::default()
        };
        assert!(crate::hotspot::Menu::service(&mut s, &frame, b::MOUSE_LEFT).unwrap());
        assert_eq!(s.pc, 6);
        assert!(s.returns.is_empty());
    }
    #[test]
    fn idle_callback_returns_to_wait_and_selection_tail_jumps_after_highlight() {
        let mut s = setup();
        // These are prepared secondary records, not evidence for a SYS4
        // opcode to register them. The decoded sites use 0x90 instead.
        s.age.messages.choices.pending = vec![("A".into(), 6), ("B".into(), 7)];
        s.returns.push(8);
        let p = sys4(&[0x95, 0, 1, 0, 5, 5, 1, 1, 1]);
        p.step(&mut s).unwrap();
        assert_eq!(s.scene.layouts[&1].runs.len(), 2);
        assert!(s.scene.waiting);
        s.age.controller.pointer = [34, 55];
        poll(&mut s, 0);
        assert_eq!(s.pc, 5);
        assert_eq!(s.returns, [8, 0]);
        assert!(!s.scene.waiting);
        let mut layers = s.scene.layers([400, 240]);
        s.age.draw_choice_highlight(&s.scene, &mut layers);
        let layer = layers
            .values()
            .find(|v| v["paint"]["kind"] == "solid")
            .unwrap();
        assert_eq!(layer["paint"]["color"][3], 0x60);
        assert_eq!(layer["rect"], serde_json::json!([34, 55, 10, 20]));
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        assert_eq!(s.pc, 0);
        assert_eq!(s.scene.layouts[&1].runs.len(), 2);
        poll(&mut s, b::DOWN);
        assert_eq!(s.age.messages.choices.table.as_ref().unwrap().hit, Some(1));
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        poll(&mut s, b::ENTER);
        assert_eq!(s.pc, 7);
        assert_eq!(s.returns, [8]);
        assert!(s.age.messages.choices.table.is_none());
        assert!(s.age.messages.choices.pending.is_empty());
        assert!(s.scene.layouts[&1].runs.is_empty());
        assert!(!s.scene.waiting);
    }
    #[test]
    fn active_wait_round_trips_and_click_keeps_the_callers_return_stack() {
        let mut s = setup();
        s.returns.push(7);
        s.age.messages.choices.pending = vec![("ONE".into(), 5), ("TWO".into(), 6)];
        let p = sys4(&[0x95, 0, 1, 0, u32::MAX, 1, 1, 1]);
        p.step(&mut s).unwrap();
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        poll(&mut s, b::MOUSE_LEFT);
        assert!(s.scene.waiting);
        s.age.controller.pointer = [36, 84];
        poll(&mut s, b::MOUSE_LEFT);
        assert_eq!((s.pc, s.returns), (6, vec![7]));
        assert!(!s.scene.waiting);
    }
    #[test]
    fn invalid_callback_is_rejected_before_layout_mutation() {
        let mut s = setup();
        let p = sys4(&[0x95, 0, 1, 0, 5]);
        assert!(p.step(&mut s).is_err());
        assert!(s.scene.layouts[&1].runs.is_empty());
        assert!(!s.scene.waiting);
    }
}
