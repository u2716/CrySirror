// SPDX-License-Identifier: MPL-2.0
//! LYRSADV history row controls and late weather commands.
use super::*;
use crate::scene::Layers;
use crysirror_core::service::{InputFrame, buttons};
use std::{collections::VecDeque, sync::Arc};

const FIRST: i32 = 41808;
const MAX_REWIND: usize = 16;

#[derive(Clone, Serialize, Deserialize)]
struct Action {
    rect: [i32; 4],
    mask: i32,
    normal: u32,
    disabled: u32,
    pc: u32,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Controls {
    actions: Vec<Action>,
    clip: [i32; 4],
    hover: Option<usize>,
    selected: Option<usize>,
    // Volatile, bounded and non-recursive. Keep entries in reverse
    // correspondence with the history tail, including unavailable entries.
    #[serde(skip)]
    entries: VecDeque<Option<Arc<Checkpoint>>>,
}

impl Controls {
    pub(super) fn images(&self) -> impl Iterator<Item = (i32, u32)> + '_ {
        self.actions
            .iter()
            .enumerate()
            .filter_map(|(n, a)| (a.normal != 0).then_some((n as i32, a.normal)))
    }
    pub(super) fn valid(&self) -> bool {
        self.actions.len() <= 2
            && self.selected.is_none_or(|n| n < 256)
            && self
                .actions
                .iter()
                .all(|a| a.rect.iter().all(|i| i.unsigned_abs() <= 16384))
    }
    pub(super) fn clear_entries(&mut self) {
        self.entries.clear();
        self.selected = None;
    }
    pub(super) fn remember(&mut self, c: Option<&Checkpoint>) {
        if self.entries.len() >= MAX_REWIND {
            self.entries.pop_front();
        }
        self.entries.push_back(c.map(|c| {
            let mut c = c.clone();
            c.controls.log_controls.clear_entries();
            // Live read sets always supersede the checkpoint on Restore.
            c.controls.read_lines.clear();
            c.controls.read_files.clear();
            Arc::new(c)
        }));
    }
    fn entry(&self, total: usize, index: usize) -> Option<&Checkpoint> {
        self.entries
            .iter()
            .rev()
            .nth(total.checked_sub(index + 1)?)?
            .as_deref()
    }
    fn bounds(&self, n: usize, top: i32) -> [i32; 4] {
        let [x, y, w, h] = self.actions[n].rect;
        [x, top.saturating_add(y), w, h]
    }
    fn in_clip(&self, x: i32, y: i32) -> bool {
        let [left, top, right, bottom] = self.clip;
        right == 0 && bottom == 0 || (left..right).contains(&x) && (top..bottom).contains(&y)
    }
    pub(super) fn reset_selection(&mut self) {
        self.hover = None;
        self.selected = None;
    }
}
impl Settings {
    fn row_flags(&self, index: usize) -> i32 {
        i32::from(self.history_voice(index).is_some())
            | (i32::from(self.log_controls.entry(self.history.len(), index).is_some()) << 1)
    }
    pub(super) fn draw_controls(&self, layers: &mut Layers) {
        for n in 0..2 {
            let key = 100002 + FIRST as u32 + n as u32;
            let Some(index) = self.history_index() else {
                layers.remove(&key);
                continue;
            };
            let Some(a) = self.log_controls.actions.get(n) else {
                layers.remove(&key);
                continue;
            };
            let enabled = a.mask & self.row_flags(index) != 0;
            if (!enabled && a.disabled == 0) || (enabled && a.normal == 0) {
                layers.remove(&key);
                continue;
            }
            if let Some(layer) = layers.get_mut(&key) {
                let [x, y, _, _] = self.log_controls.bounds(n, self.log_top());
                layer["rect"][0] = serde_json::json!(x);
                layer["rect"][1] = serde_json::json!(y);
                layer["order"] = serde_json::json!([60003, n]);
            }
        }
    }
}
impl Script {
    pub(crate) fn history_input(&self, s: &mut State, f: &InputFrame, keys: u64) -> Result<u64> {
        if !s.pj.history_blocked(s.returns.len()) {
            return Ok(keys);
        }
        let Some(index) = s.pj.history_index() else {
            return Ok(keys);
        };
        let c = &s.pj.log_controls;
        let (x, y) = (f.pointer_x, f.pointer_y);
        let flags = s.pj.row_flags(index);
        let hit = (0..c.actions.len()).rev().find(|&n| {
            let [l, t, w, h] = c.bounds(n, s.pj.log_top());
            c.actions[n].mask & flags != 0
                && c.in_clip(x, y)
                && (l..l.saturating_add(w)).contains(&x)
                && (t..t.saturating_add(h)).contains(&y)
        });
        let c = &mut s.pj.log_controls;
        if c.hover != hit {
            c.hover = hit;
            s.scene.dirty = true;
        }
        if let Some(n) = hit
            && keys & buttons::MOUSE_LEFT != 0
        {
            let target = self.target(c.actions[n].pc)?;
            c.selected = Some(index);
            pj_menu::Menus::interrupt(s, target)?;
            return Ok(keys & !buttons::MOUSE_LEFT);
        }
        Ok(keys)
    }

