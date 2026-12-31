// SPDX-License-Identifier: MPL-2.0
use super::*;

fn script(code: &[u32]) -> Script {
    let n = code.len() as u32;
    let header = [4u32, 6, 0, 0, 0, 0, 28, 0, n, 0, n, 0, n];
    let mut bytes = b"SYS4482 ".to_vec();
    for word in header.iter().chain(code) {
        bytes.extend(word.to_le_bytes());
    }
    Script::new(bytes).unwrap()
}

fn op(s: &mut State, code: &[u32]) -> Result<Output> {
    s.pc = 0;
    let out = script(code).step(s)?;
    assert_eq!(s.pc, code.len() as u32);
    Ok(out)
}

fn pulse(buttons_pressed: u64) -> InputFrame {
    InputFrame {
        buttons_pressed,
        ..Default::default()
    }
}

#[test]
fn warp_survives_a_stationary_host_and_retests_the_hotspot() -> Result<()> {
    let mut s = State::default();
    s.age.sample_input(InputFrame::default());
    s.menu.register(0, [30, 50, 10, 8], [42, -1, 91])?;
    s.menu.arm();
    s.menu.text_wait(77);
    assert!(matches!(
        op(&mut s, &[0x10a, 0, 34, 0, 52])?,
        Output::WarpPointer([34, 52])
    ));
    op(&mut s, &[0x109, 3, 0, 3, 1])?;
    assert_eq!((s.ints[&0], s.ints[&1]), (34, 52));
    let f = s.age.admit(InputFrame::default(), None, true, true, false);
    assert!(crate::hotspot::Menu::service(&mut s, &f, 0)?);
    assert_eq!((s.pc, s.returns.pop()), (42, Some(77)));
    s.age.sample_input(InputFrame {
        pointer_x: 1,
        ..Default::default()
    });
    assert_eq!(s.age.pointer_position(), [1, 0]);
    Ok(())
}

#[test]
fn wheel_is_consumed_once_and_uses_the_wait_action_instead_of_scrolling() -> Result<()> {
    let mut s = State::default();
    for key in [b::WHEEL_DOWN, b::WHEEL_UP, b::WHEEL_DOWN] {
        s.age.sample_input(pulse(key));
    }
    assert!(op(&mut s, &[0x10d, 0, 0]).is_err());
    op(&mut s, &[0x10d, 3, 1])?;
    op(&mut s, &[0x10d, 3, 2])?;
    assert_eq!((s.ints[&1], s.ints[&2]), (-120, 0));
    let mut setup = script(&[0xfe, 0, 10]);
    setup.wheel_actions = [8, 9];
    s.pc = 0;
    setup.step(&mut s)?;
    s.menu.register(0, [4, 5, 6, 7], [-1, -1, 91])?;
    s.menu.bind([4, 5, 6, 7], 8)?;
    s.menu.arm();
    s.menu.text_wait(45);
    let f = s.age.admit(pulse(b::WHEEL_UP), None, true, true, false);
    assert!(crate::hotspot::Menu::service(&mut s, &f, b::WHEEL_UP)?);
    assert_eq!((s.pc, s.returns.pop()), (91, Some(45)));
    op(&mut s, &[0x10d, 3, 0])?;
    assert_eq!(s.ints[&0], 0);
    s.age.sample_input(pulse(b::WHEEL_UP));
    s.age.sample_input(pulse(b::WHEEL_UP));
    op(&mut s, &[0x10d, 3, 0])?;
    assert_eq!(s.ints[&0], 240);
    Ok(())
}

