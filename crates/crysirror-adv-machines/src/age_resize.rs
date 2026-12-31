// SPDX-License-Identifier: MPL-2.0
//! AGE 0x353. The script requests game pixels at 96 dpi. The display profile
//! stores the resulting physical client size, not the script operands.
use super::*;
use crysirror_core::service::{DisplayInfo, WindowGeometry};
use serde_json::json;

impl Script {
    pub(super) fn resize_op(&self, s: &State, a: [Arg; 11]) -> Result<Output> {
        // Added between 4.60B and 4.72. Later dispatches at 458e10
        // (4.82J) and 463720 (4.85Q) retain the two integer operands.
        ensure!(
            matches!(
                &self.bytes[..7],
                b"SYS4472" | b"SYS4482" | b"SYS4485" | b"SYS5502"
            ),
            "unsupported AGE revision for game area resize"
        );
        let request = [self.num(s, a[0])?, self.num(s, a[1])?];
        Ok(if request.iter().any(|&n| n <= 0) {
            Output::Continue
        } else {
            Output::AgeResize(request)
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) leave_fullscreen: bool,
    pub(crate) size: [u32; 2],
    position: Option<[i32; 2]>,
}

impl Plan {
    // Screen switching (including CALLBACK_WINDOW) belongs to the player.
    pub(crate) fn commands(&self) -> Result<Vec<u8>> {
        let mut ui = vec![json!({"op":"set_window_size","size":self.size})];
        if let Some(position) = self.position {
            ui.push(json!({"op":"set_window_position","position":position}));
        }
        Ok(serde_json::to_vec(&json!({"ui":ui}))?)
    }
}

pub(crate) fn plan(
    request: [i32; 2],
    dpi: [u32; 2],
    geometry: WindowGeometry,
    display: DisplayInfo,
    fullscreen: bool,
) -> Result<Option<Plan>> {
    if request.iter().any(|&n| n <= 0) {
        return Ok(None);
    }
    ensure!(!dpi.contains(&0), "invalid AGE host dpi");
    let mut size = [0; 2];
    for i in 0..2 {
        let pixels = u64::from(request[i] as u32) * u64::from(dpi[i]) / 96;
        ensure!(
            pixels <= i32::MAX as u64,
            "AGE scaled window dimension overflow"
        );
        size[i] = pixels as u32;
    }
    // 4.72 4676a0 tests *both* axes against ctx+75e24/+75e28 before
    // display_toggle_screen_mode_and_menu_bar and work area fitting.
    if size.contains(&0) || (0..2).any(|i| size[i] == geometry.inner_size[i]) {
        return Ok(None);
    }
    Ok(Some(fit(size, geometry, display, fullscreen)?))
}

pub(crate) fn restore(
    size: [u32; 2],
    geometry: WindowGeometry,
    display: DisplayInfo,
) -> Result<Option<Plan>> {
    ensure!(!size.contains(&0), "invalid AGE profile client size");
    let fitted = fit(size, geometry, display, false)?;
    Ok((fitted.size != geometry.inner_size).then_some(fitted))
}

fn fit(
    mut size: [u32; 2],
    geometry: WindowGeometry,
    display: DisplayInfo,
    fullscreen: bool,
) -> Result<Plan> {
    // Adapt 448160 to the host's physical work rectangle. Use the observed
    // non-client extents rather than assuming a Win32 frame thickness. Keep
    // the host's position wherever possible, including on negative monitors.
    let mut position = geometry.outer_position;
    for i in 0..2 {
        let extent = u32::try_from(display.work[i + 2])?;
        let frame = geometry.outer_size[i].saturating_sub(geometry.inner_size[i]);
        ensure!(extent > frame, "no usable AGE client area on monitor");
        size[i] = size[i].min(extent - frame);
        ensure!(size[i] <= 32768, "AGE client size exceeds host limit");
        if let Some(pos) = &mut position {
            let origin = display.work[i];
            let last = i64::from(origin) + i64::from(extent - frame - size[i]);
            pos[i] = i64::from(pos[i]).clamp(i64::from(origin), last) as i32;
        }
    }
    if position == geometry.outer_position {
        position = None;
    } else if let Some(pos) = position {
        // Reject out-of-range UI commands before a fullscreen callback can
        // run. UI window requests otherwise reject these after the switch.
        ensure!(
            pos.iter().all(|n| n.unsigned_abs() <= 1_000_000),
            "AGE window position exceeds host limit"
        );
    }
    Ok(Plan {
        leave_fullscreen: fullscreen,
        size,
        position,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(rev: &[u8; 8], code: &[u32]) -> Script {
        let n = code.len() as u32;
        let mut bytes = rev.to_vec();
        for v in [8, 0, 4, 2, 0, 0, 28, 0, n, 0, n, 0, n]
            .into_iter()
            .chain(code.iter().copied())
        {
            bytes.extend(v.to_le_bytes());
        }
        Script::new(bytes).unwrap()
    }

    fn client() -> WindowGeometry {
        WindowGeometry {
            inner_size: [1280, 720],
            outer_size: [1296, 760],
            outer_position: Some([30, 50]),
        }
    }

    const DISPLAY: DisplayInfo = DisplayInfo {
        screen: [1920, 1080],
        work: [0, 20, 1920, 1040],
    };

    #[test]
    fn initregwin_dispatch_reads_exactly_two_operands() -> Result<()> {
        for rev in [b"SYS4472 ", b"SYS4482 ", b"SYS4485 "] {
            let p = script(rev, &[0x353, 0, 0x640, 0, 0x384, 0x2ce, 3, 55]);
            let mut s = State::default();
            assert!(matches!(p.step(&mut s)?, Output::AgeResize([1600, 900])));
            assert_eq!(s.pc, 5);
            assert!(matches!(p.step(&mut s)?, Output::Windowed(55)));
        }
        let p = script(b"SYS4472 ", &[0x353, 3, 1, 0, 600]);
        let mut s = State::default();
        s.ints.insert(1, 800);
        assert!(matches!(p.step(&mut s)?, Output::AgeResize([800, 600])));
        Ok(())
    }

    #[test]
    fn rejects_bad_revision_truncation_and_invalid_type() -> Result<()> {
        for p in [
            script(b"SYS4460 ", &[0x353, 0, 800, 0, 600]),
            script(b"SYS4472 ", &[0x353, 0, 800, 0]),
            script(b"SYS4472 ", &[0x353, 0, 0, 5, 0]),
        ] {
            assert!(p.step(&mut State::default()).is_err());
        }
        for bad in [0, u32::MAX] {
            let p = script(b"SYS4472 ", &[0x353, 0, bad, 0, 600]);
            assert!(matches!(p.step(&mut State::default())?, Output::Continue));
        }
        Ok(())
    }

    #[test]
    fn either_matching_scaled_axis_prevents_leaving_fullscreen() -> Result<()> {
        for request in [[640, 400], [600, 360], [640, 360], [-1, 300], [100, 0]] {
            assert_eq!(plan(request, [192; 2], client(), DISPLAY, true)?, None);
        }
        let p = plan([800, 600], [144, 120], client(), DISPLAY, true)?.unwrap();
        assert!(p.leave_fullscreen);
        assert_eq!(p.size, [1200, 750]);
        let commands: serde_json::Value = serde_json::from_slice(&p.commands()?)?;
        assert_eq!(
            commands,
            json!({"ui":[{"op":"set_window_size","size":[1200,750]}]})
        );
        Ok(())
    }

    #[test]
    fn fits_outer_frame_and_repositions_on_negative_monitor() -> Result<()> {
        let mut g = client();
        g.outer_position = Some([-1300, 40]);
        let monitor = DisplayInfo {
            work: [-1920, 20, 1920, 1040],
            ..DISPLAY
        };
        let p = plan([1600, 900], [144; 2], g, monitor, false)?.unwrap();
        assert!(!p.leave_fullscreen);
        assert_eq!(p.size, [1904, 1000]);
        let commands: serde_json::Value = serde_json::from_slice(&p.commands()?)?;
        assert_eq!(
            commands,
            json!({"ui":[
                {"op":"set_window_size","size":[1904,1000]},
                {"op":"set_window_position","position":[-1920,20]}
            ]})
        );
        Ok(())
    }

    #[test]
    fn profile_is_physical_and_not_subject_to_the_opcode_guard() -> Result<()> {
        let mut g = client();
        g.outer_position = None;
        let p = restore([1280, 900], g, DISPLAY)?.unwrap();
        assert_eq!(p.size, [1280, 900]);
        assert!(!p.leave_fullscreen);
        assert_eq!(p.position, None);
        assert_eq!(restore([1280, 720], g, DISPLAY)?, None);
        assert!(restore([0, 720], g, DISPLAY).is_err());
        Ok(())
    }

    #[test]
    fn rejects_invalid_monitor_facts_and_size_overflow() {
        let invalid = DisplayInfo {
            work: [0, 0, 800, 40],
            ..DISPLAY
        };
        assert!(plan([800, 600], [96; 2], client(), invalid, true).is_err());
        let unreachable = DisplayInfo {
            work: [i32::MAX, 0, 1280, 1024],
            ..DISPLAY
        };
        assert!(plan([800, 600], [96; 2], client(), unreachable, true).is_err());
        assert!(plan([800, 600], [0, 96], client(), DISPLAY, true).is_err());
        assert!(plan([i32::MAX, 600], [192; 2], client(), DISPLAY, true).is_err());
    }
}
