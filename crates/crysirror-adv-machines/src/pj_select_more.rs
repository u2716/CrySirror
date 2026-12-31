// SPDX-License-Identifier: MPL-2.0
//! PJADV choice controller. The 2011 and 2019 dispatchers reuse 01010401
//! for different operations. A visited branch has its own template, and
//! its flag is independent of both script line and resource history.
use super::*;
use crate::scene::{Layers, Scene};
use crysirror_core::service::{InputFrame, buttons as b};
use serde_json::json;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct More {
    visited: Option<Selection>,
    rows: Vec<Row>,
    live: bool,
    suspended: bool,
    #[serde(default)]
    unfocused: bool,
    #[serde(default)]
    extended: bool,
    #[serde(skip)]
    capacity: Option<u32>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Row {
    id: Option<u32>,
    visited: bool,
}

impl Script {
    // LYRSADV 4026CE / 402480. 01010902 is a declaration found at
    // startup; it is NOT an executable selection opcode. The fallback
    // at 4024C0 scans *operand zero* of 01010804, not the last operand.
    pub(crate) fn choice_capacity(&self) -> u32 {
        let mut count = 1024;
        let mut pos = 32;
        // 402490 and 4024EE step by the encoded low byte, even where
        // execution itself would have consumed a different number of words.
        while let Ok(op) = word(&self.code, pos) {
            let step = (op & 255) as usize;
            if step == 0 {
                break;
            }
            if op == 0x01010902 {
                if let Ok(id) = word(&self.code, pos + 4) {
                    return id.wrapping_add(1);
                }
                break;
            }
            if op == 0x01010804
                && let Ok(offset @ 0..=0x0fff_ffff) = word(&self.code, pos + 4)
            {
                count = count.max(offset + 1);
            }
            pos += 4 * step;
        }
        count
    }

    fn pauses_choice(&self) -> Result<bool> {
        // Same SF0001 header, different 01010401. Prefer the existing
        // graphic/API discriminator and otherwise require a dialect marker.
        if self.elapsed_api {
            return Ok(false);
        }
        for (i, &start) in self.starts.iter().enumerate() {
            if !start {
                continue;
            }
            match word(&self.code, i * 4)? {
                0x01010501 | 0x01010601 | 0x01010707 => return Ok(true),
                0x01010505 | 0x01010606 | 0x01010709 | 0x01010804 => return Ok(false),
                _ => {}
            }
        }
        bail!("ambiguous PJADV 01010401: missing choice dialect marker")
    }

    pub(super) fn pending_choice_image(&self, s: &mut State) -> Result<Option<Output>> {
        for bank in 0..2 {
            let style = if bank == 0 {
                s.pj.ui.selection.as_ref()
            } else {
                if !s.pj.ui.more.rows.iter().any(|row| row.visited) {
                    continue;
                }
                s.pj.ui.more.visited.as_ref()
            };
            let Some(style) = style else { continue };
            for (i, image) in style.images.iter().enumerate() {
                let slot = 41700 + 2 * bank + i as i32;
                if let Some(name) = image
                    && !s.scene.pictures.contains_key(&slot)
                {
                    let name = name.clone();
                    let out = self.place(s, slot, name, false)?;
                    // Loose EPA templates (as opposed to DEF-backed
                    // objects) also need an asynchronous size lookup.
                    if (self.elapsed_api || s.pj.ui.more.visited.is_some())
                        && !s.scene.sprites.contains_key(&slot)
                        && matches!(out, Output::Picture(..))
                    {
                        s.scene.set_sprite(slot, 0, 0);
                    }
                    return Ok(Some(out));
                }
            }
        }
        Ok(None)
    }

    pub(super) fn select_more(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |i: usize| word(&self.code, pos + i * 4);
        let arg = |i| value(s, raw(i)?);
        match op {
            // aneimo 405668/40577E, tsadv 407204/407351,
            // LYRSADV 408D62/409066 (primary) and 409140/409221/409373.
            // Images are direct FL indices. Colours and cues are evaluated.
            0x01010005 | 0x01010006 | 0x01010505 | 0x01010606 | 0x01010709 => {
                let second = op & 255 != 5;
                let base = if second { 3 } else { 2 };
                let file = |id: u32| (id != 0).then(|| self.file(id)).transpose();
                let style = Selection {
                    images: [file(raw(1)?)?, if second { file(raw(2)?)? } else { None }],
                    colors: [
                        arg(base)? as u32,
                        arg(base + 1)? as u32,
                        arg(base + 2)? as u32,
                    ],
                    sounds: if op == 0x01010709 {
                        [
                            file(arg(6)? as u32)?,
                            file(arg(7)? as u32)?,
                            file(arg(8)? as u32)?,
                        ]
                    } else {
                        [None, None, None]
                    },
                };
                let start = if op >> 8 == 0x010100 {
                    s.pj.ui.selection = Some(style);
                    41700
                } else {
                    s.pj.ui.more.visited = Some(style);
                    41702
                };
                for slot in start..=start + 1 {
                    s.scene.remove(slot)
                }
            }
            0x01010101 => {
                // 408E0C replaces the controller but preserves both
                // template registrations for the next selection.
                s.scene.choices.clear();
                s.scene.pj_choice_size = None;
                s.scene.choosing = false;
                s.scene.selected = 0;
                let more = &mut s.pj.ui.more;
                more.rows.clear();
                more.live = true;
                more.unfocused = false;
                more.extended = self.elapsed_api || more.visited.is_some();
                more.suspended = false;
            }
            0x01010203 | 0x01010804 => {
                // 401000 forwards the ordinary two-operand form with ID 0.
                // 4261A0 picks a template NOW, not while hovering a row.
                let key = if op == 0x01010804 { arg(3)? as u32 } else { 0 };
                let offset = raw(1)?;
                if !s.pj.ui.more.live || offset == 0 {
                    return Ok(Output::Continue);
                }
                // 4261B5 returns failure without appending a 255th row.
                // The script dispatcher ignores that return. Older engines
                // also check draw-area fit, so their limit stays unchanged.
                s.pj.ui.more.extended |= op == 0x01010804;
                if s.pj.ui.more.extended && s.scene.choices.len() == Scene::LYRS_CHOICES {
                    return Ok(Output::Continue);
                }
                let id = if key == 0 {
                    None
                } else {
                    let limit = *s
                        .pj
                        .ui
                        .more
                        .capacity
                        .get_or_insert_with(|| self.choice_capacity());
                    (key < limit).then_some(key)
                };
                let visited = id.is_some_and(|key| s.pj.read_choices.contains(&key));
                let text = self.text(offset)?;
                let target = self.target(raw(2)?)?;
                if s.pj.ui.more.extended {
                    ensure!(
                        s.scene.choices.len() < Scene::LYRS_CHOICES,
                        "invalid PJADV choice count"
                    );
                    s.scene.choices.push((text, target));
                } else {
                    s.choice(text, target)?;
                }
                s.pj.ui.more.rows.push(Row { id, visited });
            }
            0x01010301 => {
                if !s.pj.ui.more.live {
                    return Ok(Output::Continue);
                }
                let size = if s.pj.ui.more.extended {
                    // 42630E obtains dimensions from the unfocused
                    // background, then 42638B reflows all rows using them.
                    let last = s.scene.choices.len().saturating_sub(1);
                    let (bank, _) = s.pj.ui.row_style(last);
                    s.scene
                        .sprites
                        .get(&(41700 + bank as i32))
                        .and_then(|sp| sp.crop.map(|[_, _, w, h]| [w, h]).or(sp.size))
                } else {
                    None
                };
                if let Some(size) = size {
                    s.scene.choose_lyrs(size)?;
                } else {
                    ensure!(
                        s.scene.choices.len() <= 12,
                        "extended PJADV choice without sized template"
                    );
                    s.scene.choose()?;
                }
                s.pj.ui.more.unfocused = false;
                s.pj.ui.more.suspended = false;
                // 422E95: the opening sound is always the primary one.
                if let Some(cue) =
                    s.pj.ui
                        .selection
                        .as_ref()
                        .and_then(|sel| sel.sounds[0].clone())
                {
                    return Ok(Output::Audio(UI_SOUND, cue, false));
                }
            }
            // tsadv 40757F -> 41CF20 parks the selection at wait 19.
            // LYRSADV 4091BB destroys it and clears wait 11 instead.
            0x01010401 if self.pauses_choice()? => {
                if s.scene.choosing || s.pj.menus.has_choice_wait() {
                    s.pj.ui.more.suspended = true;
                    s.scene.choosing = false;
                    s.scene.selected = 0;
                    s.scene.dirty = true;
                }
            }
            // 4075FC restores 19 -> 11. During a menu callback the
            // original wait belongs to the interrupted script, not this one.
            0x01010501 => {
                if s.pj.ui.more.suspended {
                    s.pj.ui.more.suspended = false;
                    if !s.pj.menus.has_choice_wait() {
                        s.scene.choose()?
                    }
                    if let Some(cue) =
                        s.pj.ui
                            .selection
                            .as_ref()
                            .and_then(|sel| sel.sounds[0].clone())
                    {
                        return Ok(Output::Audio(UI_SOUND, cue, false));
                    }
                }
            }
            0x01010401 | 0x01010601 => {
                s.pj.menus.drop_choice_wait();
                s.scene.choices.clear();
                s.scene.pj_choice_size = None;
                s.scene.choosing = false;
                s.scene.selected = 0;
                s.scene.dirty = true;
                s.pj.ui.more.live = false;
                s.pj.ui.more.rows.clear();
                s.pj.ui.more.suspended = false;
            }
            _ => bail!("unexpected PJADV choice instruction {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

impl Ui {
    fn row_style(&self, i: usize) -> (usize, Option<&Selection>) {
        if self.more.rows.get(i).is_some_and(|r| r.visited)
            && let Some(style) = self.more.visited.as_ref()
        {
            (2, Some(style))
        } else {
            (0, self.selection.as_ref())
        }
    }
    pub(super) fn choice_layers(&self, scene: &Scene, layers: &mut Layers) {
        let images: [_; 4] = std::array::from_fn(|n| layers.remove(&(141702 + n as u32)));
        layers.remove(&141713);
        layers.remove(&141714);
        if !scene.choosing {
            return;
        }
        for i in 0..scene.choices.len() {
            let (base, style) = self.row_style(i);
            let id = Scene::choice_layer(i);
            if self.more.unfocused
                && scene.selected == i
                && let Some(bg) = layers.get_mut(&id)
            {
                // Restore Scene's idle fill when there is no image template.
                bg["paint"] = json!({"kind":"solid","color":[16,22,39,235]});
            }
            let Some(style) = style else { continue };
            let active = usize::from(!self.more.unfocused && scene.selected == i);
            // When no focus image was registered, 422CF7 leaves the
            // original background in place and changes only text tint.
            let index = base + usize::from(active == 1 && style.images[1].is_some());
            if let Some(template) = images[index].as_ref()
                && let Some(bg) = layers.get_mut(&id)
            {
                bg["paint"] = template["paint"].clone();
                if let Some(uv) = template.get("uv") {
                    bg["uv"] = uv.clone();
                }
            }
            if let Some(label) = layers.get_mut(&(id + 1)) {
                let [_, r, g, b] = style.colors[active].to_be_bytes();
                label["paint"]["color"] = json!([r, g, b, 255]);
            }
        }
    }
}
impl Settings {
    pub(crate) fn valid_choice_scene(&self, scene: &Scene) -> bool {
        let more = &self.ui.more;
        if more.extended && more.live {
            more.rows.len() == scene.choices.len() && scene.valid_lyrs()
        } else {
            more.rows.len() <= 12 && scene.valid()
        }
    }
    // 422DE3 / 4231E4 set the bit only on acceptance, immediately
    // before returning the target. Hover and menu cancellation never do.
    pub(crate) fn commit_choice(&mut self, index: usize) -> Result<()> {
        if let Some(key) = self.ui.more.rows.get(index).and_then(|row| row.id) {
            ensure!(
                self.read_choices.len() < 1_048_576 || self.read_choices.contains(&key),
                "PJ choice history budget"
            );
            self.read_choices.insert(key);
        }
        self.ui.more.rows.clear();
        self.ui.more.live = false;
        self.ui.more.suspended = false;
        Ok(())
    }
    // LYRSADV 422FD0 / 42308F and tsadv 41D040. Keep the signed
    // native -1 outside Scene's unsigned row cursor, including while a
    // menu callback temporarily owns the script wait.
    pub(super) fn release_choice_hover(&mut self, scene: &mut Scene) {
        if (scene.choosing || self.menus.has_choice_wait()) && !self.ui.more.suspended {
            self.ui.more.unfocused = true;
            scene.dirty = true;
        }
    }
    pub(crate) fn filter_choice_keys(&self, scene: &mut Scene, keys: u64) -> u64 {
        // 423176 returns before accepting a keyboard click on -1. A
        // pointer click still carries its own row index (423168).
        if scene.choosing && self.ui.more.unfocused {
            // 422BFC / 41CBEC choose row zero on either direction
            // from -1. Seed the cursor *before* Scene::resume applies
            // its wrapping step. A click instead resolves its own row.
            let n = scene.choices.len();
            if n != 0 && keys & b::MOUSE_LEFT == 0 {
                scene.selected = match keys & (b::UP | b::DOWN) {
                    b::UP => 1 % n,
                    b::DOWN => n - 1,
                    _ => scene.selected,
                };
            }
            return keys & !(b::ENTER | b::SPACE);
        }
        keys
    }
    pub(super) fn choice_more_input(
        &mut self,
        scene: &mut Scene,
        f: &InputFrame,
        canvas: [u32; 2],
        keys: u64,
    ) -> Option<String> {
        let point = [f.pointer_x, f.pointer_y];
        let moved = self.ui.pointer.replace(point) != Some(point);
        let count = scene.choices.len();
        if !scene.choosing || count == 0 {
            return None;
        }
        let hit = (0..count).find(|&i| {
            let [x, y, w, h] = scene.row(canvas, i);
            (x..x + w).contains(&point[0]) && (y..y + h).contains(&point[1])
        });
        let regain = self.ui.more.unfocused;
        if regain {
            if keys & b::MOUSE_LEFT != 0 {
                hit?;
            } else if keys & (b::UP | b::DOWN) == 0 && (!moved || hit.is_none()) {
                return None;
            }
            self.ui.more.unfocused = false;
            scene.dirty = true;
        }
        let mut target = scene.selected;
        if keys & b::UP != 0 {
            target = (target + count - 1) % count
        }
        if keys & b::DOWN != 0 {
            target = (target + 1) % count
        }
        let confirm = keys & (b::ENTER | b::SPACE | b::MOUSE_LEFT) != 0;
        if keys & b::MOUSE_LEFT != 0 {
            target = hit?;
        } else if !confirm
            && moved
            && keys & (b::UP | b::DOWN) == 0
            && let Some(i) = hit
            && scene.selected != i
        {
            target = i;
        }
        if !confirm {
            if target == scene.selected && !regain {
                return None;
            }
            if keys & (b::UP | b::DOWN) == 0 {
                scene.selected = target;
                scene.dirty = true;
            }
        }
        self.ui.row_style(target).1?.sounds[if confirm { 2 } else { 1 }].clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn script(words: &[u32]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|n| n.to_le_bytes()));
        let mut names = b"PJADV_FL0001\x07\0\0\0".to_vec();
        for name in [
            "normal",
            "focus",
            "read",
            "read-focus",
            "open",
            "move",
            "accept",
        ] {
            let end = names.len() + 32;
            names.extend(name.as_bytes());
            names.resize(end, 0);
        }
        Ok((
            Script::new(code, b"PJADV_TF0001A\0B\0".to_vec(), names)?,
            State {
                pc: 32,
                ..State::default()
            },
        ))
    }
    fn next(p: &Script, s: &mut State) -> Result<Output> {
        // Consume the same pending texture requests that precede the next opcode.
        for _ in 0..5 {
            let op = p.step(s)?;
            if let Output::Picture(slot, name) = op {
                s.scene.pictures.insert(slot, name);
            } else {
                return Ok(op);
            }
        }
        anyhow::bail!("choice requested a template twice")
    }
    fn draw(s: &State) -> Layers {
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        layers
    }
    #[test]
    fn release_choice_keeps_wait_without_focus_or_implicit_accept() -> Result<()> {
        let (p, mut s) = script(&[
            0x01010009, 1, 2, 0x112233, 0x445566, 0, 0, 6, 7, 0x01010101, 0x01010203, 12, 32,
            0x01010301, 0x01002701,
        ])?;
        for _ in 0..4 {
            next(&p, &mut s)?;
        }
        let [x, y, _, _] = s.scene.row([800, 600], 0);
        let f = InputFrame {
            pointer_x: x + 1,
            pointer_y: y + 1,
            ..Default::default()
        };
        let _ = s.pj.choice_input(&mut s.scene, &f, [800, 600], 0);
        assert_eq!(draw(&s)[&1600]["paint"]["asset"], "focus");
        next(&p, &mut s)?;
        assert!(s.scene.choosing);
        let idle = draw(&s);
        assert_eq!(idle[&1600]["paint"]["asset"], "normal");
        assert_eq!(idle[&1601]["paint"]["color"], json!([17, 34, 51, 255]));
        let keys = s.pj.filter_choice_keys(&mut s.scene, b::ENTER);
        assert_eq!(keys, 0);
        assert!(
            s.pj.choice_input(&mut s.scene, &f, [800, 600], keys)
                .is_none()
        );
        assert!(!s.scene.resume(0, &f, keys, [800, 600], &mut s.pc)?);
        let moved = InputFrame {
            pointer_x: x + 2,
            ..f
        };
        assert_eq!(
            s.pj.choice_input(&mut s.scene, &moved, [800, 600], 0)
                .as_deref(),
            Some("move")
        );
        assert_eq!(draw(&s)[&1600]["paint"]["asset"], "focus");
        assert_eq!(s.pj.filter_choice_keys(&mut s.scene, b::ENTER), b::ENTER);
        Ok(())
    }

    #[test]
    fn released_choice_navigation_starts_at_first_row_in_both_dialects() -> Result<()> {
        for legacy in [false, true] {
            for direction in [b::UP, b::DOWN] {
                let words = if legacy {
                    vec![0x00200d01, 0x01002701, 1]
                } else {
                    vec![0x01002701]
                };
                let (p, mut s) = script(&words)?;
                if legacy {
                    next(&p, &mut s)?;
                }
                for i in 0..3 {
                    s.choice(i.to_string(), 32)?;
                }
                s.scene.choose()?;
                s.scene.selected = 1;
                next(&p, &mut s)?;
                let f = InputFrame::default();
                let keys = s.pj.filter_choice_keys(&mut s.scene, direction);
                let _ = s.pj.choice_input(&mut s.scene, &f, [800, 600], keys);
                assert!(!s.scene.resume(0, &f, keys, [800, 600], &mut s.pc)?);
                assert_eq!(s.scene.selected, 0);
                assert_eq!(s.pj.filter_choice_keys(&mut s.scene, b::ENTER), b::ENTER);
            }
        }
        Ok(())
    }

    #[test]
    fn single_background_survives_focus_and_short_forms_reset_sounds() -> Result<()> {
        let (p, mut s) = script(&[
            0x01010009, 1, 2, 0, 0, 0, 5, 6, 7, 0x01010005, 1, 0x112233, 0x445566, 0x778899,
            0x01010101, 0x01010203, 12, 32, 0x01010203, 14, 32, 0x01010301, 0x01010006, 1, 2,
            0x112233, 0x445566, 0x778899,
        ])?;
        for _ in 0..6 {
            assert!(matches!(next(&p, &mut s)?, Output::Continue));
        }
        let layers = draw(&s);
        assert_eq!(layers[&1600]["paint"]["asset"], "normal");
        assert_eq!(layers[&1602]["paint"]["asset"], "normal");
        assert_eq!(layers[&1601]["paint"]["color"], json!([68, 85, 102, 255]));
        assert_eq!(layers[&1603]["paint"]["color"], json!([17, 34, 51, 255]));
        assert!(
            s.pj.ui
                .selection
                .as_ref()
                .unwrap()
                .sounds
                .iter()
                .all(Option::is_none)
        );
        next(&p, &mut s)?;
        assert_eq!(
            s.pj.ui.selection.as_ref().unwrap().images[1].as_deref(),
            Some("focus")
        );
        assert!(
            s.pj.ui
                .selection
                .as_ref()
                .unwrap()
                .sounds
                .iter()
                .all(Option::is_none)
        );
        Ok(())
    }
    #[test]
    fn choice_bit_commits_on_confirm_then_drives_image_colour_and_sound() -> Result<()> {
        let (p, mut s) = script(&[
            0x01010009, 1, 2, 0x111111, 0x222222, 0x333333, 5, 0, 0, 0x01010709, 3, 4, 0xabcdef,
            0x456789, 0, 0, 6, 7, 0x01010101, 0x01010203, 12, 32, 0x01010804, 14, 32, 0x10000004,
            0x01010301,
        ])?;
        s.put(0x10000004, 31)?;
        for pass in 0..2 {
            for _ in 0..5 {
                next(&p, &mut s)?;
            }
            assert!(matches!(next(&p,&mut s)?,Output::Audio(UI_SOUND,name,false) if name=="open"));
            let f = InputFrame {
                pointer_x: 400,
                pointer_y: 316,
                ..InputFrame::default()
            };
            let cue = s.pj.choice_input(&mut s.scene, &f, [800, 600], b::DOWN);
            assert_eq!(cue.as_deref(), (pass == 1).then_some("move"));
            assert!(!s.scene.resume(0, &f, b::DOWN, [800, 600], &mut s.pc)?);
            let layers = draw(&s);
            assert!(!layers.contains_key(&141704));
            assert_eq!(
                layers[&1602]["paint"]["asset"],
                if pass == 0 { "focus" } else { "read-focus" }
            );
            if pass == 1 {
                assert_eq!(layers[&1603]["paint"]["color"], json!([69, 103, 137, 255]));
            }
            let cue = s.pj.choice_input(&mut s.scene, &f, [800, 600], b::ENTER);
            assert_eq!(cue.as_deref(), (pass == 1).then_some("accept"));
            assert_eq!(s.pj.read_choices.contains(&31), pass == 1);
            assert!(s.scene.resume(0, &f, b::ENTER, [800, 600], &mut s.pc)?);
            s.pj.commit_choice(s.scene.selected)?;
            assert_eq!(s.pc, 32);
            assert!(s.pj.read_choices.contains(&31));
            assert!(!s.pj.read_lines.contains(&31));
        }
        Ok(())
    }
    #[test]
    fn tsadv_suspends_then_restores_the_interrupted_choice() -> Result<()> {
        let (p, mut s) = script(&[
            0x01010101, 0x01010203, 12, 32, 0x01010301, 0x01010401, 0x01010501, 0x01000401,
            0x01010601, 0x01000401,
        ])?;
        for _ in 0..3 {
            next(&p, &mut s)?;
        }
        assert!(s.scene.choosing);
        pj_menu::Menus::interrupt(&mut s, 52)?;
        next(&p, &mut s)?;
        assert!(!s.scene.choosing && s.pj.ui.more.suspended);
        assert_eq!(s.scene.choices.len(), 1);
        next(&p, &mut s)?;
        assert!(!s.scene.choosing && !s.pj.ui.more.suspended);
        next(&p, &mut s)?;
        assert!(s.scene.choosing);
        pj_menu::Menus::interrupt(&mut s, 64)?;
        next(&p, &mut s)?;
        next(&p, &mut s)?;
        assert!(!s.scene.choosing && s.scene.choices.is_empty());
        Ok(())
    }
    #[test]
    fn lyrsadv_destroys_instead_of_suspending_and_bounds_choice_ids() -> Result<()> {
        let (p, mut s) = script(&[
            0x01010505, 3, 1, 2, 3, 0x01010606, 3, 4, 1, 2, 3, 0x01010101, 0x01010804, 12, 32, 32,
            0x01010301, 0x01010401, 0x01010902, 31,
        ])?;
        assert_eq!(p.choice_capacity(), 32);
        next(&p, &mut s)?;
        assert!(s.pj.ui.more.visited.as_ref().unwrap().images[1].is_none());
        next(&p, &mut s)?;
        assert_eq!(
            s.pj.ui.more.visited.as_ref().unwrap().images[1].as_deref(),
            Some("read-focus")
        );
        for _ in 0..3 {
            next(&p, &mut s)?;
        }
        assert!(s.scene.choosing && s.pj.ui.more.rows[0].id.is_none());
        next(&p, &mut s)?;
        assert!(s.scene.choices.is_empty() && !s.scene.choosing);
        assert!(!s.pj.ui.more.suspended);
        let (p, mut s) = script(&[0x01010401])?;
        assert!(p.step(&mut s).is_err());
        let (p, _) = script(&[0x01010804, 4096, 32, 7])?;
        assert_eq!(p.choice_capacity(), 4097);
        Ok(())
    }

    #[test]
    fn lyrs_capacity_renderer_hit_testing_and_snapshot_roundtrip() -> Result<()> {
        let mut words = vec![0x01010005, 1, 0x112233, 0xffffff, 0, 0x01010101];
        for n in 1..=255 {
            words.extend([
                0x01010804,
                if n == 254 { 14 } else { 12 },
                if n == 254 { 52 } else { 32 },
                n,
            ]);
        }
        words.push(0x01010301);
        let (mut p, mut s) = script(&words)?;
        p.elapsed_api = true;
        next(&p, &mut s)?;
        next(&p, &mut s)?;
        s.scene.sprites.get_mut(&41700).unwrap().size = Some([768, 40]);
        for _ in 0..255 {
            next(&p, &mut s)?;
        }
        assert_eq!(s.scene.choices.len(), 254);
        assert_eq!(s.pj.ui.more.rows.len(), 254);
        assert_eq!(s.pj.ui.more.rows[253].id, Some(254));
        assert!(s.pj.valid_choice_scene(&s.scene));
        assert!(!s.scene.valid());
        next(&p, &mut s)?;
        assert!(s.pj.valid_choice_scene(&s.scene));
        let canvas = [1280, 720];
        assert_eq!(s.scene.row(canvas, 0), [256, 215, 768, 22]);
        assert_eq!(s.scene.row(canvas, 253), [256, 215 + 48 * 253, 768, 22]);
        let mut state: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert!(state.pj.valid_choice_scene(&state.scene));
        state.scene.choices.push(("overflow".into(), 52));
        assert!(!state.pj.valid_choice_scene(&state.scene));
        state.scene.choices.pop();
        let outside = InputFrame {
            pointer_x: 300,
            pointer_y: 214,
            ..InputFrame::default()
        };
        assert!(
            !s.scene
                .resume(0, &outside, b::MOUSE_LEFT, canvas, &mut s.pc)?
        );
        let inside = InputFrame {
            pointer_x: 300,
            pointer_y: 215,
            ..InputFrame::default()
        };
        assert!(
            s.scene
                .resume(0, &inside, b::MOUSE_LEFT, canvas, &mut s.pc)?
        );
        assert_eq!(s.pc, 32);
        let s = &mut state;
        assert!(!s.scene.resume(0, &inside, b::UP, canvas, &mut s.pc)?);
        assert_eq!(s.scene.selected, 253);
        s.pj.ui.font = Some((0, 23));
        let mut layout = crate::scene::Layout {
            rect: [0, 0, 640, 240],
            ..Default::default()
        };
        layout.runs.push(crate::scene::Run {
            ruby: None,
            ticks_before: 0,
            style: Default::default(),
            bold: false,
            text: "independent".into(),
            at: [0, 0],
            size: 16,
            font: None,
            color: [255; 4],
            visible: 11,
        });
        s.scene.layouts.insert(0, layout);
        let mut l = s.scene.layers(canvas);
        s.pj.decorate(&s.scene, &mut l);
        assert_eq!(l[&2000]["paint"]["text"], "independent");
        assert_eq!(l[&1600]["rect"], json!([256, 206, 768, 40]));
        for i in 0..254 {
            let base = Scene::choice_layer(i);
            assert_eq!(l[&base]["paint"]["asset"], "normal");
            assert_eq!(l[&(base + 1)]["paint"]["size"], 23);
            assert_eq!(
                l[&(base + 1)]["paint"]["text"],
                if i == 253 { "B" } else { "A" }
            );
        }
        assert!(s.scene.resume(0, &inside, b::ENTER, canvas, &mut s.pc)?);
        s.pj.commit_choice(s.scene.selected)?;
        assert_eq!(s.pc, 52);
        assert!(s.pj.read_choices.contains(&254));
        assert!(s.pj.valid_choice_scene(&s.scene));
        Ok(())
    }
    #[test]
    fn shared_and_legacy_choices_stay_bounded() -> Result<()> {
        let mut s = State::default();
        for _ in 0..12 {
            s.choice("entry".to_owned(), 32)?;
        }
        assert!(s.choice("overflow".to_owned(), 32).is_err());
        s.scene.choose()?;
        assert!(s.scene.valid());
        s.scene.choices.push(("overflow".into(), 32));
        assert!(s.scene.choose().is_err());
        assert!(!s.scene.valid());
        assert!(!s.pj.valid_choice_scene(&s.scene));
        assert!(s.scene.choose_lyrs([120, 18]).is_err());
        let mut words = vec![0x01010101];
        for _ in 0..13 {
            words.extend([0x01010203, 12, 32]);
        }
        let (p, mut s) = script(&words)?;
        for _ in 0..13 {
            next(&p, &mut s)?;
        }
        assert!(next(&p, &mut s).is_err());
        assert_eq!(s.scene.choices.len(), 12);
        Ok(())
    }
}
