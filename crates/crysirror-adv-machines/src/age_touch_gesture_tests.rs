// SPDX-License-Identifier: MPL-2.0
use super::*;

fn script(code: &[u32]) -> Result<Script> {
    let n = code.len() as u32;
    let mut bytes = b"SYS4450 ".to_vec();
    for v in [3u32, 0, 0, 0, 0, 0, 28, 0, n, 0, n, 0, n]
        .iter()
        .chain(code)
    {
        bytes.extend(v.to_le_bytes());
    }
    Script::new(bytes)
}

fn sample(s: &mut State, gesture: Option<u32>, active: bool) -> InputFrame {
    let source = InputSourcesFrame {
        touch_gesture: gesture,
        ..Default::default()
    };
    s.age
        .admit(InputFrame::default(), Some(source), active, true, false)
}

fn bind(s: &mut State, action: u32, gesture: u32) -> Result<()> {
    s.pc = 0;
    let result = script(&[0x30a, 0, action, 0, gesture])?.step(s)?;
    assert!(matches!(result, Output::Continue));
    assert_eq!(s.pc, 5);
    Ok(())
}

#[test]
fn system4_gesture_reaches_polled_callback_and_runs_its_body() -> Result<()> {
    let mut s = State::default();
    // Native SYSTEM4 sets action 6 for gesture 5. Register a test callback,
    // capture the level, then release the gesture before dispatch.
    let sc = script(&[
        0x30a, 0, 6, 0, 5, 0xfb, 0, 6, 0, 13, 0xff, 0x100, 2, 0x55, 3, 7, 0, 42,
    ])?;
    sc.step(&mut s)?;
    sc.step(&mut s)?;
    assert_eq!(s.pc, 10);
    sample(&mut s, Some(5), true);
    sc.step(&mut s)?;
    sample(&mut s, None, true);
    sc.step(&mut s)?;
    assert_eq!((s.pc, s.returns.last().copied()), (13, Some(11)));
    sc.step(&mut s)?;
    assert_eq!(s.ints[&7], 42);
    Ok(())
}

#[test]
fn gesture_wait_uses_bound_action_without_mouse_and_merges_keyboard() -> Result<()> {
    let mut s = State::default();
    bind(&mut s, 6, 5)?;
    s.menu.register(0, [20, 30, 10, 10], [-1, -1, 77])?;
    s.menu.bind([20, 30, 10, 10], 6)?;
    s.menu.arm();
    s.menu.text_wait(38);
    let frame = sample(&mut s, Some(5), true);
    assert_eq!(frame.buttons_down | frame.buttons_pressed, 0);
    assert_eq!(s.age.actions(b::ENTER), (1 << 4) | (1 << 6));
    assert!(crate::hotspot::Menu::service(&mut s, &frame, 0)?);
    assert_eq!((s.pc, s.returns.pop()), (77, Some(38)));
    sample(&mut s, Some(5), false);
    assert_eq!(s.age.actions(0) | s.age.held_actions(0), 0);
    Ok(())
}

#[test]
fn gesture_limits_remap_and_sample_lifetime_are_independent() -> Result<()> {
    let mut s = State::default();
    sample(&mut s, Some(7), true);
    assert_eq!(s.age.actions(0), 0);
    bind(&mut s, 31, 7)?;
    assert_eq!(s.age.actions(0), 1 << 31);
    for pair in [(32, 7), (u32::MAX, 7), (1, 8), (1, u32::MAX)] {
        assert!(bind(&mut s, pair.0, pair.1).is_err());
        assert_eq!(s.age.actions(0), 1 << 31);
    }
    bind(&mut s, 0, 7)?;
    assert_eq!(s.age.actions(0), 1);
    s.age.touch = serde_json::from_slice(&serde_json::to_vec(&s.age.touch)?)?;
    assert_eq!(s.age.actions(0), 0);
    sample(&mut s, Some(7), true);
    assert_eq!(s.age.held_actions(0), 1);
    s.age.sample_input(InputFrame::default());
    assert_eq!(s.age.held_actions(0), 0);
    Ok(())
}
