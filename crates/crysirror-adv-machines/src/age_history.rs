// SPDX-License-Identifier: MPL-2.0
//! Scrollback is VM state, independent of the cross-session read database.
//! Script operands refer to records, including invisible metadata and breaks.
use super::*;
use crate::scene::{RunStyle, cell_width};
use crysirror_core::service::buttons as b;

const LIMIT: usize = 262144;
#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Record {
    Row(Run),
    Reading(char),
    Break,
    Data(i32, i32),
    Voice(usize, i32, i32),
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct History {
    suppressed: bool,
    #[serde(default)]
    view: View,
    entries: Vec<(u32, usize)>,
    records: Vec<Record>,
    bytes: usize,
}

impl History {
    pub(super) fn valid(&self) -> bool {
        self.view.index.is_none_or(|i| i < self.entries.len())
            && self.entries.len() <= LIMIT
            && self.records.len() <= LIMIT
            && self
                .entries
                .iter()
                .all(|&(slot, start)| slot < 10 && start <= self.records.len())
            && self.entries.windows(2).all(|w| w[0].1 < w[1].1)
            && self.bytes <= 16 << 20
            && self.records.iter().all(|r| match r {
                Record::Row(run) => run.valid(),
                Record::Voice(channel, ..) => *channel < 3,
                _ => true,
            })
            && self.bytes
                == self
                    .records
                    .iter()
                    .map(|r| match r {
                        Record::Row(run) => run.bytes(),
                        _ => 0,
                    })
                    .sum::<usize>()
    }
    pub(super) fn start(&mut self, slot: u32) -> Result<()> {
        if self.suppressed {
            return Ok(());
        }
        let first = self.records.len();
        // Navigation skips repeated entries at the same record offset.
        if let Some(last) = self.entries.last_mut()
            && last.1 == first
        {
            last.0 = slot;
        } else {
            ensure!(self.entries.len() < LIMIT, "AGE history index limit");
            self.entries.push((slot, first));
        }
        Ok(())
    }
    pub(super) fn push(&mut self, record: Record) -> Result<()> {
        if !self.suppressed {
            ensure!(self.records.len() < LIMIT, "AGE history record limit");
            if let Record::Row(r) = &record {
                ensure!(
                    r.bytes() <= (16 << 20) - self.bytes,
                    "AGE history text limit"
                );
                self.bytes += r.bytes();
            }
            self.records.push(record);
        }
        Ok(())
    }
    fn entry(&self, delta: i32) -> (i32, i32) {
        self.view
            .index
            .or_else(|| self.entries.len().checked_sub(1))
            .and_then(|i| i.checked_add_signed(delta as isize))
            .and_then(|i| self.entries.get(i))
            .map(|&(layout, start)| (layout as i32, start as i32))
            .unwrap_or((-1, -1))
    }
    fn group(&self, start: usize) -> &[Record] {
        let next = self.entries.partition_point(|&(_, index)| index <= start);
        let end = self.entries.get(next).map_or(self.records.len(), |e| e.1);
        self.records.get(start..end).unwrap_or_default()
    }
}

