// SPDX-License-Identifier: MPL-2.0
//! SF0001 transient UI groups and message log controls.
use super::*;
use crate::scene::{Layers, Scene};
use serde_json::json;

// 41700..41712 are reserved by the choice and window managers.
const FRAME: i32 = 41800;
const BADGE: i32 = 41804;
const BACK: i32 = 41805;
const FRONT: i32 = 41806;
const MARK: i32 = 41807;
fn key(slot: i32) -> u32 {
    100002 + slot as u32
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Panels {
    window_fade: Option<(bool, u32, u32)>,
    frame_mode: i32,
    frame_on: bool,
    badge_group: i32,
    next_handle: u32,
    frame_fade: Option<(bool, u32, u32)>,
    pending: std::collections::VecDeque<(i32, u32)>,
    log_front: Option<i32>,
    log_mark: Option<[i32; 3]>,
    log_depth: Option<usize>,
    log_index: usize,
    voices: std::collections::VecDeque<Option<String>>,
}
impl Panels {
    pub(super) fn valid(&self) -> bool {
        self.log_index <= 255
            && self.pending.len() <= 9
            && self
                .pending
                .iter()
                .all(|&(s, _)| (FRAME..=MARK + 2).contains(&s))
            && self.log_depth.is_none_or(|n| n <= 256)
            && self.voices.len() <= 256
            && self.voices.iter().flatten().all(|name| name.len() <= 128)
            && [self.window_fade, self.frame_fade]
                .into_iter()
                .flatten()
                .all(|(_, left, total)| total > 0 && left <= total)
    }
}
impl Extra {
    pub(in crate::pajamas) fn short_log(&mut self) {
        self.panels.log_front = None;
    }
    pub(in crate::pajamas) fn update_history_voice(&mut self) {
        if let Some(entry) = self.panels.voices.back_mut() {
            entry.clone_from(&self.last_voice);
        }
    }
    pub(in crate::pajamas) fn push_history(&mut self) {
        let voices = &mut self.panels.voices;
        if voices.len() >= 256 {
            voices.pop_front();
        }
        voices.push_back(self.last_voice.clone());
    }
    pub(in crate::pajamas) fn clear_history(&mut self) {
        self.panels.voices.clear();
        self.panels.log_depth = None;
        self.panels.log_index = 0;
    }
}

fn opacity(fade: Option<(bool, u32, u32)>, on: bool) -> u32 {
    if let Some((show, left, total)) = fade {
        let x = if show {
            total.saturating_sub(left)
        } else {
            left
        };
        (255 * u64::from(x) / u64::from(total.max(1))) as u32
    } else {
        u32::from(on) * 255
    }
}
fn remove(s: &mut State, slot: i32) {
    s.scene.remove(slot);
    s.pj.alpha.remove(&slot);
    s.pj.transforms.remove(&slot);
}
impl Settings {
    pub(in crate::pajamas) fn history_voice(&self, n: usize) -> Option<&str> {
        self.extra.panels.voices.get(n)?.as_deref()
    }
    pub(in crate::pajamas) fn history_index(&self) -> Option<usize> {
        self.extra
            .panels
            .log_depth
            .map(|_| self.extra.panels.log_index)
    }
    pub(in crate::pajamas) fn log_speaker(&self) -> Option<&str> {
        let panel = &self.extra.panels;
        panel.log_depth?;
        Some(&self.history.get(panel.log_index)?.0)
    }
    pub(in crate::pajamas) fn log_top(&self) -> i32 {
        self.extra.log_layout[1].clamp(0, 16384)
    }
    pub(in crate::pajamas) fn history_blocked(&self, depth: usize) -> bool {
        self.extra.panels.log_depth.is_some_and(|n| depth <= n)
    }
    fn close_history(&mut self, scene: &mut Scene) {
        self.log_controls.reset_selection();
        self.extra.panels.log_depth = None;
        self.show_text(true);
        scene.dirty = true;
    }
    fn scroll_history(&mut self, scene: &mut Scene, older: bool) {
        let index = &mut self.extra.panels.log_index;
        if older {
            *index = index.saturating_sub(1);
        } else if index.saturating_add(1) < self.history.len() {
            *index += 1;
        } else {
            self.close_history(scene);
        }
        scene.dirty = true;
    }
    pub(crate) fn extra_input(&mut self, scene: &mut Scene, keys: u64) -> u64 {
        use crysirror_core::service::buttons as b;
        if self.extra.panels.log_depth.is_none() {
            return keys;
        }
        if keys & (b::MOUSE_RIGHT | b::ESCAPE) != 0 {
            self.close_history(scene);
        } else if keys & (b::PAGE_UP | b::UP | b::WHEEL_UP) != 0 {
            self.scroll_history(scene, true);
        } else if keys & (b::PAGE_DOWN | b::DOWN | b::WHEEL_DOWN) != 0 {
            self.scroll_history(scene, false);
        }
        0
    }
    pub(in crate::pajamas) fn extra_advance(&mut self, scene: &mut Scene, dt: u32) {
        let p = &mut self.extra.panels;
        if let Some((show, left, total)) = p.frame_fade {
            scene.dirty = true;
            p.frame_fade = (left > dt).then_some((show, left.saturating_sub(dt), total));
            p.frame_on = show;
        }
        if let Some((show, left, total)) = p.window_fade {
            scene.dirty = true;
            p.window_fade = (left > dt).then_some((show, left.saturating_sub(dt), total));
            if left <= dt {
                self.show_text(show);
            }
        }
    }
    pub(in crate::pajamas) fn extra_decorate(&self, layers: &mut Layers) {
        let p = &self.extra.panels;
        if let Some(fade) = p.window_fade {
            let a = opacity(Some(fade), true);
            for (&id, l) in layers.iter_mut() {
                if (1500..=1502).contains(&id)
                    || (141002..141002 + self.ui.windows.len() as u32).contains(&id)
                    || self
                        .ui
                        .routes
                        .values()
                        .flatten()
                        .any(|&i| i >= 0 && id == 150000 + i as u32)
                {
                    l["opacity"] = json!(a);
                }
            }
        }
        // 4537B0 mode one moves the opposed pair by its own height.
        let alpha = opacity(p.frame_fade, p.frame_on);
        for i in 0..4 {
            let id = key(FRAME + i);
            if alpha == 0 || (p.frame_mode == 1 && i >= 2) {
                layers.remove(&id);
            } else if let Some(l) = layers.get_mut(&id) {
                if p.frame_mode == 1 {
                    let y = l["rect"][1].as_i64().unwrap_or(0);
                    let h = l["rect"][3].as_i64().unwrap_or(0);
                    l["rect"][1] =
                        json!(y + if i == 0 { 1 } else { -1 } * h * i64::from(alpha) / 255);
                } else {
                    l["opacity"] = json!(alpha);
                }
            }
        }
        // 403700 combines group 17..19's own flag with message visibility.
        if self.options & 0x10 == 0 || self.ui.hidden {
            layers.remove(&key(BADGE));
        } else if let Some(l) = layers.get_mut(&key(BADGE)) {
            l["order"] = json!([41000 + p.badge_group.clamp(17, 19), 0]);
        }
        self.draw_controls(layers);
        if p.log_depth.is_none() {
            for slot in BACK..=MARK {
                layers.remove(&key(slot));
            }
            return;
        }
        let Some((speaker, text)) = self.history.get(p.log_index) else {
            return;
        };
        if let Some(l) = layers.get_mut(&key(BACK)) {
            l["order"] = json!([60000, 0]);
        }
        if let Some(l) = layers.get_mut(&key(FRONT)) {
            l["order"] = json!([60002, 0]);
        }
        // 4567A0 places the name and main text from separate style records.
        // Publish the current entry on the retained host text layers.
        let x = self.log_style[0].clamp(0, 16384);
        let width = (self.log_style[1].clamp(0, 16384) - x).max(1);
        let y = self.extra.log_layout[1].clamp(0, 16384);
        for (n, line) in [speaker, text].into_iter().enumerate() {
            if line.is_empty() {
                continue;
            }
            let at = if n == 0 { 8 } else { 2 };
            let size = self.log_style[at].clamp(1, 512);
            let [_, r, g, b] = (self.log_style[at + 4] as u32).to_be_bytes();
            let top = if n == 0 {
                y
            } else {
                y + self.log_style[9].clamp(0, 16384)
            };
            let id = 162000 + n as u32;
            layers.insert(id,json!({"id":id,"order":[60001,n],"rect":[x,top,width,16384],
                "paint":{"kind":"text","text":line,"font":"default","size":size,"color":[r,g,b,255]}}));
        }
        if let Some([mode, dx, dy]) = p.log_mark
            && let Some(l) = layers.get_mut(&key(MARK))
        {
            l["rect"][0] = json!(x.saturating_add(dx));
            l["rect"][1] = json!(y.saturating_add(dy).saturating_add(if mode == 1 {
                self.log_style[9].clamp(0, 16384)
            } else {
                0
            }));
            l["order"] = json!([60001, 2]);
        }
    }
}

impl Script {
    pub(in crate::pajamas) fn extra_pending(&self, s: &mut State) -> Result<Option<Output>> {
        if let Some((slot, id)) = s.pj.extra.panels.pending.pop_front() {
            return Ok(Some(self.place(s, slot, self.file(id)?, slot > MARK)?));
        }
        Ok(None)
    }
    pub(in crate::pajamas) fn panel_step(
        &self,
        s: &mut State,
        op: u32,
        pos: usize,
    ) -> Result<Output> {
        let arg = |i: usize| word(&self.code, pos + 4 * i);
        let int = |i| value(s, arg(i)?);
        match op {
            // 416803 negative durations only reveal. A zero value
            // requests a display boundary; effect enable gates the timer.
            0x80020102 | 0x80020a02 | 0x80021202 => {
                let ms = int(1)?;
                let show = op == 0x80020102;
                let fade = ms > 0 && (op == 0x80021202 || s.pj.weather.enabled);
                if show || !fade {
                    s.pj.show_text(show);
                }
                s.pj.extra.panels.window_fade = fade.then_some((show, ms as u32, ms as u32));
                if fade {
                    s.scene.delay = ms as u32;
                }
                s.scene.dirty = true;
                if !show || ms >= 0 {
                    return Ok(Output::Frame);
                }
            }
            0x80040101 => s.pj.options |= 1,
            0x80040201 => s.pj.options &= !1,
            0x80040301 => {
                // 41757E clears both handles in each of the five routes.
                for &id in s.pj.ui.routes.values().flatten() {
                    if let Some(f) = s.pj.ui.formats.get_mut(&id) {
                        f.clear();
                    }
                }
                s.scene.message.clear();
                s.scene.speaker.clear();
                s.pj.typing = None;
                s.scene.dirty = true;
            }
            0x80050005 => {
                let ids = [arg(1)?, arg(2)?, arg(3)?, arg(4)?];
                s.pj.extra.panels.frame_mode = 0;
                s.pj.extra.panels.frame_fade = None;
                s.pj.extra.panels.frame_on = false;
                for (i, id) in ids.into_iter().enumerate() {
                    let slot = FRAME + i as i32;
                    remove(s, slot);
                    if ids[0] != 0 && id != 0 {
                        self.file(id)?;
                        s.pj.extra.panels.pending.push_back((slot, id));
                    }
                }
            }
            0x80050102 => {
                let mode = int(1)?;
                ensure!((0..=1).contains(&mode), "invalid PJADV frame mode");
                s.pj.extra.panels.frame_mode = mode;
                s.scene.dirty = true;
            }
            0x80050202 | 0x80050302 => {
                let ms = int(1)?.max(0) as u32;
                let show = op == 0x80050202;
                let p = &mut s.pj.extra.panels;
                if p.frame_on != show {
                    p.frame_on = show;
                    p.frame_fade = (ms > 0).then_some((show, ms, ms));
                    s.scene.delay = ms;
                    s.scene.dirty = true;
                }
            }
            0x80060104 | 0x80060504 => {
                let (handle, id, mode) = (int(1)?, arg(2)?, int(3)?);
                remove(s, BADGE);
                if !(0..3).contains(&mode) {
                    s.put(0x40000000, 0)?;
                } else {
                    let name = self.used_file(s, id)?;
                    let out = self.place(s, BADGE, name, false)?;
                    let p = &mut s.pj.extra.panels;
                    p.badge_group = [18, 19, 17][mode as usize];
                    // 43CA25 creates a group-qualified handle when the
                    // caller passes zero. The low 20 bits are a serial.
                    let result = if handle == 0 {
                        let h = 0x80000000 | ((p.badge_group as u32) << 20) | p.next_handle;
                        p.next_handle = p.next_handle.wrapping_add(1) & 0xfffff;
                        h as i32
                    } else {
                        handle
                    };
                    s.put(0x40000000, result)?;
                    return Ok(out);
                }
            }
            0x80060201 | 0x80060301 => {
                if op == 0x80060201 {
                    s.pj.options |= 0x10;
                } else {
                    s.pj.options &= !0x10;
                }
                s.scene.dirty = true;
            }
            0x80060401 => remove(s, BADGE),
            // 416DAE and 416E86 differ in how many file IDs are supplied.
            0x80030005 | 0x80030007 => {
                let view = [
                    int(1)?,
                    int(2)?,
                    int(3)?,
                    int(4)?,
                    if op == 0x80030007 { int(5)? } else { -1 },
                ];
                let front = if op == 0x80030007 {
                    Some(int(6)?)
                } else {
                    None
                };
                s.pj.log_view = view;
                s.pj.extra.panels.log_front = front;
            }
            0x80030c05 => {
                let mark = [int(2)?, int(3)?, int(4)?];
                remove(s, MARK);
                s.pj.extra.panels.log_mark = (arg(1)? != 0).then_some(mark);
                if arg(1)? != 0 {
                    return self.place(s, MARK, self.file(arg(1)?)?, false);
                }
            }
            0x80030101 => {
                if !s.pj.history.is_empty() && s.pj.extra.panels.log_depth.is_none() {
                    remove(s, BACK);
                    remove(s, FRONT);
                    s.pj.show_text(false);
                    s.pj.log_controls.reset_selection();
                    let p = &mut s.pj.extra.panels;
                    p.log_depth = Some(s.returns.len());
                    p.log_index = s.pj.history.len() - 1;
                    for (n, id) in s.pj.log_controls.images() {
                        p.pending.push_back((MARK + 1 + n, id));
                    }
                    for (slot, id) in [(BACK, s.pj.log_view[4]), (FRONT, p.log_front.unwrap_or(-1))]
                    {
                        if id > 0 {
                            p.pending.push_back((slot, id as u32));
                        }
                    }
                    s.scene.dirty = true;
                    return Ok(Output::Frame);
                }
            }
            0x80030201 | 0x80030301 => {
                if s.pj.extra.panels.log_depth.is_some() {
                    s.pj.scroll_history(&mut s.scene, op == 0x80030201);
                    return Ok(Output::Frame);
                }
            }
            0x80030401 => {
                let p = &s.pj.extra.panels;
                if p.log_depth.is_some()
                    && let Some(Some(voice)) = p.voices.get(p.log_index)
                    && s.pj.voice_level(voice) != 0
                {
                    return Ok(Output::Pan(1, voice.clone(), false, 0));
                }
            }
            0x80030501 | 0x80030801 => {
                if s.pj.extra.panels.log_depth.is_some() {
                    s.pj.close_history(&mut s.scene);
                }
            }
            0x80030901 => s.put(0x40000000, i32::from(s.pj.extra.panels.log_depth.is_some()))?,
            _ => bail!("unknown UI command {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::program;
    use super::*;
    use crysirror_core::service::buttons as b;
    fn layers(s: &State) -> Layers {
        let mut l = s.scene.layers([1280, 720]);
        s.pj.decorate(&s.scene, &mut l);
        l
    }
    #[test]
    fn pj_extra_log_modal_preserves_pc_and_replays_selected_voice() {
        let (p, mut s) = program(&[
            0x80030007, 2, 0xffffff, 0, 1, 1, 1, 0x80030101, 0x80030901, 0x80030401, 0x80030301,
            0x80030501, 0x80030901,
        ]);
        s.pj.log_style[..7].copy_from_slice(&[24, 1120, 26, 32, 26, 4, 0x112233]);
        for (text, voice) in [("old", Some("first.wav".to_string())), ("new", None)] {
            s.pj.history.push_back((String::new(), text.into()));
            s.pj.extra.record_voice(voice);
            s.pj.extra.push_history();
        }
        p.step(&mut s).unwrap();
        assert!(matches!(p.step(&mut s).unwrap(), Output::Frame));
        let resume = s.pc;
        for expected in [BACK, FRONT] {
            assert!(matches!(p.step(&mut s).unwrap(),Output::Picture(slot,_) if slot==expected));
        }
        assert!(matches!(p.step(&mut s).unwrap(), Output::Frame));
        assert_eq!(s.pc, resume);
        assert_eq!(layers(&s)[&162001]["paint"]["text"], "new");
        assert_eq!(s.pj.extra_input(&mut s.scene, b::PAGE_UP), 0);
        assert_eq!(layers(&s)[&162001]["paint"]["text"], "old");
        s.returns.push(resume);
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], 1);
        assert!(matches!(p.step(&mut s).unwrap(),Output::Pan(1,file,false,0) if file=="first.wav"));
        p.step(&mut s).unwrap();
        assert_eq!(layers(&s)[&162001]["paint"]["text"], "new");
        p.step(&mut s).unwrap();
        assert!(!layers(&s).contains_key(&162001));
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], 0);
    }
    #[test]
    fn pj_extra_fade_is_local_to_the_window_and_obeys_effects_gate() {
        let (p, mut s) = program(&[
            0x80020a02, 100, 0x80020102, 0, 0x00100c02, 1, 0x80020a02, 100,
        ]);
        s.pj.weather.enabled = false;
        s.scene.message = "story".into();
        s.scene.pictures.insert(9, "world.png".into());
        p.step(&mut s).unwrap();
        assert!(!layers(&s).contains_key(&1502));
        assert_eq!(s.scene.delay, 0);
        for _ in 0..3 {
            p.step(&mut s).unwrap();
        }
        s.pj.extra_advance(&mut s.scene, 50);
        let l = layers(&s);
        assert_eq!(l[&1502]["opacity"], 127);
        assert!(l[&100011].get("opacity").is_none());
        s.pj.extra_advance(&mut s.scene, 50);
        assert!(!layers(&s).contains_key(&1502));
    }
    #[test]
    fn pj_extra_group_visibility_and_removal_are_independent() {
        let (p, mut s) = program(&[
            0x80060104, 0, 1, 2, 0x80060201, 0x80060301, 0x80060201, 0x80060401,
        ]);
        let Output::Picture(slot, name) = p.step(&mut s).unwrap() else {
            panic!()
        };
        s.scene.pictures.insert(slot, name);
        assert_eq!(s.ints[&0x40000000] as u32, 0x81100000);
        for visible in [true, false, true, false] {
            p.step(&mut s).unwrap();
            assert_eq!(layers(&s).contains_key(&key(BADGE)), visible);
        }
        assert!(!s.scene.pictures.contains_key(&slot));
    }
    #[test]
    fn pj_extra_frame_uses_each_loaded_image_height() {
        let (p, mut s) = program(&[
            0x80050005, 1, 1, 0, 0, 0x80050102, 1, 0x80050202, 0, 0x80050302, 0,
        ]);
        p.step(&mut s).unwrap();
        for height in [12, 18] {
            let Output::Picture(slot, name) = p.step(&mut s).unwrap() else {
                panic!()
            };
            s.scene.pictures.insert(slot, name);
            s.scene.set_sprite(slot, 0, 20);
            s.scene.sprites.get_mut(&slot).unwrap().size = Some([80, height]);
        }
        assert!(!layers(&s).contains_key(&key(FRAME)));
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        let l = layers(&s);
        assert_eq!(l[&key(FRAME)]["rect"][1], 32);
        assert_eq!(l[&key(FRAME + 1)]["rect"][1], 2);
        p.step(&mut s).unwrap();
        assert!(!layers(&s).contains_key(&key(FRAME)));
    }
}
