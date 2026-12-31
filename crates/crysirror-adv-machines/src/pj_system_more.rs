// SPDX-License-Identifier: MPL-2.0
//! SF0001 chapter queries and indirect transfers. Script labels, text
//! offsets and return addresses are all byte offsets in their own tables.
use super::*;
use crysirror_win32::nls::{collate, cp932};

const RET: u32 = 0x40000000;

impl Script {
    // 110331 406AE4 / 190314 4085AD clears a 256-byte buffer and copies
    // TF bytes. Ordinary dialogue decoding normalizes CRLF. Doing that to
    // this buffer would change both lstrlenA and the saved chapter name.
    pub(super) fn chapter_text(&self, at: u32) -> Result<String> {
        if at == 0 {
            return Ok(String::new());
        }
        self.chapter_string(at, 256)
    }

    fn chapter_string(&self, at: u32, capacity: usize) -> Result<String> {
        ensure!(at >= 12, "PJADV chapter offset inside TF header");
        let rest = self
            .text
            .get(at as usize..)
            .context("invalid PJADV chapter offset")?;
        let end = rest
            .iter()
            .take(capacity)
            .position(|&b| b == 0)
            .context("unterminated or oversized PJADV chapter string")?;
        let units = cp932::decode(&rest[..end]);
        ensure!(
            cp932::encode(&units).len() == end,
            "invalid CP932 chapter text"
        );
        Ok(String::from_utf16(&units)?)
    }

