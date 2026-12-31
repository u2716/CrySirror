// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::pj_scroll::Scrolls;

fn script(ops: &[u32]) -> (Script, State) {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(ops.iter().flat_map(|op| op.to_le_bytes()));
    let mut files = b"PJADV_FL0001\x03\0\0\0".to_vec();
    for name in ["rail", "thumb", "button"] {
        let i = files.len();
        files.resize(i + 32, 0);
        files[i..i + name.len()].copy_from_slice(name.as_bytes());
    }
    let mut p = Script::new(code, vec![], files).unwrap();
    p.layer_definition("rail", b"src=sheet\nxpos=20\nypos=40\nfilepos=2,5,120,100")
        .unwrap();
    p.layer_definition("button", b"src=plus\nxpos=2\nypos=4")
        .unwrap();
    let mut s = State {
        pc: 32,
        ..Default::default()
    };
    s.ints.insert(0x20000001, 1);
    s.ints.insert(0x20000002, 2);
    s.ints.insert(0x20000003, 3);
    (p, s)
}

fn pictures(p: &Script, s: &mut State) {
    for (expected, size) in [("sheet", [300, 300]), ("thumb", [20, 10]), ("plus", [8, 8])] {
        let Output::Picture(slot, name) = p.step(s).unwrap() else {
            panic!("picture {expected}")
        };
        assert_eq!(name, expected);
        s.scene.sprites.get_mut(&slot).unwrap().size = Some(size);
        s.scene.pictures.insert(slot, name);
    }
    p.step(s).unwrap();
}

fn click(s: &mut State, x: i32, y: i32) {
    let f = InputFrame {
        pointer_x: x,
        pointer_y: y,
        buttons_down: buttons::MOUSE_LEFT,
        buttons_pressed: buttons::MOUSE_LEFT,
    };
    assert_eq!(Scrolls::input(s, &f, buttons::MOUSE_LEFT).unwrap(), 0);
}

#[test]
fn pj_scroll_short_form_axes_and_button_use_intrinsic_rects() {
    for (axis, xy) in [[70, 40], [20, 85], [70, 130], [120, 85]]
        .into_iter()
        .enumerate()
    {
        let (p, mut s) = script(&[
            0x01040107,
            0,
            0x20000001,
            0x20000002,
            axis as u32,
            3,
            0x20000003,
            0x01040204,
            0,
            0x20000003,
            3,
            0x01040302,
            0,
            0x01040602,
            0,
            0x01040402,
            0,
            0x01040302,
            0,
            0x01040602,
            0,
        ]);
        s.scene.set_sprite(3, 6, 7);
        for _ in 0..3 {
            p.step(&mut s).unwrap();
        }
        pictures(&p, &mut s);
        assert_eq!(s.scene.sprites[&42001].pose[..2], xy);
        assert_eq!(s.scene.sprites[&42002].pose[..2], [2, 4]);
        click(&mut s, 5, 8);
        assert_eq!(s.scene.sprites[&3].pose, [6, 7, 1000, 1000, 32]);
        let adjusted = s.scene.sprites[&42001].pose;
        assert_ne!(adjusted[..2], xy);
        p.step(&mut s).unwrap();
        assert!(s.scene.pictures.is_empty());
        p.step(&mut s).unwrap();
        pictures(&p, &mut s);
        assert_eq!(s.scene.sprites[&42001].pose, adjusted);
    }
}

#[test]
fn pj_scroll_short_form_pans_from_layer_width_and_preserves_y() {
    let (p, mut s) = script(&[
        0x01040107, 0, 1, 2, 1, 2, 3, 0x01040204, 0, 3, 3, 0x01040302, 0, 0x01040602, 0,
    ]);
    s.scene.set_sprite(3, 33, 71);
    s.scene.sprites.get_mut(&3).unwrap().size = Some([1800, 1200]);
    for _ in 0..3 {
        p.step(&mut s).unwrap();
    }
    assert_eq!(s.scene.sprites[&3].pose[..2], [0, 71]);
    pictures(&p, &mut s);
    click(&mut s, 4, 6);
    assert_eq!(s.scene.sprites[&3].pose[..2], [-100, 71]);
    click(&mut s, 80, 88);
    assert_eq!(s.scene.sprites[&3].pose[..2], [-500, 71]);
}

