// SPDX-License-Identifier: MPL-2.0
//! Extended SF0001 button commands and independent pointer regions.
use super::*;
use crate::pj_buttons::Groups;

impl Script {
    pub(super) fn button_op(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |i: usize| word(&self.code, pos + 4 * i);
        let v = |i| value(s, raw(i)?);
        let g = v(1)?;
        match op {
            0x01070008 => {
                let (x, y) = (v(2)?, v(3)?);
                let rect = [x, y, x.wrapping_add(v(4)?), y.wrapping_add(v(5)?)];
                let enter = self.target(raw(6)?)?;
                let leave = self.target(raw(7)?)?;
                s.pj.groups.area(g, rect, enter, leave)?;
                s.put(0x40000000, g)?;
            }
            0x01070102 => s.pj.groups.move_area(g, None),
            0x01070204 => {
                let delta = [v(2)?, v(3)?];
                s.pj.groups.move_area(g, Some(delta));
            }
            0x01020603 => {
                let mask = raw(2)?;
                if !(0..32).contains(&g) {
                    for id in 0..32 {
                        s.pj.groups.clear(id, &mut s.scene);
                    }
                    s.pj.groups.forget_all();
                } else {
                    ensure!(
                        mask == 0,
                        "unsupported indexed button mask {}",
                        self.file(mask)?
                    );
                    s.pj.groups.clear(g, &mut s.scene);
                    s.pj.contexts.group(g);
                    s.pj.groups.allocate(g);
                }
            }
            0x01021006 => {
                let rect = [v(2)?, v(3)?, v(4)?, v(5)?];
                if s.pj.groups.exists(g) {
                    s.pj.groups.clip.insert(g, rect);
                }
            }
            0x01020705 | 0x01020706 | 0x01020d0b => {
                let ext = op == 0x01020d0b;
                let id = if ext && !(0..32).contains(&g) {
                    let Some(id) = (1..32).find(|&id| !s.pj.groups.exists(id)) else {
                        return Ok(Output::Continue);
                    };
                    id
                } else {
                    g
                };
                if !ext && !s.pj.groups.exists(id) {
                    return Ok(Output::Continue);
                }
                let key = Groups::key(id, v(2)?)?;
                let (bounds, file, pc) = if ext {
                    ([v(3)?, v(4)?, v(5)?, v(6)?], raw(7)?, raw(8)?)
                } else {
                    let mode = if op == 0x01020706 { v(3)? } else { 0 };
                    ensure!((0..=1).contains(&mode), "unknown indexed button mode");
                    let i = if op == 0x01020706 { 4 } else { 3 };
                    ([0; 4], raw(i)?, raw(i + 1)?)
                };
                let name = self.file(file)?;
                let builtin = matches!(pc, 0xffff0001..=0xffff0004 | 0xffff0101);
                if !builtin {
                    self.target(pc)?;
                }
                // LYRSADV 40A204 advances eight bytes after reading the
                // additional destination. The final word is never loaded.
                let extra = if ext && builtin && raw(9)? != 0 {
                    Some(self.target(raw(9)?)?)
                } else {
                    None
                };
                let anim = self
                    .defs
                    .get(&name.to_ascii_lowercase())
                    .and_then(|body| body.lines().find_map(|l| l.strip_prefix("anime=")))
                    .map(str::to_owned);
                s.pj.groups.remove_entry(key, &mut s.scene);
                if !s.pj.groups.exists(g) {
                    s.pj.contexts.group(g);
                }
                s.pj.groups.register(key, bounds, pc, anim)?;
                let entry = s.pj.groups.entries.get_mut(&key).unwrap();
                entry.extra = extra;
                entry.indexed = !ext;
                return self.place(s, key, name, true);
            }
            _ => {
                let index = v(2)?;
                if !s.pj.groups.exists(g) {
                    return Ok(Output::Continue);
                }
                if op == 0x01020e05 || op == 0x01020a05 {
                    // 4235C0 assigns top-left, 4236B0 adds deltas. Index FF
                    // updates every rectangular item, including attachments.
                    let mut delta = [v(3)?, v(4)?];
                    let range = if op == 0x01020e05 && index as u32 >= 255 {
                        0..255
                    } else {
                        index..index.saturating_add(1)
                    };
                    for i in range {
                        let key = Groups::key(g, i)?;
                        let Some(item) = s.pj.groups.entries.get_mut(&key) else {
                            continue;
                        };
                        if item.indexed {
                            continue;
                        }
                        if op == 0x01020a05 {
                            for a in 0..2 {
                                delta[a] = delta[a].wrapping_sub(item.bounds[a]);
                            }
                        }
                        for a in 0..4 {
                            item.bounds[a] = item.bounds[a].wrapping_add(delta[a % 2]);
                        }
                        for slot in std::iter::once(&key).chain(&item.children) {
                            if let Some(sp) = s.scene.sprites.get_mut(slot) {
                                let mut pose = sp.pose;
                                for a in 0..2 {
                                    pose[a] = pose[a].saturating_add(delta[a]);
                                }
                                sp.animate(pose, 0)?;
                            }
                        }
                    }
                    s.scene.dirty = true;
                    return Ok(Output::Continue);
                }
                let key = Groups::key(g, index)?;
                let Some(button) = s.pj.groups.entries.get(&key) else {
                    return Ok(Output::Continue);
                };
                match op {
                    0x01020304 => {
                        let mode = v(3)?;
                        if (0..=2).contains(&mode) {
                            s.pj.groups.item_state(key, mode, &mut s.scene);
                        }
                    }
                    0x01020903 => s.pj.groups.remove_entry(key, &mut s.scene),
                    0x01020b04 => {
                        let alpha = v(3)?;
                        if let Some(sp) = s.scene.sprites.get_mut(&key) {
                            let mut pose = sp.pose;
                            pose[4] = alpha.clamp(0, 255);
                            sp.animate(pose, 0)?;
                            s.pj.alpha.insert(key, alpha);
                        }
                    }
                    0x01020c03 => {
                        let [l, t, r, b] = button.bounds;
                        return Ok(Output::WarpPointer([
                            l.wrapping_add(r) / 2,
                            t.wrapping_add(b) / 2,
                        ]));
                    }
                    0x01020f05 => {
                        let name = self.file(v(3)? as u32)?;
                        let mode = v(4)?;
                        ensure!(
                            (0..=3).contains(&mode),
                            "unsupported PJADV child graphic flags {mode:#x}"
                        );
                        let Some(base) = s.scene.sprites.get(&key).map(|sp| sp.pose) else {
                            return Ok(Output::Continue);
                        };
                        let slot = (8192..32768)
                            .find(|i| {
                                !s.scene.sprites.contains_key(i)
                                    && !s.scene.pictures.contains_key(i)
                            })
                            .context("PJADV child graphic capacity")?;
                        let out = self.place(s, slot, name, false)?;
                        if !s.scene.sprites.contains_key(&slot) {
                            s.scene.set_sprite(slot, 0, 0);
                        }
                        let sp = s.scene.sprites.get_mut(&slot).unwrap();
                        let mut pose = sp.pose;
                        for axis in 0..2 {
                            if mode & 1 != 0 {
                                pose[axis] = pose[axis].saturating_add(base[axis]);
                            }
                        }
                        sp.animate(pose, 0)?;
                        s.pj.groups
                            .entries
                            .get_mut(&key)
                            .unwrap()
                            .children
                            .push(slot);
                        return Ok(out);
                    }
                    _ => bail!("unsupported PJADV button operation {op:#x}"),
                }
            }
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::service::{InputFrame, buttons as b};

    fn setup(words: &[u32]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(
            [0x01000401u32, 0x01000401]
                .iter()
                .chain(words)
                .flat_map(|v| v.to_le_bytes()),
        );
        let mut files = b"PJADV_FL0001".to_vec();
        files.extend(1u32.to_le_bytes());
        files.extend(b"part");
        files.resize(48, 0);
        let script = Script::new(code, vec![], files)?
            .definitions(b"[part]\nsrc=atlas.epa\nxpos=4\nypos=7\nfilepos=1,2,8,9\n")?;
        Ok((
            script,
            State {
                pc: 40,
                ..Default::default()
            },
        ))
    }
    #[test]
    fn pj_buttons_click_wait_timeout_is_resolved_and_strict() -> Result<()> {
        let (script, mut s) = setup(&[
            0x01000602,
            0x10000001,
            0x01000602,
            0,
            0x01000602,
            0x0fff_ffff,
            0x01000602,
            0x0fff_fffe,
            0x01000602,
            0xf0000000,
        ])?;
        let resume = |s: &mut State, dt, keys| {
            s.scene
                .resume(dt, &InputFrame::default(), keys, [800, 600], &mut s.pc)
        };
        s.put(0x10000001, 33)?;
        script.step(&mut s)?;
        assert_eq!(s.pc, 48);
        assert!(!resume(&mut s, 20, 0)?);
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert!(!resume(&mut s, 13, 0)?);
        assert!(resume(&mut s, 1, 0)?);
        for _ in 0..2 {
            script.step(&mut s)?;
            assert!(s.scene.pj_timeout.is_none());
            assert!(!resume(&mut s, 1000, 0)?);
            assert!(resume(&mut s, 0, b::MOUSE_LEFT)?);
        }
        script.step(&mut s)?;
        assert_eq!(s.scene.pj_timeout, Some(u32::MAX - 1));
        assert!(resume(&mut s, 1, b::ENTER)?);
        assert!(s.scene.pj_timeout.is_none());
        assert!(script.step(&mut s).is_err());
        assert!(!s.scene.waiting);
        Ok(())
    }

    #[test]
    fn pj_buttons_rectangle_activation_respects_script_dialect() -> Result<()> {
        // The early style record and the late elapsed-time query are the
        // same dialect markers used by Script::new, not game names.
        for (marker, disabled_before, disabled_after) in [
            (0x80030b14, true, false),
            (0, false, true),
            (0x00410103, false, false),
        ] {
            let mut words = vec![
                0x0102010a, 2, 0, 4, 7, 12, 16, 0, 1, 32, 0x01020203, 2, 1, 0x01020304, 2, 0, 1,
            ];
            if marker != 0 {
                words.push(marker);
                words.resize(words.len() + if marker == 0x80030b14 { 20 } else { 2 }, 0);
            }
            let (script, mut s) = setup(&words)?;
            let key = Groups::key(2, 0)?;
            script.step(&mut s)?;
            assert_eq!(s.pj.groups.entries[&key].disabled, disabled_before);
            script.step(&mut s)?;
            assert_eq!(s.pj.groups.entries[&key].disabled, disabled_after);
            let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
            s.pj.groups.polling = true;
            let f = InputFrame {
                pointer_x: 6,
                pointer_y: 8,
                ..Default::default()
            };
            Groups::dispatch(&mut s, &f, b::MOUSE_LEFT)?;
            if disabled_after {
                assert!(s.returns.is_empty());
                script.step(&mut s)?;
                Groups::dispatch(&mut s, &f, b::MOUSE_LEFT)?;
            }
            assert_eq!(s.pc, 32);
            assert_eq!(s.returns.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn pj_buttons_initial_highlight_does_not_redirect_confirm() -> Result<()> {
        let (script, mut s) = setup(&[
            0x0102010a, 2, 0, 4, 7, 12, 16, 0x10000003, 1, 32, 0x01020203, 2, 1,
        ])?;
        s.put(0x10000003, 2)?;
        let key = Groups::key(2, 0)?;
        script.step(&mut s)?;
        let crop = s.scene.sprites[&key].crop;
        s.pj.groups
            .publish(key, [64, 64], crop, [[1, 2], [20, 22]])?;
        script.step(&mut s)?;
        assert_eq!(s.scene.sprites[&key].crop, Some([20, 22, 8, 9]));
        s.pj.groups.polling = true;
        Groups::dispatch(&mut s, &InputFrame::default(), b::ENTER)?;
        assert!(s.returns.is_empty());
        Groups::dispatch(&mut s, &InputFrame::default(), b::DOWN | b::ENTER)?;
        assert_eq!(s.pc, 32);
        Ok(())
    }

    #[test]
    fn pj_buttons_builtin_destinations_work_in_both_layouts() -> Result<()> {
        for op in [0x01020109, 0x0102010a] {
            let mut words = vec![op, 2, 0, 4, 7, 12, 16];
            if op == 0x0102010a {
                words.push(0);
            }
            words.extend([1, 0xffff0101, 0x01020203, 2, 1]);
            let (script, mut s) = setup(&words)?;
            script.step(&mut s)?;
            script.step(&mut s)?;
            s.pj.groups.polling = true;
            Groups::dispatch(&mut s, &InputFrame::default(), b::DOWN | b::ENTER)?;
            assert!(s.pj.auto());
            assert!(s.returns.is_empty());
        }
        Ok(())
    }

    #[test]
    fn pj_buttons_region_enter_leave_relocate_delete() -> Result<()> {
        let (script, mut s) = setup(&[
            0x01070008, 21, 100, 80, 50, 20, 32, 36, 0x01070204, 21, 15, 0, 0x01070102, 21,
        ])?;
        script.step(&mut s)?;
        assert_eq!(s.ints[&0x40000000], 21);
        s.scene.waiting = true;
        let mut f = InputFrame {
            pointer_x: 100,
            pointer_y: 80,
            ..Default::default()
        };
        Groups::hover(&mut s, &f, 0)?;
        assert_eq!(s.pc, 32);
        script.step(&mut s)?;
        assert!(s.scene.waiting);
        Groups::hover(&mut s, &f, 0)?;
        assert!(s.returns.is_empty());
        f.pointer_x = 150;
        Groups::hover(&mut s, &f, 0)?;
        assert_eq!(s.pc, 36);
        script.step(&mut s)?;
        script.step(&mut s)?;
        Groups::hover(&mut s, &f, 0)?;
        assert_eq!(s.pc, 32);
        script.step(&mut s)?;
        script.step(&mut s)?;
        Groups::hover(&mut s, &Default::default(), 0)?;
        assert!(s.returns.is_empty());
        Ok(())
    }

    #[test]
    fn pj_buttons_child_move_alpha_warp_remove() -> Result<()> {
        let (script, mut s) = setup(&[
            0x0102010a, 2, 0, 4, 7, 12, 16, 1, 1, 32, 0x01020f05, 2, 0, 1, 3, 0x01020a05, 2, 0, 14,
            27, 0x01020e05, 2, 255, 1, 3, 0x01020b04, 2, 0, 102, 0x01020c03, 2, 0, 0x01020903, 2,
            0,
        ])?;
        let Output::Picture(key, _) = script.step(&mut s)? else {
            panic!()
        };
        let Output::Picture(child, _) = script.step(&mut s)? else {
            panic!()
        };
        for _ in 0..3 {
            script.step(&mut s)?;
        }
        assert_eq!(s.scene.sprites[&key].pose, [15, 30, 1000, 1000, 102]);
        assert_eq!(&s.scene.sprites[&child].pose[..2], &[19, 37]);
        assert!(matches!(
            script.step(&mut s)?,
            Output::WarpPointer([19, 34])
        ));
        script.step(&mut s)?;
        assert!(s.scene.sprites.is_empty() && s.pj.groups.exists(2));
        Ok(())
    }

    #[test]
    fn pj_buttons_disabled_clipped_and_builtin_callback() -> Result<()> {
        let (script, mut s) = setup(&[
            0x01020d0b, 2, 0, 4, 7, 12, 16, 1, 0xffff0101, 32, 36, 0x01020203, 2, 1, 0x01021006, 2,
            8, 7, 20, 20, 0x01020304, 2, 0, 0, 0x01020304, 2, 0, 1,
        ])?;
        for _ in 0..4 {
            script.step(&mut s)?;
        }
        s.pj.groups.polling = true;
        let click = |s: &mut State, x| {
            Groups::dispatch(
                s,
                &InputFrame {
                    pointer_x: x,
                    pointer_y: 8,
                    ..Default::default()
                },
                b::MOUSE_LEFT,
            )
        };
        click(&mut s, 9)?;
        assert!(!s.pj.auto());
        script.step(&mut s)?;
        click(&mut s, 6)?;
        assert!(!s.pj.auto());
        click(&mut s, 9)?;
        assert!(s.pj.auto());
        assert_eq!(s.pc, 32);
        Ok(())
    }
    #[test]
    fn pj_buttons_compiled_atlas_dimensions_both_strides() -> Result<()> {
        for (stride, kind, xy, uv) in [
            (3400usize, 20u32, 3292usize, 3368usize),
            (5752, 29, 5620, 5704),
        ] {
            let (script, mut s) = setup(&[0x0102010a, 2, 0, 4, 7, 12, 16, 1, 1, 32])?;
            let mut data = b"PJGraphicDef".to_vec();
            data.extend(1u32.to_le_bytes());
            data.resize(16 + stride, 0);
            let e = &mut data[16..];
            e[..4].copy_from_slice(&kind.to_le_bytes());
            e[68..72].copy_from_slice(b"part");
            e[100..109].copy_from_slice(b"sheet.epa");
            e[xy..xy + 4].copy_from_slice(&1177f32.to_le_bytes());
            e[xy + 4..xy + 8].copy_from_slice(&556f32.to_le_bytes());
            for (i, n) in [255u32, 168, 56, 56].into_iter().enumerate() {
                e[uv + 4 * i..uv + 4 * i + 4].copy_from_slice(&n.to_le_bytes());
            }
            let mut script = script;
            script.defs.clear();
            let script = script.definitions(&data)?;
            let Output::Picture(key, _) = script.step(&mut s)? else {
                panic!()
            };
            assert_eq!(s.scene.sprites[&key].pose[..2], [1177, 556]);
            assert_eq!(s.scene.sprites[&key].crop, Some([255, 168, 56, 56]));
            s.scene.pictures.insert(key, "sheet.epa".into());
            s.scene.sprites.get_mut(&key).unwrap().size = Some([512, 512]);
            s.pj.groups.activate(2, 0);
            let mut layers = s.scene.layers([1280, 720]);
            s.pj.decorate(&s.scene, &mut layers);
            let layer = &layers[&(100002 + key as u32)];
            if stride == 5752 {
                assert_eq!(layer["order"][0], 41029);
            } else {
                assert_eq!(layer["order"][0], key);
            }
        }
        Ok(())
    }
}
