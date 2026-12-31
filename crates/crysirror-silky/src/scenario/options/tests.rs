use super::*;
fn input(p: u64, x: i32, y: i32) -> InputFrame {
    InputFrame {
        buttons_down: p,
        buttons_pressed: p,
        pointer_x: x,
        pointer_y: y,
    }
}
fn area(id: u32, rect: [u32; 4]) -> profile::Area {
    profile::Area { id, rect }
}

fn controls() -> Controls {
    Controls {
        pages: [
            vec![
                area(0, [426, 125, 42, 35]),
                area(0x100, [426, 165, 42, 35]),
                area(0x400, [907, 125, 42, 35]),
                area(0xb01, [907, 717, 42, 35]),
                area(0xd02, [988, 77, 67, 564]),
                area(0xf00, [1084, 519, 72, 74]),
            ],
            vec![
                area(0x100, [908, 124, 54, 44]),
                area(0x101, [495, 114, 406, 65]),
            ],
        ],
        dialog: vec![
            area(0, [487, 318, 90, 48]),
            area(1, [687, 318, 90, 48]),
            area(256, [692, 380, 171, 28]),
        ],
        hints: Default::default(),
        toolbar: vec![],
    }
}

#[test]
fn footer_and_scrolled_hits_use_the_same_clip() {
    let c = controls();
    let mut p = Panel::default();
    let mut d = Data::default();
    let click = buttons::MOUSE_LEFT;
    p.edit(&c, &mut d, input(click, 1022, 135), false);
    assert!(p.scroll > 0);
    p.edit(&c, &mut d, input(click, 927, 681), false);
    assert!(d.settings.confirm[1]);
    p.edit(&c, &mut d, input(buttons::END, 0, 0), false);
    assert_eq!(p.scroll, 612);
    p.edit(&c, &mut d, input(click, 927, 118), false);
    assert!(!d.settings.confirm[1]);
    assert!(!d.settings.read_only_skip);
    assert_eq!(
        paint::viewport([12, 592, 65, 42], [80, 2], 600, true),
        Some(([12, 10, 65, 24], [80, 20]))
    );
    assert_eq!(
        paint::viewport([12, 655, 65, 42], [80, 2], 0, true),
        Some(([12, 655, 65, 5], [80, 2]))
    );
    assert_eq!(paint::viewport([12, 660, 65, 42], [80, 2], 0, true), None);
}

#[test]
fn dialog_default_no_and_checkbox_is_tentative() {
    let c = controls();
    let mut q = Dialog::default();
    let click = buttons::MOUSE_LEFT;
    assert_eq!(q.input(&c, input(click, 800, 391), false), None);
    assert_eq!(q.input(&c, input(0, 800, 391), false), None);
    assert!(q.checked);
    assert_eq!(
        q.input(&c, input(buttons::ENTER, 800, 391), false),
        Some(false)
    );
    let mut q = Dialog::default();
    assert_eq!(q.input(&c, input(click, 500, 390), false), None);
    assert_eq!(q.input(&c, input(0, 530, 340), false), None);
    assert_eq!(q.input(&c, input(click, 530, 340), false), None);
    assert_eq!(q.input(&c, input(0, 730, 340), false), None);
    assert_eq!(q.input(&c, input(click, 530, 340), false), None);
    assert_eq!(q.input(&c, input(0, 530, 340), false), Some(true));
    assert_eq!(
        q.input(&c, input(buttons::ESCAPE, 530, 340), true),
        Some(false)
    );
}