#[test]
fn scan_state_has_a_signed_level_and_per_key_consuming_edges() -> Result<()> {
    let mut s = State::default();
    s.age.sample_input(InputFrame {
        buttons_down: b::CTRL | b::KEY_Z,
        ..Default::default()
    });
    let read = |s: &mut State, scan| -> Result<i32> {
        op(s, &[0x10e, 3, 0, 0, scan])?;
        Ok(s.ints[&0])
    };
    assert_eq!(read(&mut s, 29)?, -32767);
    assert_eq!(read(&mut s, 157)?, -32768);
    s.age.sample_input(InputFrame::default());
    assert_eq!(read(&mut s, 29)?, 0);
    assert_eq!(read(&mut s, 44)?, 1);
    assert_eq!(read(&mut s, 44)?, 0);
    op(&mut s, &[0x10c, 0, 5, 0, 45])?;
    let src = InputSourcesFrame {
        extended_keys: ext::KEY_X,
        ..Default::default()
    };
    s.age
        .admit(InputFrame::default(), Some(src.clone()), true, false, false);
    assert_eq!(s.age.actions(0), 1 << 5);
    assert_eq!(read(&mut s, 45)?, -32767);
    s.age
        .admit(InputFrame::default(), Some(src), true, false, false);
    assert_eq!(s.age.actions(0), 0);
    assert_eq!(s.age.held_actions(0), 1 << 5);
    s.age.admit(pulse(b::KEY_Z), None, false, false, false);
    assert_eq!(read(&mut s, 44)?, 0);
    assert!(read(&mut s, 256).is_err());
    assert!(op(&mut s, &[0x10c, 0, 32, 0, 0]).is_err());
    assert!(op(&mut s, &[0x10b, 0, 0, 0, 32]).is_err());
    Ok(())
}

fn admit_pads(s: &mut State, now: u64, controllers: Vec<Pad>) {
    let src = InputSourcesFrame {
        controller_backend: true,
        controllers,
        ..Default::default()
    };
    s.age.controller.live.now = now;
    let f = s.age.admit(pulse(b::ENTER), Some(src), true, false, false);
    assert_eq!(f.buttons_pressed, 0);
}

const AXES: &[u32] = &[0x2f9, 3, 0, 4, 0, 4, 1, 4, 2, 4, 3, 4, 4, 4, 5];

#[test]
fn xinput_poll_and_raw_axes_honor_slot_direction_and_trigger_rules() -> Result<()> {
    let mut s = State::default();
    op(&mut s, &[0x30c, 0, 3])?;
    op(&mut s, &[0x106, 3, 0])?;
    assert_eq!(s.ints[&0], 12);
    op(&mut s, AXES)?;
    assert_eq!(s.ints[&0], 0);
    op(&mut s, &[0x107, 0, 0, 0, 1])?;
    op(&mut s, &[0x107, 0, 1, 0, 1])?;
    op(&mut s, &[0x107, 0, 2, 0, 11])?;
    let mut p = Pad::default();
    p.buttons[Button::East as usize] = 1.;
    p.axes[Axis::LeftX as usize] = 1.;
    p.axes[Axis::LeftY as usize] = 0.2;
    p.axes[Axis::RightY as usize] = -1.;
    p.axes[Axis::RightTrigger as usize] = 1.;
    p.axes[Axis::LeftTrigger as usize] = 30. / 255.;
    admit_pads(&mut s, 1, vec![p.clone()]);
    assert_eq!(s.age.actions(0), 0x72);
    admit_pads(&mut s, 2, vec![p.clone()]);
    assert_eq!(s.age.actions(0), 0);
    assert_eq!(s.age.held_actions(0), 0x72);
    op(&mut s, AXES)?;
    assert_eq!(s.ints[&0], 1);
    assert_eq!(
        std::array::from_fn(|k| f32::from_bits(s.floats[&(k as u32)])),
        [1., 0.5, 0., 0.5, 0., 1.]
    );
    op(&mut s, &[0x2fb, 3, 0])?;
    assert_eq!(s.ints[&0], 0x802);
    op(&mut s, &[0x2fa, 0, 3])?;
    assert_eq!(s.age.held_actions(0), 0x30);
    op(&mut s, &[0x2fb, 3, 0])?;
    assert_eq!(s.ints[&0], 2);
    op(&mut s, &[0x107, 0, 0, 0, 2])?;
    assert_eq!(s.age.held_actions(0), 0x20);
    let mut second = Pad {
        id: 1,
        ..Default::default()
    };
    second.buttons[Button::DpadUp as usize] = 1.;
    admit_pads(&mut s, 3, vec![p, second]);
    assert_eq!(s.age.held_actions(0), 0x20);
    op(&mut s, &[0x30c, 0, 19])?;
    assert_eq!(s.age.held_actions(0), 0x21);
    op(&mut s, &[0x30c, 0, 2])?;
    assert_eq!(s.age.held_actions(0), 0);
    op(&mut s, &[0x106, 3, 0])?;
    assert_eq!(s.ints[&0], 0);
    Ok(())
}