#[test]
fn pj_scroll_extended_groups_and_mixer_targets() {
    for (mode, bus) in [(4, 0), (5, 2), (6, 1), (7, 4), (8, 3)] {
        let (p, mut s) = script(&[
            0x01040107, 15, 1, 2, 0, mode, 0, 0x01040204, 15, 3, 1, 0x01040302, 15, 0x01040602, 15,
            0x01040002, 10, 0x01040002, 16, 0x00101902, 10000,
        ]);
        for _ in 0..3 {
            p.step(&mut s).unwrap();
        }
        pictures(&p, &mut s);
        click(&mut s, 4, 5);
        assert_eq!(s.pj.level(bus), 100);
        assert_eq!(s.pj.scrolls.take_gain(), Some(bus));
        assert_eq!(s.pj.scrolls.take_gain(), None);
        p.step(&mut s).unwrap();
        assert_eq!(s.pj.scrolls.visible(15), Some(true));
        p.step(&mut s).unwrap();
        assert_eq!(s.pj.scrolls.visible(15), None);
        assert!(s.scene.pictures.is_empty());
    }
}

#[test]
fn pj_scroll_idle_graphic_counts_stationary_frames_rebinds_and_cancels() {
    let (p, mut s) = script(&[
        0x01050504, 99, 2, 1, 0x01050001, 0x01050504, 3, 0x20000002, 1, 0x01050504, 1, 2, 0,
        0x01050001,
    ]);
    for _ in 0..3 {
        p.step(&mut s).unwrap();
    }
    let mut f = InputFrame {
        pointer_x: 11,
        pointer_y: 14,
        ..Default::default()
    };
    assert!(p.controller_tick(&mut s, &f).unwrap().is_none());
    f.buttons_down = buttons::MOUSE_RIGHT;
    assert!(p.controller_tick(&mut s, &f).unwrap().is_none());
    f.buttons_down = 0;
    for _ in 0..2 {
        assert!(p.controller_tick(&mut s, &f).unwrap().is_none());
    }
    let Some(Output::Picture(IDLE_SLOT, name)) = p.controller_tick(&mut s, &f).unwrap() else {
        panic!()
    };
    assert_eq!(name, "plus");
    s.scene.pictures.insert(IDLE_SLOT, name);
    assert_eq!(s.scene.sprites[&IDLE_SLOT].pose[..2], [13, 18]);
    assert!(p.controller_tick(&mut s, &f).unwrap().is_none());
    let Output::Picture(IDLE_SLOT, name) = p.step(&mut s).unwrap() else {
        panic!()
    };
    assert_eq!(name, "sheet");
    s.scene.pictures.insert(IDLE_SLOT, name);
    assert_eq!(s.scene.sprites[&IDLE_SLOT].pose[..2], [20, 40]);
    f.pointer_x += 1;
    assert!(p.controller_tick(&mut s, &f).unwrap().is_none());
    assert!(!s.scene.pictures.contains_key(&IDLE_SLOT));
    assert!(p.controller_tick(&mut s, &f).unwrap().is_none());
    assert!(matches!(
        p.controller_tick(&mut s, &f).unwrap(),
        Some(Output::Picture(IDLE_SLOT, _))
    ));
    p.step(&mut s).unwrap();
    assert!(!s.scene.sprites.contains_key(&IDLE_SLOT));
}

