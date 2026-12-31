// SPDX-License-Identifier: MPL-2.0
//! LYRSADV's numeric picture names use a separate list from textual speakers.
use super::*;

impl Script {
    pub(super) fn more_text_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |i: usize| word(&self.code, pos + i * 4);
        let arg = |i| value(s, raw(i)?);
        match op {
            // 414786 and 414a02 both call 46a9e0(key, raw FL index).
            // 46ac20 walks newest first. There is no per-key pop, so
            // replacing an entry preserves all observable lookups.
            0x06000003 | 0x06010003 => {
                let file = raw(1)?;
                let key = arg(2)?;
                ensure!(
                    s.pj.aliases.len() < 65536 || s.pj.aliases.contains_key(&key),
                    "PJADV picture name limit"
                );
                s.pj.aliases.insert(key, file);
                s.put(0x40000000, 1)?;
            }
            // 414831 reads all three operands before the lookup. A miss
            // or zero entry leaves both the old layer and result intact.
            0x06000104 => {
                let (slot, key, mode) = (arg(1)?, arg(2)?, arg(3)?);
                if let Some(&file) = s.pj.aliases.get(&key).filter(|&&file| file != 0) {
                    if slot <= 0 {
                        return self.named_picture(s, slot, file, mode);
                    }
                    let output = self.place_file_layer(slot, file, mode, s)?;
                    s.put(0x40000000, slot)?;
                    return Ok(output);
                }
            }
            0x04050104 | 0x04050203 | 0x04050303 => {
                return self.program_step(s, op, pos);
            }
            0x04060103 | 0x04060304 => return self.playback_step(s, op, pos),
            0x04060203 => {
                // 413b60 reads two expressions, does a read-only handle
                // lookup (434380) and calls 434f40, a single RET.
                let _ = (arg(1)?, arg(2)?);
            }
            _ => unreachable!(),
        }
        Ok(Output::Continue)
    }

    // LYRSADV 41487C -> 43CB20. The script sees object+8, not the
    // renderer slot. A later call with that ID replaces the same object.
    fn named_picture(&self, s: &mut State, handle: i32, file: u32, mode: i32) -> Result<Output> {
        ensure!((0..=6).contains(&mode), "unsupported placement {mode}");
        let slot = if handle == 0 {
            let Some(slot) = s.pj.planes.picture_slot(&s.scene) else {
                // 4148AB -> 40D361, before 469460 marks the FL entry read.
                s.put(0x40000000, 0)?;
                return Ok(Output::Continue);
            };
            slot
        } else {
            let slot = s.pj.planes.slot(handle);
            ensure!(
                s.pj.planes.is_picture(slot),
                "unknown PJADV picture handle {handle:#x}"
            );
            slot
        };
        let output = self.place_layer_at(slot, file, mode, s)?;
        // 438AB1 / 4393DD: group zero and loose images use 5.
        // 43CB5A adds the context stride for handle generation. Drawing
        // and capture already account for context separately.
        let group =
            s.pj.picture_ops
                .group(slot)
                .filter(|g| *g != 0)
                .unwrap_or(5);
        s.pj.picture_ops.set_group(slot, group);
        s.pj.copy_order.insert(slot, group);
        let id =
            s.pj.planes
                .picture(slot, handle, group, s.pj.contexts.level())?;
        s.put(0x40000000, id)?;
        Ok(output)
    }

    // 40e82c (direct) and 41489f (by key) both call 43cb20 and mark
    // the resolved file read, using identical definition/anchor rules.
    pub(super) fn place_file_layer(
        &self,
        slot: i32,
        file: u32,
        mode: i32,
        s: &mut State,
    ) -> Result<Output> {
        ensure!(
            (0..4096).contains(&slot) && (0..=6).contains(&mode),
            "unsupported layer {slot} or placement {mode}"
        );
        self.place_layer_at(slot, file, mode, s)
    }

    fn place_layer_at(&self, slot: i32, file: u32, mode: i32, s: &mut State) -> Result<Output> {
        let name = self.used_file(s, file)?;
        s.pj.planes.forget(slot);
        s.pj.copy_order.remove(&slot);
        s.pj.thumbnails.0.remove(&slot);
        // LYRSADV 438FA6 calls 437970 before applying explicit
        // definition coordinates independently on each axis.
        let mut absolute = [false; 2];
        if let Some(body) = self.defs.get(&name.to_ascii_lowercase()) {
            for (key, _) in body.lines().filter_map(|l| l.split_once('=')) {
                absolute[0] |= key.trim().eq_ignore_ascii_case("xpos");
                absolute[1] |= key.trim().eq_ignore_ascii_case("ypos");
            }
        }
        let output = self.layer(s, slot, name)?;
        if mode != 0 && absolute != [true, true] {
            if !s.scene.sprites.contains_key(&slot) {
                s.scene.set_sprite(slot, 0, 0);
            }
            s.pj.planes.position(slot, mode, absolute);
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(words: &[u32]) -> Result<Script> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        let mut files = b"PJADV_FL0001".to_vec();
        files.extend(2u32.to_le_bytes());
        for name in ["old.epa", "new"] {
            files.extend(name.as_bytes());
            files.resize(files.len() + 32 - name.len(), 0);
        }
        Script::new(code, vec![], files)
    }
    include!("pj_more_text_tests.rs");
    #[test]
    fn numeric_names_share_a_table_but_survive_speaker_reset() -> Result<()> {
        let mut script = fixture(&[
            0x06000003, 1, 0x10000002, 0x06010003, 2, 7, 0x06010001, 0x06000104, 21, 0x10000002, 3,
        ])?;
        script.layer_definition("new", b"type=normal\nsrc=next.epa\nxpos=32")?;
        let mut s = State::default();
        s.pc = 32;
        s.put(0x10000002, 7)?;
        for _ in 0..3 {
            script.step(&mut s)?;
            assert_eq!(value(&s, 0x40000000)?, 1);
            assert!(s.pj.read_files.is_empty());
        }
        s.pj.copy_order.insert(21, 333);
        s.pj = serde_json::from_slice(&serde_json::to_vec(&s.pj)?)?;
        assert!(matches!(script.step(&mut s)?,Output::Picture(21,name) if name=="next.epa"));
        assert!(s.pj.read_files.contains(&2) && !s.pj.read_files.contains(&1));
        assert!(!s.pj.copy_order.contains_key(&21));
        assert_eq!(s.scene.sprites[&21].pose[0], 32);
        let offset = s.pj.planes.sized(21, [64, 64], None, [1280, 720]).unwrap();
        assert_eq!(offset, [0, 328]);
        assert_eq!(value(&s, 0x40000000)?, 21);
        assert_eq!(s.pc as usize, script.code.len());
        Ok(())
    }
    #[test]
    fn absent_names_and_native_ret_preserve_layer_and_result() -> Result<()> {
        let script = fixture(&[
            0x06000104, 1, 8, 2, 0x04060203, 1, 0x10000000, 0x06000003, 0, 8, 0x06000104, 1, 8, 2,
        ])?;
        let mut s = State::default();
        s.pc = 32;
        s.scene.pictures.insert(1, "old.epa".into());
        for i in 0..4 {
            s.put(0x40000000, 42)?;
            assert!(matches!(script.step(&mut s)?, Output::Continue));
            assert_eq!(value(&s, 0x40000000)?, if i == 2 { 1 } else { 42 });
            assert_eq!(s.scene.pictures[&1], "old.epa");
            assert!(s.pj.read_files.is_empty());
        }
        assert_eq!(s.pc as usize, script.code.len());
        Ok(())
    }
}