#[test]
fn winmm_axes_cache_values_but_buttons_report_zero_until_fresh() -> Result<()> {
    let mut s = State::default();
    let mut p = Pad::default();
    p.buttons[Button::South as usize] = 1.;
    p.axes[Axis::LeftX as usize] = -1.;
    admit_pads(&mut s, 4, vec![p.clone()]);
    op(&mut s, AXES)?;
    op(&mut s, &[0x2fb, 3, 1])?;
    assert_eq!(s.ints[&1], 1);
    p.axes[Axis::LeftX as usize] = 1.;
    for (time, button, axis) in [(24, 0, 0.), (25, 1, 1.)] {
        admit_pads(&mut s, time, vec![p.clone()]);
        op(&mut s, AXES)?;
        op(&mut s, &[0x2fb, 3, 1])?;
        assert_eq!(s.ints[&1], button);
        assert_eq!(f32::from_bits(s.floats[&0]), axis);
    }
    let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    op(&mut restored, &[0x106, 3, 0])?;
    assert_eq!(restored.ints[&0], 0);
    Ok(())
}

#[test]
fn explicit_clock_advances_sheet_without_counting_a_subframe_twice() -> Result<()> {
    let mut s = State::default();
    let cmd = |s: &mut State, id, values: &[u32]| {
        let mut code = vec![id];
        for &v in values {
            code.extend_from_slice(&[0, v]);
        }
        op(s, &code)
    };
    cmd(&mut s, 0x1fb, &[3, 0, 0, 0, 20, 20, 0, 0])?;
    cmd(&mut s, 0x231, &[3, 100, 8, 4])?;
    let left = |s: &State| {
        let mut layers = crate::scene::Layers::new();
        s.age.decorate(
            &s.scene,
            &mut layers,
            &[(0, ("sheet".into(), [80, 40]))].into(),
        );
        layers[&3]["uv"][0].as_f64().unwrap()
    };
    s.age.sample_presentation(1000, 0);
    assert_eq!(left(&s), 0.);
    assert!(matches!(op(&mut s, &[0x23c])?, Output::AgeSampleTime));
    assert!(s.age.resample_presentation(1100));
    assert_eq!(left(&s), 0.25);
    assert!(!s.age.resample_presentation(1100));
    s.age.sample_presentation(1150, 150);
    assert_eq!(left(&s), 0.25);
    s.age.sample_presentation(1200, 50);
    assert_eq!(left(&s), 0.5);
    Ok(())
}