impl Script {
    pub(super) fn history_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let num = |i: usize| self.num(s, a[i]);
        let key = |i: usize| self.key(a[i], false);
        match op {
            0x82 | 0x1d1 => return self.render_group(s, op, a),
            0x1c5 | 0x2c2 => {
                let out = self.key(a[0], true)?;
                // The layout operand is not read by either native handler.
                let records = s.age.history.group(num(2)? as usize);
                let limit = num(3)?;
                let (flags, ending) = if op == 0x2c2 {
                    (num(4)?, self.text(s, a[5])?)
                } else {
                    (0, "．．．".to_string())
                };
                let value = read_group(records, limit, flags, &ending)?;
                ensure!(
                    value.len() <= 65536
                        && (s.strings.len() < 65536 || s.strings.contains_key(&out)),
                    "AGE history string capacity"
                );
                s.strings.insert(out, value);
            }
            0x84 => {
                let direction = num(0)?.signum();
                if s.age.history.step_view(direction)? {
                    return Ok(Output::Frame);
                }
            }
            0x85 => {
                let h = &mut s.age.history;
                h.view = View::default();
                h.entries.clear();
                h.records.clear();
                h.bytes = 0;
            }
            0x1bb => s.age.history.suppressed = num(0)? == 0,
            0x83 | 0x1d0 => {
                let (slot, index) = s.age.history.entry(if op == 0x83 { 0 } else { num(2)? });
                let offset = usize::from(op == 0x83);
                if offset != 0 {
                    s.put(key(0)?, s.age.history.view.direction)?;
                }
                s.put(key(offset)?, slot)?;
                s.put(key(offset + 1)?, index)?;
            }
            0x1d2 => {
                let record = Record::Data(num(0)?, num(1)?);
                s.age.history.push(record)?;
            }
            0x1d3 | 0x1d4 | 0x2f3 => {
                let extended = op == 0x2f3;
                let index = num(if extended { 4 } else { 3 })?;
                ensure!(
                    index >= 0 || !self.bytes.starts_with(b"SYS4424"),
                    "negative history index on SYS4424"
                );
                // The direction operand isn't consulted by these lookups.
                let records = s.age.history.group(index as usize);
                if op == 0x1d3 {
                    let kind = num(4)?;
                    let found = records.iter().find_map(|r| match r {
                        Record::Data(k, value) if *k == kind => Some(*value),
                        _ => None,
                    });
                    s.put(key(0)?, i32::from(found.is_some()))?;
                    if let Some(value) = found {
                        s.put(key(1)?, value)?;
                    }
                } else {
                    let channel = if extended { num(5)? as usize } else { 0 };
                    let (id, argument) = records
                        .iter()
                        .rev()
                        .find_map(|r| match r {
                            Record::Voice(n, id, arg) if *n == channel => Some((*id, *arg)),
                            _ => None,
                        })
                        .unwrap_or((-1, -1));
                    s.put(key(0)?, id)?;
                    s.put(key(1)?, argument)?;
                    if extended {
                        // The retained voice pan comes from a different bank
                        // than live mixer pan. Its initializer clears all slots.
                        s.put(key(2)?, 0)?;
                    }
                }
            }
            _ => unreachable!(),
        }
        Ok(Output::Continue)
    }
}

// SYS4413 @425820/@425cf0. The history vector stores one secondary
// record per ruby character, ordered immediately after its base row.
fn read_group(records: &[Record], limit: i32, flags: i32, ending: &str) -> Result<String> {
    let (open, close) = if flags & 2 != 0 {
        ("（", "）")
    } else if flags & 4 != 0 {
        ("《", "》")
    } else {
        ("", "")
    };
    let mut reading = false;
    let mut text = String::new();
    for record in records {
        if reading && !matches!(record, Record::Reading(_)) {
            text.push_str(close);
            reading = false;
        }
        match record {
            Record::Row(run) => text.push_str(&run.text),
            Record::Reading(c) if flags & 1 != 0 => {
                if !reading {
                    text.push_str(open);
                }
                reading = true;
                text.push(*c);
            }
            _ => {}
        }
    }
    // AGE writes the closing mark at the first subsequent non-ruby
    // record, not at end of input. Byte counts refer to the CP932 bank.
    if ending.is_empty() || limit < 0 {
        return Ok(text);
    }
    let cap = (limit as usize).saturating_mul(2);
    let (bytes, _, loss) = encoding_rs::SHIFT_JIS.encode(&text);
    ensure!(!loss, "history outside CP932");
    if bytes.len() <= cap {
        return Ok(text);
    }
    let (suffix, _, loss) = encoding_rs::SHIFT_JIS.encode(ending);
    ensure!(
        !loss && suffix.len() <= cap,
        "invalid AGE history ending for limit {limit}"
    );
    // A half character cannot be represented by a Rust string. Preserve
    // complete CP932 characters only, even when the cut splits one.
    let mut pos = 0;
    let mut whole = 0;
    while pos < cap - suffix.len() {
        pos += if matches!(bytes[pos],0x81..=0x9f|0xe0..=0xfc) {
            2
        } else {
            1
        };
        if pos <= cap - suffix.len() {
            whole = pos;
        }
    }
    let mut out = sjis(&bytes[..whole])?;
    out.push_str(ending);
    Ok(out)
}

fn rgb(value: i32) -> [u8; 4] {
    let [_, r, g, b] = value.to_be_bytes();
    [r, g, b, 255]
}