    pub(super) fn history_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |i: usize| word(&self.code, pos + i * 4);
        let arg = |i| value(s, raw(i)?);
        match op {
            // 417ca2 (leaves) / 417b6a (confetti), seven evaluated
            // parameters, same shared particle pool and refresh flag.
            0xf0000308 | 0xf0000408 => {
                let args = [
                    arg(1)?,
                    arg(2)?,
                    arg(3)?,
                    arg(4)?,
                    arg(5)?,
                    arg(6)?,
                    arg(7)?,
                ];
                s.pj.weather.seasonal(op == 0xf0000408, args)?;
                s.scene.dirty = true;
                return Ok(Output::Frame);
            }
            // 455e20 resets both registration records and selection;
            // 6c8608..14 and actual history records are independent.
            0xf0020101 => {
                s.pj.log_controls.actions.clear();
                s.pj.log_controls.reset_selection();
                for n in FIRST..FIRST + 2 {
                    s.scene.remove(n);
                }
                s.scene.dirty = true;
            }
            0xf0020209 => {
                // 417f65..41802f: first five operands evaluate, then
                // two literal FL references and a raw callback address.
                let action = Action {
                    rect: [arg(1)?, arg(2)?, arg(3)?, arg(4)?],
                    mask: arg(5)?,
                    normal: raw(6)?,
                    disabled: raw(7)?,
                    pc: raw(8)?,
                };
                for id in [action.normal, action.disabled] {
                    if id != 0 {
                        self.file(id)?;
                    }
                }
                if s.pj.log_controls.actions.len() < 2 {
                    ensure!(
                        action.rect.iter().all(|i| i.unsigned_abs() <= 16384),
                        "invalid log action rectangle"
                    );
                    s.pj.log_controls.actions.push(action);
                }
            }
            0xf0020302 => {
                // 4180dc/4571e0: no selection or unavailable save means
                // no jump. The raw hook runs after restoring the state.
                let hook = raw(1)?;
                if let Some(i) = s.pj.log_controls.selected
                    && let Some(c) = s.pj.log_controls.entry(s.pj.history.len(), i)
                {
                    if hook != 0 {
                        self.target(hook)?;
                    }
                    let mut c = Box::new(c.clone());
                    c.controls.log_controls.entries = s.pj.log_controls.entries.clone();
                    c.controls.log_controls.entries.truncate(
                        c.controls
                            .log_controls
                            .entries
                            .len()
                            .saturating_sub(s.pj.history.len() - i),
                    );
                    return Ok(Output::PjSlot(slots::Request::Rewind(c, hook)));
                }
            }
            // 418063/457210 read the selected entry's first voice.
            0xf0020401 => {
                if s.pj.history_index().is_some()
                    && let Some(index) = s.pj.log_controls.selected
                    && let Some(name) = s.pj.history_voice(index)
                    && s.pj.voice_level(name) != 0
                {
                    return Ok(Output::Pan(1, name.to_owned(), false, 0));
                }
            }
            0xf0020505 => s.pj.log_controls.clip = [arg(1)?, arg(2)?, arg(3)?, arg(4)?],
            // SF+3b4. 418293 compares ff010004; ffff0102 reaches
            // 41829a (word-count skip). No subroutine, no delay.
            0xffff0102 => {
                ensure!(self.voice_capacity == 64, "unknown high opcode {op:#x}");
                if s.pc as usize != self.code.len() {
                    self.target(s.pc)?;
                }
            }
            _ => bail!("unknown history command {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn script(ops: &[u32]) -> (Script, State) {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(ops.iter().flat_map(|v| v.to_le_bytes()));
        let mut files = b"PJADV_FL0001".to_vec();
        files.extend(1u32.to_le_bytes());
        files.extend(b"log-action");
        files.resize(48, 0);
        let p = Script::new(code, vec![], files).unwrap();
        (
            p,
            State {
                pc: 32,
                ..Default::default()
            },
        )
    }
    #[test]
    fn pj_log_controls_hit_clip_and_selected_voice() {
        let (p, mut s) = script(&[
            0xf0020101, 0xf0020505, 0, 30, 200, 190, 0xf0020209, 10, 20, 50, 50, 1, 1, 0, 96,
            0x80030101, 0xf0020401,
        ]);
        s.pj.history.push_back(("Name".into(), "Line".into()));
        s.pj.extra.record_voice(Some("echo".into()));
        s.pj.extra.push_history();
        for _ in 0..4 {
            p.step(&mut s).unwrap();
        }
        assert!(matches!(p.step(&mut s).unwrap(),Output::Picture(41808,ref n) if n=="log-action"));
        assert_eq!(s.pc, 96);
        let mut f = InputFrame {
            pointer_x: 15,
            pointer_y: 21,
            ..Default::default()
        };
        p.history_input(&mut s, &f, buttons::MOUSE_LEFT).unwrap();
        assert!(s.returns.is_empty());
        f.pointer_y = 33;
        p.history_input(&mut s, &f, 0).unwrap();
        assert_eq!(s.pj.log_controls.hover, Some(0));
        assert_eq!(p.history_input(&mut s, &f, buttons::MOUSE_LEFT).unwrap(), 0);
        assert_eq!(s.returns, [96]);
        assert!(matches!(p.step(&mut s).unwrap(),Output::Pan(1,ref n,false,0) if n=="echo"));
    }
    #[test]
    fn pj_log_controls_rewind_is_bounded_and_excludes_nested_snapshots() {
        let (p, mut s) = script(&[0x01030d02, 7, 0xf0020302, 0]);
        p.step(&mut s).unwrap();
        for i in 0..48 {
            let c = Checkpoint::capture(&s, 7, true);
            s.pj.log_controls.remember(Some(&c));
            s.pj.history.push_back(("".into(), i.to_string()));
        }
        let controls = &s.pj.log_controls;
        assert_eq!(controls.entries.len(), MAX_REWIND);
        assert!(controls.entry(48, 0).is_none());
        assert!(
            controls
                .entry(48, 47)
                .unwrap()
                .controls
                .log_controls
                .entries
                .is_empty()
        );
        assert!(!serde_json::to_string(controls).unwrap().contains("entries"));
        s.pj.log_controls.selected = Some(46);
        let Output::PjSlot(slots::Request::Rewind(c, hook)) = p.step(&mut s).unwrap() else {
            panic!()
        };
        assert_eq!(c.controls.history.len(), 46);
        assert!(
            slots::Completed::Restore(c, hook)
                .apply(&p, &mut s)
                .unwrap()
        );
        assert_eq!(s.pc, 32);
        assert_eq!(s.pj.history.len(), 46);
    }
    #[test]
    fn pj_log_controls_registration_cap_and_reset_do_not_clear_history() {
        let mut ops = vec![];
        for i in 0..3 {
            ops.extend([0xf0020209, 0, 0, 50, 50, 1, 1, 0, i]);
        }
        ops.push(0xf0020101);
        let (p, mut s) = script(&ops);
        s.pj.history.push_back(Default::default());
        for _ in 0..3 {
            p.step(&mut s).unwrap();
        }
        assert_eq!(s.pj.log_controls.actions.len(), 2);
        p.step(&mut s).unwrap();
        assert!(s.pj.log_controls.actions.is_empty());
        assert_eq!(s.pj.history.len(), 1);
    }
    #[test]
    fn pj_log_controls_leaf_and_confetti_use_different_atlases() {
        for (op, name, height, side) in [
            (0xf0000308, "sys_leaf.epa", 1016, 63.),
            (0xf0000408, "sys_confetti.epa", 508, 40.),
        ] {
            let (p, mut s) = script(&[op, 10, 150, 90, 6, 10, 20, 20]);
            assert!(matches!(p.step(&mut s).unwrap(), Output::Frame));
            let w = &mut s.pj.weather;
            assert_eq!(w.pending(), Some(name));
            assert!(w.bind(name.into(), [254, 512], [1280, 720]).is_err());
            w.bind(name.into(), [254, height], [1280, 720]).unwrap();
            let mut random = (1, 1);
            let mut seen = false;
            for _ in 0..600 {
                w.advance(&mut s.scene, 16, &mut random);
                let mut layers = Layers::new();
                w.decorate(&mut layers, [1280, 720]);
                if let Some(layer) = layers.values().next() {
                    assert_eq!(layer["paint"]["asset"], name);
                    let uv = &layer["uv"];
                    let width = (uv[2].as_f64().unwrap() - uv[0].as_f64().unwrap()) * 254.;
                    assert!((width - side).abs() < 0.001);
                    seen = true;
                    break;
                }
            }
            assert!(seen && w.valid());
        }
    }
    #[test]
    fn pj_log_controls_lyrs_unknown_two_words_preserves_ret() {
        let (p, mut s) = script(&[0xffff0102, 1000, 0x00101902, 3000]);
        s.put(0x40000000, 8).unwrap();
        p.step(&mut s).unwrap();
        assert_eq!(s.pc, 40);
        assert_eq!(s.ints[&0x40000000], 8);
        assert_eq!(s.scene.delay, 0);
    }
}