#[test]
fn timer_interrupt_suspends_a_text_wait_and_disarms_inside_the_callback() -> Result<()> {
    let mut s = State::default();
    s.module = 27;
    s.age.register_script(28, 111);
    op(&mut s, &[0xd8, 0, 50, 0, 28])?;
    s.scene.waiting = true;
    s.menu.arm();
    s.menu.text_wait(8);
    s.age.advance_clock(50, 0);
    assert!(!Display::poll_interrupt(&mut s, &mut 0)?);
    s.age.advance_clock(1, b::ENTER);
    let mut keys = b::ENTER;
    assert!(Display::poll_interrupt(&mut s, &mut keys)?);
    assert_eq!((s.module, s.pc, s.age.active_slot()), (111, 0, Some(28)));
    assert!(!s.scene.waiting && !s.menu.blocking());
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    let callback = script(&[0x55, 3, 7, 0, 123, 0xd9, 2]);
    callback.step(&mut s)?;
    callback.step(&mut s)?;
    assert!(matches!(callback.step(&mut s)?, Output::Switch));
    assert_eq!((s.module, s.pc, s.ints[&7]), (27, 5, 123));
    assert!(s.scene.waiting && s.menu.blocking());
    s.age.advance_clock(200, 0);
    let mut keys = 0;
    assert!(!Display::poll_interrupt(&mut s, &mut keys)?);
    assert_eq!(keys, 0); // never replay physical input after restore
    assert!(!Display::poll_interrupt(&mut s, &mut keys)?);
    Ok(())
}

#[test]
fn interval_drops_late_ticks_keeps_phase_and_defers_slot_errors() -> Result<()> {
    let mut s = State::default();
    s.age.register_script(31, 321);
    let p = script(&[0xd8, 0, 100, 0, 31, 0x1f4, 0x1f5, 0xd9, 1]);
    p.step(&mut s)?;
    p.step(&mut s)?;
    s.age.advance_clock(249, 0);
    assert!(!Display::poll_interrupt(&mut s, &mut 0)?);
    p.step(&mut s)?;
    assert!(matches!(p.step(&mut s)?, Output::Switch));
    assert_eq!(s.module, 321);
    script(&[2]).step(&mut s)?;
    s.scene.delay = 500;
    assert!(!Display::poll_interrupt(&mut s, &mut 0)?);
    s.age.advance_clock(51, 0);
    assert!(!Display::poll_interrupt(&mut s, &mut 0)?);
    s.age.advance_clock(1, 0);
    assert!(Display::poll_interrupt(&mut s, &mut 0)?);
    s.age.advance_clock(15, 0);
    script(&[2]).step(&mut s)?;
    assert_eq!(s.scene.delay, 485);
    op(&mut s, &[0xd8, 0, 0, 0, 20])?;
    s.age.advance_clock(1, 0);
    assert!(!Display::poll_interrupt(&mut s, &mut 0)?);
    s.age.advance_clock(1, 0);
    assert!(Display::poll_interrupt(&mut s, &mut 0).is_err());
    assert!(s.frames.is_empty());
    Ok(())
}

#[test]
fn sys3288_digit_pictures_blit_right_to_left_and_respect_the_atlas_key() -> Result<()> {
    use crate::agf::Bitmap;
    let mut s = State::default();
    let run = |s: &mut State, id, values: &[u32]| {
        let mut code = vec![id];
        for &v in values {
            code.extend([0, v]);
        }
        let mut p = script(&code);
        p.bytes[..7].copy_from_slice(b"SYS3288");
        s.pc = 0;
        p.step(s)
    };
    run(&mut s, 0x13a, &[0, 7, 0, 0, 1, 1])?;
    let source = Bitmap {
        size: [3, 1],
        rgba: vec![0, 255, 0, 255, 10, 0, 0, 255, 20, 0, 0, 255].into(),
    };
    let draw = |flags| -> Result<[u8; 4]> {
        let mut dst = Bitmap {
            size: [4, 1],
            rgba: [99, 0, 0, 255].repeat(4).into(),
        };
        let Output::AgeDigits(copies) = run(&mut s, 0x13b, &[0, 12, 1, 0, 0, 4, flags])? else {
            bail!("no digit copies")
        };
        assert_eq!(copies[0].src, [2, 0, 1, 1]);
        for copy in copies {
            assert_eq!((copy.source, copy.destination), (7, 1));
            dst.blit(&source, None, copy, &s.age);
        }
        Ok(std::array::from_fn(|i| dst.rgba[i * 4]))
    };
    let mut draw = draw;
    assert_eq!(draw(0)?, [99, 99, 10, 20]);
    assert_eq!(draw(2)?, [99, 10, 20, 99]);
    assert_eq!(draw(4)?, [10, 20, 99, 99]);
    assert_eq!(draw(1)?, [99, 99, 10, 20]);
    assert_eq!(draw(0x10001)?, [0, 0, 10, 20]);
    run(&mut s, 0x13a, &[0, 0, 0, 0, 1, 1])?;
    assert!(matches!(
        run(&mut s, 0x13b, &[0, 12, 1, 0, 0, 4, 0])?,
        Output::Continue
    ));
    Ok(())
}