impl Script {
    // 0x82 redraws a page in place; 0x1d1 uses the *current* font size and
    // flow, keeping only the recorded hard and automatic line breaks.
    fn render_group(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let slot = self.num(s, a[0])? as u32;
        let index = self.num(s, a[1])? as usize;
        let flags = self.num(s, a[2])?;
        // 451530 and 4526C0 check the record before indexing a layout.
        // The empty-history pair returned by 83/1D0 is (-1, -1).
        let records = s.age.history.group(index);
        if records.is_empty() {
            return Ok(Output::Continue);
        }
        ensure!(slot < 10, "invalid AGE history layout");
        let redraw = op == 0x82;
        let legacy = &self.bytes[..7] < b"SYS4433".as_slice();
        let current = s.color.unwrap_or([255; 4]);
        let current_effect = rgb(s.age.effect as i32);
        let override_colors = flags & 2 != 0;
        let (mut text, mut effect) = if override_colors {
            (rgb(self.num(s, a[3])?), rgb(self.num(s, a[4])?))
        } else {
            (current, current_effect)
        };
        let mut previous = (current, current_effect);
        let layout = s
            .scene
            .layouts
            .get_mut(&slot)
            .context("missing history layout")?;
        let size = if s.size > 0 { s.size } else { 24 };
        let vertical = s.age.messages.vertical(slot);
        let axis = usize::from(vertical);
        let mut xy = layout.cursor;
        // 3.35E @439c80 and 3.37C @43a2b0 draw History into the
        // layout surface, just as the page redraw does. They restore
        // each complete string's background before painting the record.
        let surface = (redraw || matches!(&self.bytes[..7], b"SYS3335" | b"SYS3288" | b"SYS3290"))
            && self.routes_text_to_surface(&mut s.age.messages, slot);
        if surface {
            s.age
                .messages
                .begin_surface_redraw(slot, flags & 4 != 0, !redraw);
        }
        let mut bytes = 0;
        let mut runs = Vec::new();
        for record in records {
            match record {
                Record::Break if !redraw => {
                    xy = layout.next_line(xy, size.saturating_add(s.spacing), vertical);
                }
                Record::Row(source) => {
                    bytes += source.bytes();
                    ensure!(bytes <= 65536 && runs.len() < 256, "AGE redraw capacity");
                    let mut run = source.clone();
                    if !redraw {
                        run.at = xy;
                        run.size = size;
                        for c in run.text.chars() {
                            xy[axis] = xy[axis].saturating_add(cell_width(c, size));
                        }
                    } else if legacy && override_colors {
                        if previous.0 != source.color {
                            text = source.color;
                        }
                        if previous.1 != source.style.color {
                            effect = source.style.color;
                        }
                        previous = (source.color, source.style.color);
                    } else if !legacy && !override_colors {
                        text = source.color;
                        effect = source.style.color;
                    }
                    run.font = s.age.font.clone();
                    run.bold = s.age.bold;
                    run.color = text;
                    let mode = if legacy && redraw {
                        source.style.mode
                    } else {
                        s.age.mode
                    };
                    run.style = RunStyle::new(mode, s.age.offset, 0);
                    run.style.color = effect;
                    run.style.surface = surface;
                    run.style.vertical = vertical;
                    run.style.padding = s.age.messages.padding();
                    if let Some(ruby) = &mut run.ruby {
                        if !legacy {
                            ruby.shift = self.ruby_baseline(&s.age, mode, !redraw)?;
                        }
                        ruby.font = s.age.ruby_font.clone();
                        ruby.size = if s.age.ruby_size > 0 {
                            s.age.ruby_size
                        } else {
                            8
                        };
                    }
                    run.ticks_before = 0;
                    run.visible = if flags & 4 == 0 { run.ticks() } else { 0 };
                    runs.push(run);
                }
                _ => {}
            }
        }
        layout.redraw = Some((layout.runs.len(), runs));
        s.age.messages.align(slot, layout);
        s.scene.dirty = true;
        let voices = records.iter().filter_map(|r| match r {
            Record::Voice(n, id, variant) if flags & 8 != 0 => Some((*n, *id as u32, *variant)),
            _ => None,
        });
        if let Some((ch, file)) = s.age.messages.replay(voices) {
            s.age.sounds.insert(ch, file);
            return Ok(Output::ResetSfx(ch));
        }
        Ok(Output::Continue)
    }
}

