// SPDX-License-Identifier: MPL-2.0
//! PJADV text handle playback, editable names and dispatch edge cases.
use super::*;
use crate::scene::Scene;

const RET: u32 = 0x40000000;
impl Script {
    pub(super) fn calculate_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let operand = |i: usize| value(s, word(&self.code, pos + i * 4)?);
        match op {
            // Indexed unary forms reach the helper with the ORIGINAL
            // opcode, not 02000702 / 02000802 / 02000b02. Every retail
            // helper evaluates the index, rejects the selector and returns
            // a null next PC: 040917 40816b->401d60, 110331 40a644->401cc0,
            // 190314 40dc63->401cf0. Surface this as a script error.
            0x02001703 | 0x02001803 | 0x02001b03 => {
                let index = operand(2)?;
                bail!("PJADV native unary helper rejected {op:#010x} at {pos:#x} (index {index})");
            }
            // LYRSADV SF+204e88 / +1ffaf4. Neither ID is registered:
            // 40e21c -> 40e577 -> 40e59e -> 41829a advances the PC by
            // the unsigned low-byte word count WITHOUT reading operands.
            // Retain only these two witnessed skips, not a wildcard arm.
            0x03001d05 | 0x03001e02 => {
                ensure!(
                    self.voice_capacity == 64,
                    "unverified PJADV dialect for {op:#x}"
                );
                s.pc = u32::try_from(pos + ((op & 255) as usize) * 4)?;
                if s.pc as usize != self.code.len() {
                    self.target(s.pc)?;
                }
            }
            // 40861f/40abb1/40e117: state 8 presents once; state 3
            // starts the handle's glyph clock and resumes automatically
            // once the animation drains (4195b9,4195f1), no input wait.
            0x03000903 => {
                let (id, mode) = (operand(1)?, operand(2)?);
                if mode != 0
                    && let Some(f) = s.pj.ui.formats.get_mut(&id)
                {
                    let preset = (s.pj.flags >> 4) & 15;
                    // 46ef75..46f050: spacing, clock step and glyph fade.
                    let (step, inc, fade) = match preset {
                        0 if s.pj.text_speed == 0 => (0, 0, 0),
                        0 => {
                            let step = (100 - s.pj.text_speed.clamp(0, 100)) as u32;
                            (step, step.min(10) * 2, step.min(10) / 2)
                        }
                        1 => (3, 2, 2),
                        2 => (3, 6, 1),
                        3 => (1, 6, 1),
                        _ => bail!("unverified PJADV handle speed {preset}"),
                    };
                    let ms = f.start_handle(step, inc, fade);
                    if ms != 0 {
                        if s.pj.skip & 15 != 0 {
                            f.advance_handle(ms);
                        } else {
                            s.scene.delay = ms;
                            s.scene.skippable = true;
                        }
                    }
                }
                s.scene.dirty = true;
                return Ok(Output::Frame);
            }
            // 40e5a9/42aee0: modal dialog #115 returns through RET.
            // Only OK edits the target handle; copying to the protagonist
            // is separate, via 03010302.
            0x03010202 => {
                return Ok(Output::AgeEdit(crate::age::edit::Dialog::pj_name(operand(
                    1,
                )?)));
            }
            0x03010302 => {
                // 40e6ca looks up the handle before touching 6c5f44.
                let id = operand(1)?;
                if s.pj.ui.boxes.contains_key(&id) {
                    let text =
                        s.pj.ui
                            .formats
                            .get(&id)
                            .map(|f| f.name_text())
                            .unwrap_or_default();
                    let (bytes, _, loss) = encoding_rs::SHIFT_JIS.encode(&text);
                    ensure!(!loss && bytes.len() < 32, "PJADV name outside CP932 buffer");
                    s.pj.default_name.get_or_insert_with(String::new);
                    s.pj.current_name = text;
                }
            }
            _ => bail!("unexpected PJADV calculation {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

impl Settings {
    pub(super) fn advance_text_handles(&mut self, scene: &mut Scene, dt: u32) {
        if scene.delay == 0 {
            return;
        }
        for format in self.ui.formats.values_mut() {
            scene.dirty |=
                format.advance_handle(if self.skip & 15 == 0 { dt } else { scene.delay });
        }
    }

    // 42ae03/42ae17: GetWindowTextA, force bytes 8 and 9 to NUL,
    // clear the target, write, and EndDialog(1). Do not emit half a DBCS
    // character at the boundary. Cancel leaves the previous text intact.
    pub(crate) fn finish_name_input(s: &mut State, id: i32, name: Option<&str>) -> Result<()> {
        s.put(RET, i32::from(name.is_some()))?;
        if let Some(text) = name
            && let Some(b) = s.pj.ui.boxes.get(&id)
        {
            let f = s.pj.ui.formats.entry(id).or_default();
            f.clear();
            f.write(b, text);
            s.scene.dirty = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(ops: &[u32]) -> (Script, State) {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(ops.iter().flat_map(|n| n.to_le_bytes()));
        let p = Script::new(code, b"PJADV_TF0001\0\0\0\0Ann\0".to_vec(), vec![]).unwrap();
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        s.pj.ui
            .boxes
            .insert(5, [0, 0, 200, 60, 16, 18, 22, 0xffffff, 0]);
        s.pj.ui.formats.insert(5, Default::default());
        (p, s)
    }
    fn glyphs(s: &State) -> Vec<serde_json::Value> {
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        layers[&150005]["paint"]["glyphs"]
            .as_array()
            .unwrap()
            .clone()
    }
    #[test]
    fn pj_calculate_native_rejected_selectors_do_not_mutate_the_indirect_cell() {
        for op in [0x02001703, 0x02001803, 0x02001b03] {
            let (p, mut s) = script(&[op, 0x10000000, 0x20000000]);
            s.put(0x20000000, 3).unwrap();
            s.put(0x10000003, 18).unwrap();
            s.put(RET, 92).unwrap();
            let err = p.step(&mut s).err().unwrap();
            assert!(err.to_string().contains("index 3"));
            assert_eq!(s.ints[&0x10000003], 18);
            assert_eq!(s.ints[&RET], 92);
        }
    }
    #[test]
    fn pj_calculate_lyrs_operand_skip_preserves_ret_and_advances_in_words() {
        let (p, mut s) = script(&[
            0x03001d05, 6, 17, 1280, 0, 0x03001e02, 6, 0x02000103, 0x30000000, RET, 0x00101902,
            3000,
        ]);
        s.put(RET, 73).unwrap();
        for expected in [52, 60, 72] {
            p.step(&mut s).unwrap();
            assert_eq!(s.pc, expected);
        }
        assert_eq!(s.ints[&0x30000000], 73);
        let (other, mut s) = script(&[0x03001e02, 6]);
        assert!(other.step(&mut s).is_err());
    }
    #[test]
    fn pj_calculate_handle_frame_zero_mode_and_fade_preserve_the_message() {
        let (p, mut s) = script(&[
            0x03000303, 5, 16, 0x03000903, 5, 0, 0x03000903, 5, 1, 0x03000903, 5, 1,
        ]);
        s.pj.flags = 1 << 4;
        s.scene.message = "old".into();
        p.step(&mut s).unwrap();
        assert!(matches!(p.step(&mut s).unwrap(), Output::Frame));
        assert_eq!(s.scene.delay, 0);
        assert_eq!(glyphs(&s).len(), 3);
        assert!(matches!(p.step(&mut s).unwrap(), Output::Frame));
        assert!(!s.scene.waiting);
        assert_eq!(s.scene.delay, 100);
        assert!(glyphs(&s).is_empty());
        s.pj.advance(&mut s.scene, 34).unwrap();
        assert_eq!(glyphs(&s).len(), 1);
        assert_eq!(glyphs(&s)[0]["character"], "A");
        assert_eq!(glyphs(&s)[0]["color"][3], 128);
        s.pj.advance(&mut s.scene, 66).unwrap();
        let glyphs = glyphs(&s);
        assert_eq!(glyphs.len(), 3);
        assert_eq!(glyphs[2]["color"][3], 255);
        assert_eq!(s.scene.message, "old");
        s.scene.delay = 0;
        p.step(&mut s).unwrap();
        assert_eq!(s.scene.delay, 0, "completed entries must not restart");
    }
    #[test]
    fn pj_calculate_name_editor_target_cancel_copy_compare_reset() {
        let (p, mut s) = script(&[
            0x03010002, 16, 0x03010202, 5, 0x03010302, 5, 0x03010401, 0x03010302, 6, 0x03010101,
            0x03010401,
        ]);
        p.step(&mut s).unwrap();
        assert!(matches!(p.step(&mut s).unwrap(), Output::AgeEdit(_)));
        Settings::finish_name_input(&mut s, 5, Some("春子")).unwrap();
        assert_eq!(s.ints[&RET], 1);
        assert_eq!(s.pj.current_name, "Ann");
        assert_eq!(glyphs(&s)[0]["character"], "春");
        Settings::finish_name_input(&mut s, 5, None).unwrap();
        assert_eq!(s.ints[&RET], 0);
        p.step(&mut s).unwrap();
        assert_eq!(s.pj.current_name, "春子");
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&RET], 0);
        p.step(&mut s).unwrap();
        assert_eq!(s.pj.current_name, "春子");
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&RET], 1);
        assert_eq!(s.pj.current_name, "Ann");
    }
}