#[test]
fn hwheel_uses_distinct_signed_delta_and_adv_mapping() -> Result<()> {
    let mut s = State::default();
    let scroll = |s: &mut State, extended_keys, waiting| {
        let src = InputSourcesFrame {
            extended_keys,
            ..Default::default()
        };
        s.age
            .admit(pulse(b::WHEEL_UP), Some(src), true, waiting, false);
    };
    for _ in 0..2 {
        scroll(&mut s, ext::WHEEL_RIGHT, false);
    }
    op(&mut s, &[0x2e5, 3, 0])?;
    op(&mut s, &[0x2e5, 3, 1])?;
    op(&mut s, &[0x10d, 3, 2])?;
    assert_eq!((s.ints[&0], s.ints[&1], s.ints[&2]), (240, 0, 240));
    scroll(&mut s, ext::WHEEL_LEFT, true);
    assert_eq!(s.age.actions(0), 0);
    s.age.controller.hwheel_actions = Some([11, 12]);
    scroll(&mut s, ext::WHEEL_LEFT, true);
    assert_eq!(s.age.actions(0), 1 << 12);
    scroll(&mut s, ext::WHEEL_RIGHT, true);
    assert_eq!(s.age.actions(0), 1 << 11);
    scroll(&mut s, ext::WHEEL_LEFT, false);
    assert_eq!(s.age.actions(0), 0);
    op(&mut s, &[0x2e5, 3, 0])?;
    assert_eq!(s.ints[&0], -120);
    Ok(())
}

#[test]
fn f1_mask_replaces_and_resets_without_suppressing_script_keys() -> Result<()> {
    let mut s = State::default();
    assert!(s.age.allow_screenshot(b::F1));
    op(&mut s, &[0x10c, 0, 4, 0, 59])?;
    op(&mut s, &[0x10f, 0, 0x201])?;
    assert!(!s.age.allow_screenshot(b::F1));
    assert_eq!(s.age.actions(b::F1), 16);
    op(&mut s, &[0x10f, 0, 0x200])?;
    assert!(s.age.allow_screenshot(b::F1));
    op(&mut s, &[0x10f, 0, 1])?;
    s.pc = 0;
    assert!(matches!(script(&[9]).step(&mut s)?, Output::Restart));
    assert!(s.age.allow_screenshot(b::F1));
    Ok(())
}

#[test]
fn f10_mask_only_gates_an_uninterrupted_system_tap() -> Result<()> {
    let mut s = State::default();
    let down = InputFrame {
        buttons_down: b::F10,
        ..pulse(b::F10)
    };
    let up = InputFrame::default();
    assert!(!s.age.menu_tap(down, true));
    assert!(s.age.menu_tap(up, true));
    assert!(!s.age.menu_tap(down, true));
    assert!(!s.age.menu_tap(pulse(b::F1), true));
    assert!(!s.age.menu_tap(up, true));
    op(&mut s, &[0x10f, 0, 0x200])?;
    assert!(!s.age.menu_tap(down, true));
    assert!(!s.age.menu_tap(up, true));
    assert!(s.age.allow_screenshot(b::F1));
    Ok(())
}