#[test]
fn japanese_help_must_terminate_within_its_language_slice() {
    let mut bytes = Vec::new();
    for n in [1u32, 16, 20, 21] {
        bytes.extend(n.to_le_bytes());
    }
    bytes.extend_from_slice("音\0\0\0".as_bytes());
    assert_eq!(parse_hints(&bytes, 1).unwrap(), ["音"]);
    bytes[19] = 1;
    assert!(parse_hints(&bytes, 1).is_err());
    bytes[4] = 0;
    assert!(parse_hints(&bytes, 1).is_err());
}
#[test]
fn clicking_a_caption_does_not_zero_a_bus_and_drag_is_captured() {
    let mut d = Data::default();
    let mut panel = Panel {
        sound: true,
        ..Default::default()
    };
    let click = buttons::MOUSE_LEFT;
    panel.edit(&controls(), &mut d, input(click, 540, 95), false);
    assert_eq!(d.settings.volume[1], 70);
    panel.edit(&controls(), &mut d, input(click, 698, 143), false);
    assert_eq!(d.settings.volume[1], 50);
    panel.edit(
        &controls(),
        &mut d,
        InputFrame {
            buttons_pressed: 0,
            ..input(click, 999, 315)
        },
        false,
    );
    assert_eq!(d.settings.volume[1], 100);
    assert!(d.settings.audible[1]);
    panel.edit(&controls(), &mut d, input(0, 710, 134), false);
    panel.edit(&controls(), &mut d, input(buttons::LEFT, 710, 134), false);
    assert_eq!(d.settings.volume[1], 95);
    panel.edit(&controls(), &mut d, input(click, 934, 136), false);
    assert_eq!(d.gain(0, 0), 0.);
}
#[test]
fn confirm_cancel_and_defaults_do_not_reset_read_or_route_state() {
    let mut d = Data::default();
    let mut p = Panel::default();
    let mut f = Flow::new(1, true);
    f.pages = 33;
    d.mark_read(&f);
    let click = buttons::MOUSE_LEFT;
    p.edit(&controls(), &mut d, input(click, 445, 139), false);
    assert!(!d.settings.progressive);
    p.edit(&controls(), &mut d, input(click, 1110, 551), false);
    p.edit(&controls(), &mut d, input(buttons::ENTER, 1110, 551), false);
    assert!(!d.settings.progressive && !p.reset);
    p.edit(&controls(), &mut d, input(click, 1110, 551), false);
    p.edit(&controls(), &mut d, input(buttons::LEFT, 1110, 551), false);
    p.edit(&controls(), &mut d, input(buttons::ENTER, 1110, 551), false);
    assert!(d.has_read(&f) && d.settings.progressive && !p.reset);
    assert!(p.edit(&controls(), &mut d, input(0, 0, 0), true));
}
#[test]
fn voice_strips_use_recording_identity_and_both_master_switches() {
    let mut d = Data::default();
    assert_eq!(d.actor("silky/voice/VI0123.OGG"), 7);
    assert_eq!(d.actor("silky/voice/VH0123.OGG"), 8);
    assert_eq!(d.actor("silky/voice/VX0123.OGG"), 9);
    let expected = d.gain(1, 0);
    assert_eq!(expected, 1.);
    assert!(d.gain(1, 1) < expected);
    change(&mut d, true, 0x401, None);
    assert_eq!(d.gain(1, 1), 0.);
    assert_eq!(d.gain(1, 0), expected);
    change(&mut d, true, 0x300, None);
    assert_eq!(d.gain(1, 0), 0.);
    assert!(d.gain(2, 0) > 0.);
    change(&mut d, true, 0, None);
    assert_eq!(d.gain(2, 0), 0.);
}
#[test]
fn instant_and_punctuation_are_independent_of_auto_and_movie_flags() {
    let mut d = Data::default();
    let mut p = Panel::default();
    for (x, y) in [(445, 139), (445, 184), (923, 145)] {
        p.edit(&controls(), &mut d, input(buttons::MOUSE_LEFT, x, y), false);
    }
    p.edit(&controls(), &mut d, input(buttons::F2, 0, 0), false);
    p.edit(
        &controls(),
        &mut d,
        input(buttons::MOUSE_LEFT, 648, 365),
        false,
    );
    assert!(!d.settings.progressive && !d.settings.punctuation);
    assert!(d.settings.movies && d.settings.read_only_skip && d.settings.auto_voice_wait);
    assert_eq!(
        MessageClock::default().reveal(&d.settings, "甲、乙", 0, 0),
        3
    );
}

#[test]
fn right_click_effects_and_confirmation_flags_are_independent() {
    let mut d = Data::default();
    for id in 0..=5 {
        change(&mut d, false, 0xc00 + id, None);
        assert_eq!(d.settings.right_click as u32, id);
        assert!(selected(&d, false, 0xc00 + id));
    }
    for id in 0..=8 {
        change(&mut d, false, 0xb00 + id, None);
        assert!(!d.settings.confirm[id as usize]);
    }
    change(&mut d, false, 0xa01, None);
    assert_eq!(d.settings.effect_time(40), 80);
    change(&mut d, false, 0x600, None);
    assert!(d.settings.auto);
    change(&mut d, false, 0x400, None);
    assert!(d.settings.read_only_skip && !d.settings.auto);
    assert_eq!(d.settings.right_click, 5);
    assert!(d.settings.valid());
}

#[test]
fn source_and_hit_viewports_stop_before_the_next_system_page() {
    assert_eq!(
        paint::viewport([0, 30, 980, 1224], [0, 0], 0, false),
        Some(([0, 30, 980, 612], [0, 0]))
    );
    assert_eq!(
        paint::viewport([0, 30, 980, 1224], [0, 0], 612, false),
        Some(([0, 30, 980, 612], [0, 612]))
    );
    assert_eq!(
        paint::viewport([0, 10, 980, 1015], [0, 0], 365, true),
        Some(([0, 10, 980, 650], [0, 365]))
    );
    assert_eq!(paint::viewport([6, 642, 400, 32], [1, 4], 0, false), None);
}

#[test]
fn per_tab_reset_keeps_the_other_page_and_individual_voices() {
    let mut d = Data::default();
    change(&mut d, true, 0x509, Some(17));
    change(&mut d, true, 0x101, Some(39));
    change(&mut d, false, 0x803, Some(72));
    let mut p = Panel::default();
    p.reset_page(&mut d);
    assert_eq!(d.settings.window_color, defaults().window_color);
    assert_eq!(d.speakers.volume[9], 17);
    assert_eq!(d.settings.volume[1], 39);
    p.sound = true;
    change(&mut d, false, 0x200, None);
    p.reset_page(&mut d);
    assert!(!d.settings.choice_save);
    assert!(d.speakers.is_default());
    assert_eq!(d.settings.volume[1], 70);
}