    pub(super) fn system_more(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let operand = |n: usize| value(s, word(&self.code, pos + 4 * n)?);
        match op {
            // 4070F2 -> lstrlenA(5E56D8), 408B50 -> lstrlenA(6C5F70).
            0x01002501 => {
                let chapter = s.chapter.split('\0').next().unwrap_or_default();
                let units = chapter.encode_utf16().collect::<Vec<_>>();
                let bytes = cp932::encode(&units);
                ensure!(
                    cp932::decode(&bytes) == units,
                    "PJADV chapter outside CP932"
                );
                s.put(RET, i32::try_from(bytes.len())?)?;
            }
            // 190314 408C0B -> 4299D0 visits enabled controls and
            // 429600 -> 423C00/4266C0 leaves the focused button. The
            // 110331 handler at 40712E takes a mask despite the low byte.
            // Its button arm at 40716F visits all 32 registered groups.
            0x01002701 => {
                let mask = if self.starts.get(pos / 4 + 1) == Some(&false) {
                    let mask = operand(1)?;
                    s.pc += 4;
                    mask
                } else {
                    7
                };
                if mask & 1 != 0 {
                    s.pj.release_choice_hover(&mut s.scene);
                }
                if mask & 4 != 0 {
                    let legacy = self.starts.get(pos / 4 + 1) == Some(&false);
                    s.pj.scrolls.release_hover(&mut s.scene, legacy);
                }
                if mask & 2 != 0 {
                    s.pj.groups.release_hover(&mut s.scene);
                }
            }
            // 408BA4 resolves both operands before checking the selector.
            // 4023D0 returns NULL for offset zero, distinct from a pointer
            // to an empty TF string. The first lstrcmpA argument is non-null.
            0x01002803 => {
                let selector = operand(1)?;
                let at = operand(2)? as u32;
                if selector == 0x1000d {
                    let order = if at == 0 {
                        std::cmp::Ordering::Greater
                    } else {
                        let text = self.chapter_string(at, 65537)?;
                        let key = |text: &str| {
                            collate::sort_key(&text.encode_utf16().collect::<Vec<_>>(), 0)
                        };
                        key(s.chapter.split('\0').next().unwrap_or_default()).cmp(&key(&text))
                    };
                    s.put(RET, order as i32)?;
                }
            }
            // 408C7A and 408CD5 never send word 1 to the variable
            // resolver. 406F1C clears EDI, so mode zero is a plain jump.
            // 46A1B0 returns false at depth 255: a call then falls through
            // without following or even dereferencing the label.
            0x01009004 | 0x01009103 => {
                let call = op == 0x01009103 || operand(2)? != 0;
                let target = operand(if op == 0x01009103 { 2 } else { 3 })? as u32;
                if !call {
                    s.pc = self.target(target)?;
                } else if s.returns.len() < 255 {
                    s.call(self.target(target)?)?;
                }
            }
            _ => bail!("unknown PJADV extended system instruction {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn script(words: &[u32], strings: &[u8]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|n| n.to_le_bytes()));
        let mut tf = b"PJADV_TF0001".to_vec();
        tf.extend_from_slice(strings);
        Ok((
            Script::new(code, tf, vec![])?,
            State {
                pc: 32,
                ..Default::default()
            },
        ))
    }

    #[test]
    fn chapter_is_an_ansi_buffer_and_null_assignment_clears_it() -> Result<()> {
        let (p, mut s) = script(
            &[0x01000d02, 12, 0x01002501, 0x01000d02, 0, 0x01002501],
            b"A\x82\xa0\r\n\0",
        )?;
        p.step(&mut s)?;
        assert_eq!(s.chapter, "Aあ\r\n");
        p.step(&mut s)?;
        assert_eq!(s.ints[&RET], 5);
        p.step(&mut s)?;
        assert!(s.chapter.is_empty());
        p.step(&mut s)?;
        assert_eq!(s.ints[&RET], 0);
        let (p, mut s) = script(&[0x01000d02, 12, 0x01002501], b"\xf0\x40\0")?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert_eq!(s.ints[&RET], 2);
        let (p, mut s) = script(&[0x01000d02, 12], &[65; 256])?;
        assert!(p.step(&mut s).is_err());
        Ok(())
    }

    #[test]
    fn chapter_compare_resolves_cells_and_keeps_ret_for_other_selectors() -> Result<()> {
        let (p, mut s) = script(&[0x01002803, 0x10000000, 0x20000002], b"a\0b\0c\0\0")?;
        s.put(0x10000000, 0x1000d)?;
        s.chapter = "b".into();
        for (offset, expected) in [(12, 1), (14, 0), (16, -1)] {
            s.pc = 32;
            s.put(0x20000002, offset)?;
            p.step(&mut s)?;
            assert_eq!(s.ints[&RET], expected);
        }
        s.chapter.clear();
        for (offset, expected) in [(0, 1), (18, 0)] {
            s.pc = 32;
            s.put(0x20000002, offset)?;
            p.step(&mut s)?;
            assert_eq!(s.ints[&RET], expected);
        }
        s.put(0x10000000, 0)?;
        s.put(0x20000002, -1)?;
        s.put(RET, 37)?;
        s.pc = 32;
        p.step(&mut s)?;
        assert_eq!(s.ints[&RET], 37);
        s.put(0x10000000, 0x1000d)?;
        s.pc = 32;
        assert!(p.step(&mut s).is_err());
        Ok(())
    }

    #[test]
    fn indirect_jump_and_call_use_byte_addresses_and_independent_return_depth() -> Result<()> {
        let (p, mut s) = script(
            &[
                0x01009004,
                u32::MAX,
                0x10000000,
                0x10000001, // 32
                0x01009103,
                u32::MAX,
                0x10000001, // 48
                0x01000001, // 60
                0x01000b02,
                31,         // 64
                0x01000401, // 72
            ],
            &[],
        )?;
        s.put(0x10000001, 64)?;
        p.step(&mut s)?;
        assert_eq!(s.pc, 64);
        assert!(s.returns.is_empty());
        s.pc = 32;
        s.put(0x10000000, -2)?;
        for (pc, resume) in [(32, 48), (48, 60)] {
            assert_eq!(s.pc, pc);
            p.step(&mut s)?;
            assert_eq!(s.returns, [resume]);
            assert_eq!(s.pc, 64);
            assert!(s.pj.at_root());
            p.step(&mut s)?;
            assert_eq!(s.ints[&RET], 31);
            p.step(&mut s)?;
            assert_eq!(s.pc, resume);
            assert!(s.returns.is_empty());
        }
        Ok(())
    }

    #[test]
    fn call_limit_does_not_block_plain_jump_or_follow_a_rejected_call() -> Result<()> {
        let (p, mut s) = script(
            &[
                0x01009004, 0, 0x10000000, 0x10000001, 0x01009103, 0, 36, 0x01000001,
            ],
            &[],
        )?;
        s.returns = vec![60; 255];
        s.put(0x10000000, 1)?;
        s.put(0x10000001, 36)?;
        p.step(&mut s)?;
        assert_eq!(s.pc, 48);
        p.step(&mut s)?;
        assert_eq!(s.pc, 60);
        assert_eq!(s.returns.len(), 255);
        s.pc = 32;
        s.put(0x10000000, 0)?;
        s.put(0x10000001, 60)?;
        p.step(&mut s)?;
        assert_eq!(s.pc, 60);
        s.returns.clear();
        s.pc = 48;
        assert!(p.step(&mut s).is_err());
        assert!(s.returns.is_empty());
        Ok(())
    }

    fn focused_button(s: &mut State) -> Result<i32> {
        use crate::pj_buttons::{Groups, Images};
        let k = Groups::key(1, 0)?;
        s.scene.set_sprite(k, 0, 0);
        s.scene.sprites.get_mut(&k).unwrap().crop = Some([0, 0, 16, 16]);
        let g = &mut s.pj.groups;
        g.register(k, [0, 0, 16, 16], 36, None)?;
        g.enable(1, true);
        g.polling = true;
        g.publish(k, [32, 16], Some([0, 0, 16, 16]), [[0, 0], [16, 0]])?;
        let mut images = Images::default();
        images.states[1].image = Some("over".into());
        images.states[2].image = Some("leave".into());
        g.publish_images(k, images)?;
        g.item_state(k, 2, &mut s.scene);
        Ok(k)
    }

    #[test]
    fn lyrs_hover_release_drops_focus_and_keeps_button_live() -> Result<()> {
        use crate::pj_buttons::Groups;
        use crysirror_core::service::{InputFrame, buttons};
        let (p, mut s) = script(&[0x01002701, 0x01000001], &[])?;
        let k = focused_button(&mut s)?;
        let f = InputFrame {
            pointer_x: 7,
            pointer_y: 9,
            ..Default::default()
        };
        Groups::dispatch(&mut s, &f, 0)?;
        assert_eq!(s.scene.sprites[&k].crop, Some([16, 0, 16, 16]));
        assert_eq!(s.scene.pictures[&k], "over");
        p.step(&mut s)?;
        assert_eq!(s.pc, 36);
        assert_eq!(s.scene.sprites[&k].crop, Some([0, 0, 16, 16]));
        assert_eq!(s.scene.pictures[&k], "leave");
        assert!(s.pj.groups.enabled(1));
        Groups::dispatch(&mut s, &f, buttons::ENTER)?;
        assert!(s.returns.is_empty());
        Groups::dispatch(&mut s, &InputFrame { pointer_x: 8, ..f }, 0)?;
        assert_eq!(s.scene.pictures[&k], "over");
        Ok(())
    }

    #[test]
    fn tsadv_hover_word_is_not_a_label_and_respects_dynamic_mask() -> Result<()> {
        let (p, mut s) = script(
            &[
                0x00200d01, // 2011 extended duck controls
                0x01002701, 0x10000001, 0x01002701, 2, 0x01000001,
            ],
            &[],
        )?;
        let k = focused_button(&mut s)?;
        s.put(0x10000001, 1)?;
        assert!(p.target(40).is_err());
        assert!(p.target(48).is_err());
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert_eq!(s.pc, 44);
        assert_eq!(s.scene.pictures[&k], "over");
        p.step(&mut s)?;
        assert_eq!(s.pc, 52);
        assert_eq!(s.scene.pictures[&k], "leave");
        assert!(script(&[0x00200d01, 0x01002701], &[]).is_err());
        Ok(())
    }
}
