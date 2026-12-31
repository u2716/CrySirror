// SPDX-License-Identifier: MPL-2.0
//! PJADV host requests. The retail process launcher is deliberately unavailable:
//! FL or TF data must never become an executable command on the host.
use super::*;

#[derive(Clone, Default)]
pub(super) struct Requests {
    // LYRSADV 4B97D8..4B97E0 / TSADV 4961A8..4961B0. These are
    // process globals, independent of local script contexts and slots.
    on_exit: Option<Starter>,
    after_windowed: Option<Desktop>,
}
#[derive(Clone, PartialEq, Eq, Debug)]
struct Starter {
    file: String,
    flag: bool,
}
impl Starter {
    fn unsupported(&self) -> Result<()> {
        bail!(
            "PJADV 01001A04 requires external starter.exe (FL name length {}, flag {}), unsupported",
            self.file.len(),
            i32::from(self.flag)
        )
    }
}
#[derive(Clone)]
enum Desktop {
    Explorer(String),
    Volume,
}
impl Desktop {
    fn unsupported(&self) -> Result<()> {
        match self {
            Self::Explorer(path) => bail!(
                "PJADV 01002303 requires external explorer.exe (path length {}), unsupported",
                path.len()
            ),
            Self::Volume => {
                bail!("PJADV 01002401 requires external sndvol32.exe or SndVol.exe, unsupported")
            }
        }
    }
}
impl Settings {
    // 459568 calls 42EFD0 after window teardown. The player checks this
    // only after system data has been flushed and audio shut down.
    pub(crate) fn check_external_exit(&self) -> Result<()> {
        if let Some(request) = &self.external.on_exit {
            request.unsupported()?;
        }
        Ok(())
    }
    pub(super) fn check_external_windowed(&self) -> Result<()> {
        if let Some(request) = &self.external.after_windowed {
            request.unsupported()?;
        }
        Ok(())
    }
}
impl Script {
    pub(super) fn external_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |i: usize| word(&self.code, pos + i * 4);
        match op {
            // 406F15 / 4089C4. FL is literal, the remaining two arguments
            // are resolved. 402340 returns null for non-positive FL indices.
            0x01001a04 => {
                let id = raw(1)?;
                let flag = value(s, raw(2)?)? != 0;
                let immediate = value(s, raw(3)?)? != 0;
                let entry = if id as i32 > 0 {
                    Some(Starter {
                        file: self.file(id)?,
                        flag: flag && !immediate,
                    })
                } else {
                    None
                };
                // 424670 / 42ED80 clears the old registration first.
                // Immediate mode forces a zero flag and clears it again.
                s.pj.external.on_exit = entry;
                if immediate && let Some(request) = s.pj.external.on_exit.take() {
                    request.unsupported()?;
                }
            }
            0x01001b01 => s.pj.external.on_exit = None,
            0x01002303 | 0x01002401 => {
                let request = if op == 0x01002303 {
                    // 4070C3 / 408AF1 take a raw FL suffix and optional
                    // raw TF prefix. A null prefix selects the install root.
                    let suffix = self.file(raw(1)?)?;
                    let mut relative = self.text(raw(2)?)?;
                    relative.push_str(&suffix);
                    Desktop::Explorer(relative)
                } else {
                    Desktop::Volume
                };
                // 408ACD / 408AFF call 4055E0 only when fullscreen.
                // Fullscreen(Some(false)) checks the actual host state.
                if self.voice_capacity == 64 {
                    s.pj.external.after_windowed = Some(request);
                    return Ok(Output::Fullscreen(Some(false)));
                }
                request.unsupported()?;
            }
            _ => bail!("unexpected PJADV external opcode {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const RET: u32 = 0x40000000;
    fn program(ops: &[u32]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(ops.iter().flat_map(|n| n.to_le_bytes()));
        let mut fl = b"PJADV_FL0001".to_vec();
        fl.extend(1u32.to_le_bytes());
        fl.extend(b"help.txt");
        fl.resize(48, 0);
        let p = Script::new(code, b"PJADV_TF0001docs/\0".to_vec(), fl)?;
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        s.put(RET, 41)?;
        Ok((p, s))
    }
    #[test]
    fn pj_external_foreground_resolves_a_variable_without_touching_ret() -> Result<()> {
        let (p, mut s) = program(&[0x00500102, 0x30000001, 0x00500102, 0])?;
        s.put(0x30000001, -1)?;
        assert!(matches!(p.step(&mut s)?, Output::Foreground(true)));
        assert!(matches!(p.step(&mut s)?, Output::Foreground(false)));
        assert_eq!(s.ints[&RET], 41);
        assert_eq!(s.pc, 48);
        Ok(())
    }
    #[test]
    fn pj_external_register_clear_null_and_halt() -> Result<()> {
        let (p, mut s) = program(&[
            0x01001a04, 1, RET, 0, 0x01001b01, 0x01001a04, 1, 1, 0, 0x01001a04, 0, 1, 0,
            0x01001a04, 1, 0, 0, 0x01000001,
        ])?;
        p.step(&mut s)?;
        assert_eq!(
            s.pj.external.on_exit,
            Some(Starter {
                file: "help.txt".into(),
                flag: true
            })
        );
        assert!(serde_json::to_value(&s.pj)?.get("external").is_none());
        p.step(&mut s)?;
        s.pj.check_external_exit()?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        s.pj.check_external_exit()?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert!(s.halted);
        assert!(
            s.pj.check_external_exit()
                .unwrap_err()
                .to_string()
                .contains("starter.exe")
        );
        assert_eq!(s.ints[&RET], 41);
        Ok(())
    }
    #[test]
    fn pj_external_immediate_forces_zero_and_drops_registration_even_when_denied() -> Result<()> {
        let (p, mut s) = program(&[0x01001a04, 1, 1, 0, 0x01001a04, 1, 1, RET])?;
        p.step(&mut s)?;
        let err = p
            .step(&mut s)
            .err()
            .context("unexpected external success")?;
        assert!(err.to_string().contains("flag 0"));
        s.pj.check_external_exit()?;
        let (p, mut s) = program(&[0x01001a04, RET, 1, 0])?;
        assert!(p.step(&mut s).is_err());
        Ok(())
    }
    #[test]
    fn pj_external_lyrs_leaves_fullscreen_before_rejecting_shell() -> Result<()> {
        for (ops, expected) in [
            (vec![0x01002303, 1, 12], "explorer.exe"),
            (vec![0x01002401], "sndvol32.exe"),
        ] {
            let (p, mut s) = program(&ops)?;
            assert!(
                p.step(&mut s)
                    .err()
                    .context("unexpected external success")?
                    .to_string()
                    .contains(expected)
            );
            let mut wide = ops;
            wide.extend([0x00101902, 0]);
            let (p, mut s) = program(&wide)?;
            assert!(matches!(p.step(&mut s)?, Output::Fullscreen(Some(false))));
            if expected == "explorer.exe" {
                assert!(
                    matches!(&s.pj.external.after_windowed,Some(Desktop::Explorer(path)) if path=="docs/help.txt")
                );
            }
            let pc = s.pc;
            assert!(
                p.step(&mut s)
                    .err()
                    .context("missing external denial")?
                    .to_string()
                    .contains(expected)
            );
            assert_eq!(s.pc, pc);
            assert_eq!(s.ints[&RET], 41);
        }
        Ok(())
    }
}