// SYS3288 @416140, @408a50. The view is an overlay: its redraw runs
// CALLBACK_TEXT.BIN in a child frame, with the caller's input poll parked.
#[derive(Default, Serialize, Deserialize)]
struct View {
    index: Option<usize>,
    direction: i32,
    pending: bool,
    caller: Option<Parked>,
}
#[derive(Serialize, Deserialize)]
struct Parked {
    depth: usize,
    waiting: bool,
    menu: Option<crate::hotspot::Wait>,
}
impl History {
    pub(super) fn viewing(&self) -> bool {
        self.view.index.is_some()
    }
    fn step_view(&mut self, direction: i32) -> Result<bool> {
        let Some(last) = self.entries.len().checked_sub(1) else {
            return Ok(false);
        };
        let here = self.view.index.unwrap_or(last);
        if !self.viewing() {
            ensure!(
                direction != 0,
                "AGE 0x84 with zero outside text view never completes"
            );
            if direction > 0 {
                return Ok(false);
            }
        }
        let message = |i: usize| {
            self.group(self.entries[i].1)
                .iter()
                .any(|r| matches!(r,Record::Row(run) if !run.text.is_empty()))
        };
        let next = if direction < 0 {
            (0..here).rev().find(|&i| message(i)).unwrap_or(here)
        } else if direction > 0 {
            (here + 1..last).find(|&i| message(i)).unwrap_or(last)
        } else {
            last
        };
        let active = direction < 0 || next != last;
        self.view.direction = if active { direction } else { 0 };
        self.view.index = active.then_some(next);
        self.view.pending = true;
        Ok(true)
    }
}
impl Display {
    pub(crate) fn poll_text_view(
        s: &mut State,
        catalog: Option<&Catalog>,
        keys: &mut u64,
    ) -> Result<bool> {
        let h = &s.age.history;
        if h.view.caller.is_some() {
            return Ok(false);
        }
        if !h.view.pending {
            if !s.scene.waiting || s.age.window.is_some() {
                return Ok(false);
            }
            let viewing = h.viewing();
            let actions = s.age.actions(*keys);
            let direction = if actions & (1 << 3) != 0 {
                -1
            } else if actions & (1 << 1) != 0 {
                1
            } else {
                0
            };
            if !viewing {
                if direction >= 0 || s.age.marker.is_none() {
                    return Ok(false);
                }
                let Some(c) = catalog else { return Ok(false) };
                let enabled = c.setting("REDRAWTEXTONKEY")?.map_or(true, |v| v == b"1");
                if !enabled {
                    return Ok(false);
                }
            } else if direction == 0 && *keys & (b::MOUSE_LEFT | b::ENTER | b::SPACE) == 0 {
                *keys = 0;
                return Ok(false);
            }
            if !s.age.history.step_view(direction)? {
                return Ok(false);
            }
        }
        let c = catalog.context("AGE text view needs CALLBACK_TEXT.BIN catalog")?;
        let id = c.bytes[c.records..]
            .chunks_exact(80)
            .take(c.count as usize)
            .position(|r| {
                r[..64]
                    .split(|&v| v == 0)
                    .next()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(b"CALLBACK_TEXT.BIN")
            })
            .context("missing AGE CALLBACK_TEXT.BIN")?;
        ensure!(s.frames.len() < 64, "AGE text view frame overflow");
        let view = &mut s.age.history.view;
        view.pending = false;
        view.caller = Some(Parked {
            depth: s.frames.len(),
            waiting: std::mem::take(&mut s.scene.waiting),
            menu: s.menu.wait.take(),
        });
        let frame = Frame::take(s);
        s.frames.push(frame);
        s.module = id as u32;
        s.pc = 0;
        *keys = 0;
        Ok(true)
    }
    pub(super) fn finish_text_callback(s: &mut State) {
        let view = &mut s.age.history.view;
        if view
            .caller
            .as_ref()
            .is_some_and(|p| p.depth == s.frames.len())
        {
            let caller = view.caller.take().unwrap();
            s.scene.waiting = caller.waiting || view.index.is_some();
            s.menu.wait = caller.menu;
            s.scene.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn script(rev: &[u8; 8], code: &[u32]) -> Script {
        let n = code.len() as u32;
        let mut bytes = rev.to_vec();
        for word in [4, 0, 2, 2, 0, 0, 28, 0, n, 0, n, 0, n].iter().chain(code) {
            bytes.extend(word.to_le_bytes());
        }
        Script::new(bytes).unwrap()
    }
    fn run(s: &mut State, code: &[u32]) -> Result<Output> {
        let p = script(b"SYS4448 ", code);
        s.pc = 0;
        let out = p.step(s)?;
        assert_eq!(s.pc as usize, code.len());
        Ok(out)
    }
    fn window(s: &mut State, slot: u32, width: u32) {
        run(s, &[0x70, 0, slot, 0, width, 0, 200, 0, 12, 0, 18]).unwrap();
    }
    #[test]
    fn retained_text_uses_cp932_limits_and_only_explicit_ruby_marks() {
        let mut s = State::default();
        window(&mut s, 1, 600);
        let p = script(b"SYS4413 ", &[1]);
        p.publish_text(&mut s, 1, "東京", "とうきょう").unwrap();
        p.publish_text(&mut s, 1, "ab日本語", "").unwrap();
        run(&mut s, &[0x71, 0, 1]).unwrap();
        p.publish_text(&mut s, 1, "other", "").unwrap();
        run(&mut s, &[0x1c5, 5, 1, 0, 99, 0, 0, 0, 5]).unwrap();
        assert_eq!(s.strings[&1], "東京．．．");
        run(&mut s, &[0x2c2, 5, 1, 0, 99, 0, 0, 0, 1, 0, 7, 5, 2]).unwrap();
        assert_eq!(s.strings[&1], "東京（とうきょう）ab日本語");
        s.strings.insert(2, "..".into());
        run(&mut s, &[0x2c2, 5, 1, 0, 99, 0, 0, 0, 4, 0, 0, 5, 2]).unwrap();
        assert_eq!(s.strings[&1], "東京ab..");
        run(&mut s, &[0x1c5, 5, 1, 0, 99, 0, u32::MAX, 0, 5]).unwrap();
        assert_eq!(s.strings[&1], "");
    }
    #[test]
    fn config_redraw_preserves_live_runs_and_history_reflows_only_breaks() {
        let mut s = State::default();
        window(&mut s, 1, 48);
        let p = script(b"SYS4433 ", &[1]);
        s.size = 24;
        p.publish_text(&mut s, 1, "一二三", "").unwrap();
        s.size = 22;
        s.spacing = 8;
        s.age.mode = 3;
        run(&mut s, &[0x82, 0, 1, 0, 0, 0, 2, 0, 0x123456, 0, 0xaa1122]).unwrap();
        let layout = &s.scene.layouts[&1];
        assert_eq!(layout.cursor, [24, 24]);
        assert_eq!(layout.runs[0].color, [255; 4]);
        let rows = layout.published().collect::<Vec<_>>();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].size, 24);
        assert_eq!(rows[0].style.mode, 3);
        assert_eq!(rows[0].style.color, [0xaa, 0x11, 0x22, 255]);
        assert_eq!(rows[0].color, [0x12, 0x34, 0x56, 255]);
        p.publish_text(&mut s, 1, "四", "").unwrap();
        assert_eq!(s.scene.layouts[&1].published().count(), 3);
        window(&mut s, 2, 12);
        run(&mut s, &[0x1d1, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        let rows = s.scene.layouts[&2].published().collect::<Vec<_>>();
        assert_eq!(rows[0].text, "一二");
        assert_eq!(rows[0].size, 22);
        assert_eq!(rows[1].at, [0, 30]);
        assert_eq!(rows[2].at, [22, 30]);
        assert_eq!(s.color, None);
        run(&mut s, &[0x1d1, 0, 2, 0, 0, 0, 4, 0, 0, 0, 0]).unwrap();
        assert!(s.scene.layouts[&2].published().all(|r| r.visible == 0));
    }
    #[test]
    fn text_view_callback_preserves_parent_locals_and_adv_wait() {
        let mut s = State::default();
        window(&mut s, 1, 120);
        let p = script(b"SYS3288 ", &[1]);
        p.publish_text(&mut s, 1, "A", "").unwrap();
        run(&mut s, &[0x71, 0, 1]).unwrap();
        p.publish_text(&mut s, 1, "B", "").unwrap();
        let mut c = Catalog {
            opened: Default::default(),
            save_header: vec![0; 0x12c],
            appends: Default::default(),
            bytes: vec![0; 160],
            archives: 1,
            count: 2,
            records: 0,
        };
        c.bytes[80..97].copy_from_slice(b"CALLBACK_TEXT.BIN");
        s.ints.insert(LOCAL, 7);
        s.scene.waiting = true;
        run(&mut s, &[0x84, 0, u32::MAX]).unwrap();
        assert!(Display::poll_text_view(&mut s, Some(&c), &mut 0).unwrap());
        assert_eq!(s.module, 1);
        assert!(!s.ints.contains_key(&LOCAL));
        run(&mut s, &[0x83, 3, 1, 3, 2, 3, 3]).unwrap();
        assert_eq!((s.ints[&1], s.ints[&2], s.ints[&3]), (-1, 1, 0));
        s.pc = 0;
        script(b"SYS3288 ", &[2]).step(&mut s).unwrap();
        assert_eq!((s.module, s.pc, s.ints[&LOCAL]), (0, 3, 7));
        assert!(s.scene.waiting);
        let mut keys = b::MOUSE_LEFT;
        assert!(Display::poll_text_view(&mut s, Some(&c), &mut keys).unwrap());
        assert_eq!(keys, 0);
        assert!(!s.age.history.viewing());
        assert_eq!(s.age.history.entry(0), (1, 1));
    }
    #[test]
    fn batch_reveals_across_operand_boundary_and_rewinds_without_losing_text() {
        let mut s = State::default();
        window(&mut s, 1, 120);
        s.scene.glyph_ms = 10;
        let p = script(b"SYS4448 ", &[1]);
        run(&mut s, &[0x300, 0, 1, 0, 7, 0, 900]).unwrap();
        run(&mut s, &[0x303, 0, 1, 0, 1, 0, 60]).unwrap();
        run(&mut s, &[0x304]).unwrap();
        p.publish_text(&mut s, 1, "A", "").unwrap();
        p.publish_text(&mut s, 1, "BC", "").unwrap();
        assert!(s.scene.revealing.is_none());
        assert!(s.scene.layers([320, 240]).is_empty());
        run(&mut s, &[0x305]).unwrap();
        assert_eq!(s.age.messages.row_offset(1, 0), 42);
        assert!(
            !s.scene
                .resume(20, &Default::default(), 0, [320, 240], &mut s.pc)
                .unwrap()
        );
        let visible = |s: &State| {
            s.scene.layouts[&1]
                .runs
                .iter()
                .map(|r| r.visible)
                .collect::<Vec<_>>()
        };
        assert_eq!(visible(&s), [1, 1]);
        assert!(
            s.scene
                .layers([320, 240])
                .values()
                .any(|l| l["rect"][0] == 54)
        );
        run(&mut s, &[0x301, 0, 1]).unwrap();
        assert_eq!(visible(&s), [0, 0]);
        assert_eq!(s.scene.revealing, Some((1, 0)));
        assert!(
            s.scene
                .resume(30, &Default::default(), 0, [320, 240], &mut s.pc)
                .unwrap()
        );
        assert_eq!(visible(&s), [1, 2]);
    }
    #[test]
    fn pageless_poll_releases_held_voice_without_marking_page_read() {
        let mut s = State::default();
        s.age.callbacks.boundary = Some(3);
        s.age.messages.refresh_read(true, true, false);
        run(&mut s, &[0xc4, 0, 33]).unwrap();
        assert!(s.age.messages.due(0, [false; 3]).is_empty());
        run(&mut s, &[0xfa]).unwrap();
        assert!(s.scene.waiting);
        assert_eq!(s.age.marker, None);
        assert_eq!(s.age.messages.due(0, [false; 3]), [(12, 33)]);
        assert!(
            !s.scene
                .resume(100, &Default::default(), 0, [320, 240], &mut s.pc)
                .unwrap()
        );
        assert!(
            s.scene
                .resume(1, &Default::default(), b::MOUSE_LEFT, [320, 240], &mut s.pc)
                .unwrap()
        );
        s.age.completed_page(1);
        assert!(s.age.pending_read.is_empty());
        s.age.messages.input(0, 1 << 6, false, false, false, 0);
        run(&mut s, &[0xfa]).unwrap();
        assert!(!s.scene.waiting);
    }
    #[test]
    fn lines_follow_revealed_rows_and_glyph_padding_does_not_move_the_baseline() {
        let mut s = State::default();
        window(&mut s, 1, 24);
        run(
            &mut s,
            &[0x25c, 0, 0, 0, 2, 0, 28, 0, 17, 0, 4, 0, 9, 0, 20, 0, 1],
        )
        .unwrap();
        run(&mut s, &[0x25d, 0, 1, 0, 401, 0, 3]).unwrap();
        run(&mut s, &[0x25e, 0, 0, 0, 5, 0, 10, 0, 128, 0, 0x123456]).unwrap();
        run(&mut s, &[0x25f, 0, 0, 0, 0, 0, 0, 0, 0xffffff]).unwrap();
        run(&mut s, &[0x260, 0, 2, 0, 0, 0, 2, 0, 2]).unwrap();
        run(&mut s, &[0x261, 0, 1]).unwrap();
        s.scene.glyph_ms = 10;
        script(b"SYS4443 ", &[1])
            .publish_text(&mut s, 1, "一二", "")
            .unwrap();
        assert!(s.age.effect_rect(401).is_none());
        assert!(
            !s.scene
                .resume(10, &Default::default(), 0, [320, 240], &mut s.pc)
                .unwrap()
        );
        Display::publish_lines(&mut s, false).unwrap();
        assert_eq!(s.age.effect_rect(401), Some([14, 46, 20, 1]));
        assert_eq!(s.age.effect_rect(402), None);
        let layer = s.scene.layers([320, 240]);
        let text = layer
            .values()
            .find(|v| v["paint"]["kind"] == "glyph_run")
            .unwrap();
        assert_eq!(text["rect"][0], 10);
        assert_eq!(text["paint"]["glyphs"][0]["baseline"][0], 2);
        assert_eq!(text["paint"]["glyphs"][0]["baseline"][1], 26);
        assert!(
            s.scene
                .resume(10, &Default::default(), 0, [320, 240], &mut s.pc)
                .unwrap()
        );
        Display::publish_lines(&mut s, false).unwrap();
        assert_eq!(s.age.effect_rect(402), Some([14, 70, 20, 1]));
        let paths = BTreeMap::from([(17, ("line".to_string(), [128, 128]))]);
        let mut images = crate::scene::Layers::new();
        s.age.draw_objects(&mut images, &paths);
        assert_eq!(images[&401]["paint"]["tint"][3], 0);
        s.age.animate_objects(15);
        s.age.draw_objects(&mut images, &paths);
        assert_eq!(
            images[&401]["paint"]["tint"],
            serde_json::json!([0x12, 0x34, 0x56, 128])
        );
        run(&mut s, &[0x71, 0, 1]).unwrap();
        assert_eq!(s.age.effect_rect(401), None);
        assert_eq!(s.age.effect_rect(402), None);
    }
    #[test]
    fn next_voice_level_promotes_once_live_level_does_not_leak_to_next_line() {
        let mut s = State::default();
        run(&mut s, &[0x2ff, 0, 1, 0, 5000]).unwrap();
        assert_eq!(s.age.messages.voice_scale(13), 10000);
        run(&mut s, &[0x2f4, 0, 71, 0, 0, 0, 1]).unwrap();
        assert_eq!(s.age.messages.voice_scale(13), 5000);
        assert_eq!(s.age.messages.voice_scale(12), 10000);
        let gain = s
            .age
            .read
            .mixer
            .sample_gain(3, s.age.messages.voice_scale(13));
        assert!((gain - 0.31622776).abs() < 0.00001);
        assert!(matches!(
            run(&mut s, &[0x302, 0, 1, 0, 0]).unwrap(),
            Output::MixerChanged(3)
        ));
        assert_eq!(
            s.age
                .read
                .mixer
                .sample_gain(3, s.age.messages.voice_scale(13)),
            0.
        );
        run(&mut s, &[0x2f4, 0, 72, 0, 0, 0, 1]).unwrap();
        assert_eq!(s.age.messages.voice_scale(13), 10000);
        run(&mut s, &[0x2ff, 0, 1, 0, 789]).unwrap();
        run(&mut s, &[0x2f6, 0, 1]).unwrap();
        run(&mut s, &[0x2f4, 0, 73, 0, 0, 0, 1]).unwrap();
        assert_eq!(s.age.messages.voice_scale(13), 10000);
        assert!(run(&mut s, &[0x2ff, 0, 3, 0, 1]).is_err());
    }
    #[test]
    fn legacy_choices_keep_order_and_require_a_highlight_before_confirmation() {
        let mut s = State::default();
        window(&mut s, 1, 250);
        s.strings.insert(0, "ONE".into());
        s.strings.insert(1, "TWO".into());
        let p = script(
            b"SYS3087 ",
            &[0x8d, 5, 0, 0, 13, 0x8d, 5, 1, 0, 14, 0x8e, 0, 1, 1, 1],
        );
        s.pc = 0;
        for _ in 0..3 {
            p.step(&mut s).unwrap();
        }
        assert!(s.scene.waiting);
        let press = |s: &mut State, key: u64| {
            let mut keys = key;
            Display::service_window(s, &mut keys).unwrap();
        };
        press(&mut s, b::ENTER);
        assert!(s.scene.waiting);
        press(&mut s, b::DOWN);
        assert_eq!(s.scene.layouts[&1].runs[0].color, [159, 159, 255, 255]);
        press(&mut s, b::DOWN);
        press(&mut s, b::DOWN);
        assert_eq!(s.scene.layouts[&1].runs[1].color, [159, 159, 255, 255]);
        s.age.controller.pointer = [36, 18];
        press(&mut s, 0);
        assert_eq!(s.scene.layouts[&1].runs[0].color, [159, 159, 255, 255]);
        press(&mut s, b::ENTER);
        assert_eq!(s.pc, 13);
        assert!(!s.scene.waiting);
        assert!(s.scene.layouts[&1].runs.is_empty());
    }
    #[test]
    fn message_fade_readback_uses_integer_cells_and_does_not_dirty_settings() -> Result<()> {
        let mut s = State::default();
        run(&mut s, &[0x2ee, 0, 200])?;
        s.age.read.dirty = false;
        run(&mut s, &[0x2ed, 3, 77])?;
        run(&mut s, &[0x2ed, 9, 1])?;
        assert_eq!(s.ints[&77], 200);
        assert_eq!(s.ints[&(LOCAL | 1)], 200);
        assert!(!s.age.read.dirty);
        for kind in [0, 10] {
            assert!(run(&mut s, &[0x2ed, kind, 1]).is_err());
        }
        s.pc = 0;
        assert!(script(b"SYS4438 ", &[0x2ed, 3, 1]).step(&mut s).is_err());
        Ok(())
    }
    #[test]
    fn glyph_fade_uses_each_publication_time_and_continues_during_the_wait() {
        let mut s = State::default();
        window(&mut s, 1, 300);
        s.scene.glyph_ms = 10;
        run(&mut s, &[0x2ee, 0, 200]).unwrap();
        s.age.mode = 1;
        s.age.offset = [1, 1];
        script(b"SYS4443 ", &[1])
            .publish_text(&mut s, 1, "AB", "")
            .unwrap();
        assert!(
            s.scene
                .resume(20, &Default::default(), 0, [320, 240], &mut s.pc)
                .unwrap()
        );
        let glyphs = |s: &State| s.scene.layers([320, 240])[&2000]["paint"]["glyphs"].clone();
        assert_eq!(glyphs(&s)[0]["color"][3], 127);
        assert_eq!(glyphs(&s)[1]["color"][3], 0);
        run(&mut s, &[0x72, 0, 1]).unwrap();
        s.scene.animate(10);
        assert_eq!(glyphs(&s)[0]["style"]["shadow"]["color"][3], 255);
        assert_eq!(glyphs(&s)[1]["color"][3], 127);
        s.scene.animate(10);
        assert_eq!(glyphs(&s)[1]["style"]["shadow"]["color"][3], 255);
        assert!(s.scene.waiting);
    }
}