#[test]
fn pj_scroll_button_limit_does_not_overlap_adjacent_group() {
    for (extended, limit) in [(false, 255), (true, 253)] {
        let mut ops = vec![0x01040204, 0, 99, 1, 0x01040107, 0, 1, 2, 0, 0, 0];
        for _ in 0..=limit {
            ops.extend([0x01040204, 0, 3, 1]);
        }
        if extended {
            ops.extend([0x00101902, 10000]);
        }
        let (p, mut s) = script(&ops);
        p.step(&mut s).unwrap();
        assert_eq!(s.pj.scrolls.visible(0), None);
        p.step(&mut s).unwrap();
        for _ in 0..limit {
            assert!(s.pj.scrolls.accepts_button(0, extended));
            p.step(&mut s).unwrap();
        }
        assert!(!s.pj.scrolls.accepts_button(0, extended));
        p.step(&mut s).unwrap();
        s.pj.scrolls.show(0, true, &mut s.scene);
        for _ in 0..limit + 2 {
            let (key, _, _) = s.pj.scrolls.pending(&s.scene).unwrap();
            assert_ne!(key, 42000 + 256);
            s.scene.pictures.insert(key, "test".into());
        }
        assert!(s.pj.scrolls.pending(&s.scene).is_none());
        s.pj.scrolls.clear(0, extended, &mut s.scene);
        assert!(s.scene.pictures.is_empty());
    }
}

#[test]
fn pj_scroll_release_hover_mask_and_atlas_preserve_value() {
    for (prefix, id) in [
        (vec![0x00200d01, 0x01002701, 1, 0x01002701, 4], 0),
        (vec![0x01002701], 15),
    ] {
        let (p, mut s) = script(&prefix);
        let mut rail = [0; 23];
        rail[15] = 100;
        rail[17] = 100;
        rail[18] = 10;
        rail[21] = 1;
        rail[22] = 0x10000003;
        s.pj.scrolls.rail(id, rail, &mut s.scene).unwrap();
        s.pj.scrolls
            .button(id, [3, 10, 10, 10, 10, 25, 25, 1])
            .unwrap();
        s.pj.scrolls.show(id, true, &mut s.scene);
        let key = s.pj.scrolls.pending(&s.scene).unwrap().0;
        s.scene.set_sprite(key, 10, 10);
        let rect = Some([0, 0, 16, 16]);
        s.scene.sprites.get_mut(&key).unwrap().crop = rect;
        s.scene.pictures.insert(key, "sheet".into());
        s.pj.scrolls
            .bind_animation(key, Some("type=button\nsrc=sheet\nanime=plus.bnm"));
        assert_eq!(s.pj.scrolls.animation(key), Some("plus.bnm"));
        let frames = [[0, 0], [16, 0]];
        assert!(
            s.pj.scrolls
                .publish(key, [31, 16], rect, frames, Default::default())
                .is_err()
        );
        let mut sounds = crate::pj_buttons::Images::default();
        sounds.states[1].cue = Some("move".into());
        s.pj.scrolls
            .publish(key, [32, 16], rect, frames, sounds)
            .unwrap();
        let f = InputFrame {
            pointer_x: 13,
            pointer_y: 14,
            ..Default::default()
        };
        Scrolls::input(&mut s, &f, 0).unwrap();
        assert_eq!(s.pj.groups.cue.take().as_deref(), Some("move"));
        assert_eq!(s.scene.sprites[&key].crop, Some([16, 0, 16, 16]));
        if id == 0 {
            p.step(&mut s).unwrap();
            p.step(&mut s).unwrap();
            assert_eq!(s.scene.sprites[&key].crop, Some([16, 0, 16, 16]));
        }
        p.step(&mut s).unwrap();
        assert_eq!(s.scene.sprites[&key].crop, rect);
        assert_eq!(s.pj.scrolls.visible(id), Some(true));
        Scrolls::input(&mut s, &f, 0).unwrap();
        assert_eq!(s.scene.sprites[&key].crop, rect);
        assert!(!s.ints.contains_key(&0x10000003));
        click(&mut s, 14, 14);
        assert_eq!(s.ints[&0x10000003], 10);
        assert_eq!(s.scene.sprites[&key].crop, Some([16, 0, 16, 16]));
    }
}
