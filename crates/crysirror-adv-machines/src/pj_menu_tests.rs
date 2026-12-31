// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::service::buttons as b;

const CANVAS: [u32; 2] = [1280, 720];
const NEGATIVE_ONE: u32 = 0x0fff_ffff;
const RETURN: u32 = 0x01000401;

fn fixture(words: &[u32]) -> Result<(Script, State)> {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    // Two callback destinations at 32 and 36 precede the entry point.
    code.extend(
        [RETURN, RETURN]
            .into_iter()
            .chain(words.iter().copied())
            .flat_map(u32::to_le_bytes),
    );
    let mut files = b"PJADV_FL0001".to_vec();
    files.extend(2_u32.to_le_bytes());
    for name in ["panel", "item"] {
        files.extend(name.as_bytes());
        files.resize(files.len() + 32 - name.len(), 0);
    }
    let script = Script::new(code,vec![],files)?.definitions(
        b"[panel]\nsrc=panel.epa\nxpos=100\nypos=50\n[item]\nsrc=item.epa\ntype=button\nxpos=3\nypos=4\n")?;
    let mut state = State {
        pc: 40,
        ..Default::default()
    };
    Menus::input(&mut state, &InputFrame::default(), 0, 0, CANVAS)?;
    Ok((script, state))
}

fn step(script: &Script, s: &mut State) -> Result<()> {
    match script.step(s)? {
        Output::Picture(slot, source) => {
            let size = match source.as_str() {
                "panel.epa" => [160, 40],
                "item.epa" => [20, 12],
                _ => panic!("unexpected menu image {source}"),
            };
            s.scene.pictures.insert(slot, source);
            s.scene.sprites.get_mut(&slot).unwrap().size = Some(size);
        }
        Output::Continue | Output::Frame => {}
        _ => panic!("unexpected menu result"),
    }
    Ok(())
}

fn layers(s: &State) -> Layers {
    let mut layers = s.scene.layers(CANVAS);
    s.pj.decorate(&s.scene, &mut layers);
    layers
}

fn input(s: &mut State, x: i32, y: i32, pressed: u64) -> Result<u64> {
    Menus::input(
        s,
        &InputFrame {
            pointer_x: x,
            pointer_y: y,
            buttons_pressed: pressed,
            ..Default::default()
        },
        pressed,
        0,
        CANVAS,
    )
}

#[test]
fn pj_menu_atlas_hover_leave_press_and_reset_are_independent() -> Result<()> {
    let (mut script, mut s) = fixture(&[
        0x01060107, 9, 1, 3, 0, 0, 0, 0x0106030c, 9, 0, 10, 5, 4, 4, 2, 2, 114, 32, 36, 0x01060502,
        9, 0x01060002, 9,
    ])?;
    script.defs.insert(
        "item".to_owned(),
        "type=button\nsrc=item.epa\nfilepos=0,0,4,4\nanime=Toggle.BNM ; menu".to_owned(),
    );
    let mut needed = BTreeSet::new();
    for (i, &start) in script.starts.iter().enumerate() {
        if start {
            script.need_menu_program(i * 4, &mut needed)?;
        }
    }
    assert_eq!(needed, BTreeSet::from(["toggle.bnm".to_owned()]));
    let mut data = b"ANM2".to_vec();
    data.resize(32, 0);
    for (i, x) in [0u32, 4, 8, 12, 16, 0].into_iter().enumerate() {
        let at = data.len() as u32;
        data[8 + 4 * i..12 + 4 * i].copy_from_slice(&at.to_le_bytes());
        data.extend([26, x, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes));
    }
    script.anim_sheets.0.insert("toggle.bnm".into(), data);
    for _ in 0..3 {
        step(&script, &mut s)?;
    }
    assert_eq!(s.scene.sprites[&45001].crop, Some([0, 0, 4, 4]));
    input(&mut s, 111, 56, 0)?;
    assert_eq!(s.scene.sprites[&45001].crop, Some([8, 0, 4, 4]));
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    assert!(s.pj.menus.valid());
    input(&mut s, 200, 200, 0)?;
    assert_eq!(s.scene.sprites[&45001].crop, Some([12, 0, 4, 4]));
    assert_eq!(input(&mut s, 111, 56, b::MOUSE_LEFT)?, 0);
    assert_eq!(s.pc, 32);
    assert_eq!(s.scene.sprites[&45001].crop, Some([16, 0, 4, 4]));
    step(&script, &mut s)?;
    input(&mut s, 200, 200, 0)?;
    assert_eq!(s.scene.sprites[&45001].crop, Some([12, 0, 4, 4]));
    input(&mut s, 111, 56, 0)?;
    assert_eq!(s.scene.sprites[&45001].crop, Some([8, 0, 4, 4]));
    step(&script, &mut s)?;
    assert!(s.pj.menus.animations.is_empty());
    assert!(s.scene.sprites.is_empty());
    Ok(())
}

#[test]
fn pj_menu_full_image_binding_changes_output_and_queues_cue_once() -> Result<()> {
    let (mut script, mut s) = fixture(&[
        0x01060107, 9, 1, 3, 0, 0, 0, 0x0106020b, 9, 0, 10, 5, 20, 12, 2, 2, 0, 32, 0x01060502, 9,
    ])?;
    script.defs.insert(
        "item".to_owned(),
        "type=button\nxsize=20\nysize=12\nanime=item.bnm".to_owned(),
    );
    step(&script, &mut s)?;
    let Output::ButtonImages(slot, name, size) = script.step(&mut s)? else {
        panic!("menu must load ANM2 through the picture worker");
    };
    assert_eq!((name.as_str(), size), ("item.bnm", [20, 12]));
    assert!(s.pj.menus.animated(slot));
    let mut data = b"ANM2".to_vec();
    data.extend(5u32.to_le_bytes());
    data.extend(192u32.to_le_bytes());
    data.resize(32, 0);
    for (tag, asset) in [
        (0, "base"),
        (1, "over"),
        (2, "out"),
        (3, "pressed"),
        (0x20, "hover.wav"),
    ] {
        let at = data.len();
        data.push(tag);
        data.extend_from_slice(asset.as_bytes());
        data.resize(at + 32, 0);
    }
    data.extend([0; 8]);
    for i in 0..5 {
        let at = data.len() as u32;
        data[12 + 4 * i..16 + 4 * i].copy_from_slice(&at.to_le_bytes());
        if i == 1 {
            data.extend([0x10, 0].into_iter().flat_map(u32::to_le_bytes));
        }
        if i < 4 {
            data.extend(
                [0x18, i as u32, 0, 0, 20, 12, 0, 0]
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
            );
        }
        data.extend([0; 8]);
    }
    let images = crate::pj_buttons::images(&data, size)?;
    s.pj.menus.publish_images(&mut s.scene, slot, images)?;
    assert_eq!(s.scene.pictures[&slot], "base");
    step(&script, &mut s)?;
    input(&mut s, 111, 56, 0)?;
    assert_eq!(s.scene.pictures[&slot], "over");
    assert_eq!(s.pj.groups.cue.take().as_deref(), Some("hover.wav"));
    input(&mut s, 111, 56, 0)?;
    assert!(s.pj.groups.cue.is_none());
    input(&mut s, 111, 56, b::MOUSE_LEFT)?;
    assert_eq!(s.scene.pictures[&slot], "pressed");
    assert_eq!(s.pc, 32);
    Ok(())
}

#[test]
fn pj_menu_ordinary_animation_fades_and_releases_its_backdrop() -> Result<()> {
    let (mut script, mut s) = fixture(&[
        0x01060107, 9, 1, 3, 0, 0, 0, 0x01060502, 9, 0x00410103, 0, 0,
    ])?;
    script
        .defs
        .insert("panel".into(), "src=panel.epa\nanime=fade.anm".into());
    let mut program = b"ANM1".to_vec();
    program.extend(
        [0u32, 16, 32, 12, (-64i32) as u32, 17, 19]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    script.anim_sheets.0.insert("fade.anm".into(), program);
    step(&script, &mut s)?;
    step(&script, &mut s)?;
    assert!(layers(&s).contains_key(&145002));
    s.pj.advance(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites[&45000].pose[4], 191);
    s.pj.advance(&mut s.scene, 17)?;
    assert!(!layers(&s).contains_key(&145002));
    assert!(s.pj.menus.groups[&9].backdrop.is_none());
    assert!(s.pj.menus.animations.is_empty());
    Ok(())
}

#[test]
fn pj_menu_rejects_unmapped_and_truncated_atlas_commands() {
    let mut data = b"ANM2".to_vec();
    data.extend(
        [0u32, 32, 40, 48, 56, 64, 72]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    data.resize(80, 0);
    data[32..36].copy_from_slice(&26u32.to_le_bytes());
    assert!(atlas(&data).is_err());
    data[32..36].copy_from_slice(&23u32.to_le_bytes());
    assert!(atlas(&data).is_ok());
    data[64..68].copy_from_slice(&29u32.to_le_bytes());
    assert!(atlas(&data).is_err());
}

#[test]
fn pj_menu_does_not_accept_an_ordinary_static_fallback() -> Result<()> {
    let (mut script, mut s) = fixture(&[0x01060107, 9, 1, 3, 0, 0, 0])?;
    script
        .defs
        .insert("panel".into(), "src=panel.epa\nanime=bad.anm".into());
    script
        .anim_sheets
        .0
        .insert("bad.anm".into(), b"ANM1".to_vec());
    assert!(script.step(&mut s).is_err());
    assert!(s.pj.menus.groups.is_empty());
    assert!(s.scene.sprites.is_empty());
    Ok(())
}

#[test]
fn pj_menu_lyrs_keyboard_only_routes_first_down_and_restores_wait() -> Result<()> {
    // LYRSADV 1CEFE8: background and item FL numbers are both null.
    let mut ops = vec![0x01060107, 5, 0, 3, 0, 0, 0];
    let vk = [112, 113, 114, 115, 116, 117, 118, 119, 32, 8];
    for (i, key) in vk.iter().enumerate() {
        ops.extend([
            0x0106020b,
            5,
            i as u32 + 1,
            0,
            0,
            0,
            0,
            3,
            0,
            *key,
            32 + (i as u32 % 2) * 4,
        ]);
    }
    ops.extend([0x01060502, 5, 0x01000602, 0, 0x01060602, 5]);
    let (script, mut s) = fixture(&ops)?;
    for _ in 0..11 {
        step(&script, &mut s)?;
    }
    assert_eq!(s.ints[&0x40000000], 10);
    assert_eq!(input(&mut s, 0, 0, b::F1)?, b::F1);
    step(&script, &mut s)?;
    step(&script, &mut s)?;
    let pc = s.pc;
    assert!(s.scene.waiting && s.scene.pictures.is_empty() && s.pj.valid());
    for (i, key) in vk.into_iter().enumerate() {
        let mask = b::windows_virtual_key(key).unwrap();
        assert_eq!(input(&mut s, 0, 0, mask)?, 0);
        assert_eq!(s.pc, 32 + (i as u32 % 2) * 4);
        assert_eq!(s.returns, [pc]);
        assert!(!s.scene.waiting);
        let held = InputFrame {
            buttons_down: mask,
            ..Default::default()
        };
        Menus::input(&mut s, &held, 0, mask, CANVAS)?;
        assert_eq!(s.returns, [pc]);
        let repeat = Menus::input(&mut s, &held, mask, mask, CANVAS)?;
        if mask == b::SPACE {
            assert_eq!(repeat, 0);
            assert_eq!(s.returns.len(), 2);
            step(&script, &mut s)?;
        }
        assert_eq!(s.returns, [pc]);
        s = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        step(&script, &mut s)?;
        assert!(s.scene.waiting && s.returns.is_empty());
        assert_eq!(s.pc, pc);
    }
    s.scene.waiting = false;
    step(&script, &mut s)?;
    assert_eq!(input(&mut s, 0, 0, b::SPACE)?, b::SPACE);
    Ok(())
}

#[test]
fn pj_menu_entry_enable_suspend_and_reset_rebind_accelerators() -> Result<()> {
    let (script, mut s) = fixture(&[
        0x01060002,
        8,
        0x0106020b,
        8,
        1,
        0,
        0,
        0,
        0,
        3,
        0,
        112,
        32,
        0x0106020b,
        8,
        2,
        0,
        0,
        0,
        0,
        3,
        0,
        112,
        36,
        0x01060502,
        8,
        0x01060804,
        8,
        2,
        0,
        0x01060703,
        8,
        1,
        0x01060804,
        8,
        2,
        1,
        0x01060703,
        8,
        0,
        0x01060002,
        8,
        0x01060002,
        NEGATIVE_ONE,
    ])?;
    for _ in 0..4 {
        step(&script, &mut s)?;
    }
    for expected in [Some(36), Some(32), None, None, Some(36), None] {
        let pc = s.pc;
        let remaining = input(&mut s, 0, 0, b::F1)?;
        if let Some(callback) = expected {
            assert_eq!(remaining, 0);
            assert_eq!(s.pc, callback);
            step(&script, &mut s)?;
        } else {
            assert_eq!(remaining, b::F1);
        }
        assert_eq!(s.pc, pc);
        step(&script, &mut s)?;
    }
    assert!(s.pj.menus.groups.is_empty());
    Ok(())
}

#[test]
fn pj_menu_panel_uses_local_hit_rect_and_toggle_destinations() -> Result<()> {
    let (script, mut s) = fixture(&[
        0x01060107,
        9,
        1,
        3,
        0,
        0,
        0,
        0x0106030c,
        9,
        NEGATIVE_ONE,
        10,
        5,
        20,
        12,
        2,
        2,
        114,
        32,
        36,
        0x01060502,
        9,
        0x01060804,
        9,
        0,
        0,
        0x01060602,
        9,
        0x01060002,
        9,
    ])?;
    for _ in 0..2 {
        step(&script, &mut s)?;
    }
    assert_eq!(s.ints[&0x40000000], 0);
    assert!(!layers(&s).contains_key(&145002));
    step(&script, &mut s)?;
    let visible = layers(&s);
    assert_eq!(
        visible[&145002]["rect"],
        serde_json::json!([100, 50, 160, 40])
    );
    assert_eq!(
        visible[&145003]["rect"],
        serde_json::json!([103, 54, 20, 12])
    );
    assert_eq!(input(&mut s, 130, 55, b::MOUSE_LEFT)?, b::MOUSE_LEFT);
    assert_eq!(input(&mut s, 110, 55, b::MOUSE_LEFT)?, 0);
    assert_eq!(s.pc, 32);
    step(&script, &mut s)?;
    assert_eq!(input(&mut s, 0, 0, b::F3)?, 0);
    assert_eq!(s.pc, 36);
    step(&script, &mut s)?;
    step(&script, &mut s)?;
    assert!(!layers(&s).contains_key(&145003));
    assert_eq!(input(&mut s, 110, 55, b::MOUSE_LEFT)?, b::MOUSE_LEFT);
    assert_eq!(input(&mut s, 0, 0, b::F3)?, b::F3);
    step(&script, &mut s)?;
    assert!(!layers(&s).contains_key(&145002));
    step(&script, &mut s)?;
    assert!(s.scene.pictures.is_empty() && s.scene.sprites.is_empty());
    Ok(())
}

#[test]
fn pj_menu_nested_group_anchors_to_sprite_and_dismisses_on_selection() -> Result<()> {
    let (script, mut s) = fixture(&[
        0x01060107, 1, 1, 0, 0, 0, 0, 0x0106040a, 1, 0, 3, 4, 20, 12, 2, 0x10000001, 112,
        0x01060107, 2, 1, 1, 4, 0, 0, 0x0106020b, 2, 0, 0, 0, 20, 12, 3, 2, 113, 32, 0x01060502, 1,
    ])?;
    s.put(0x10000001, 2)?;
    for _ in 0..5 {
        step(&script, &mut s)?;
    }
    assert!(!layers(&s).contains_key(&145004));
    let pc = s.pc;
    assert_eq!(input(&mut s, 105, 56, b::MOUSE_LEFT)?, 0);
    assert_eq!(s.pc, pc);
    assert_eq!(
        layers(&s)[&145004]["rect"],
        serde_json::json!([223, 104, 160, 40])
    );
    assert_eq!(input(&mut s, 225, 109, b::MOUSE_LEFT)?, 0);
    assert_eq!(s.pc, 32);
    assert!(!layers(&s).contains_key(&145004));
    assert!(layers(&s).contains_key(&145002));
    Ok(())
}

#[test]
fn pj_menu_dock_uses_image_size_and_residual_fifth_step() -> Result<()> {
    let (script, mut s) = fixture(&[
        0x01060107, 1, 1, 0, 0x10001, 2, 45, 0x0106020b, 1, 0, 0, 0, 20, 12, 1, 2, 0, 32,
        0x01060502, 1,
    ])?;
    s.pj.flags |= 0x80000000;
    for _ in 0..3 {
        step(&script, &mut s)?;
    }
    assert_eq!(layers(&s)[&145002]["rect"][1], -40);
    input(&mut s, 0, 1, 0)?;
    for y in [-31, -22, -13, -4, 0] {
        s.pj.advance(&mut s.scene, 16)?;
        assert_eq!(layers(&s)[&145002]["rect"][1], y);
        assert_eq!(layers(&s)[&145003]["rect"][1], y + 4);
    }
    input(&mut s, 3, 45, 0)?;
    assert_eq!(layers(&s)[&145002]["rect"][1], -40);
    Ok(())
}

#[test]
fn pj_menu_rejects_bad_target_and_does_not_create_a_picture_for_null() -> Result<()> {
    let (script, mut s) = fixture(&[
        0x01060107, 5, 0, 3, 0, 0, 0, 0x0106020b, 5, 1, 0, 0, 0, 0, 3, 0, 112, 41,
    ])?;
    step(&script, &mut s)?;
    assert!(script.step(&mut s).is_err());
    assert!(s.scene.pictures.is_empty());
    assert!(s.pj.menus.groups[&5].items.is_empty());
    Ok(())
}

#[test]
fn pj_menu_rebinding_changes_destination_without_removing_existing_picture() -> Result<()> {
    let (script, mut s) = fixture(&[
        0x01060107, 5, 1, 3, 0, 0, 0, 0x0106020b, 5, 3, 7, 3, 10, 10, 2, 2, 112, 32, 0x0106020b, 5,
        3, 0, 0, 0, 0, 2, 0, 113, 36, 0x01060502, 5,
    ])?;
    for _ in 0..4 {
        step(&script, &mut s)?;
    }
    assert!(layers(&s).contains_key(&145003));
    assert_eq!(input(&mut s, 0, 0, b::F1)?, b::F1);
    assert_eq!(input(&mut s, 107, 53, b::MOUSE_LEFT)?, 0);
    assert_eq!(s.pc, 36);
    step(&script, &mut s)?;
    assert_eq!(input(&mut s, 0, 0, b::F2)?, 0);
    assert_eq!(s.pc, 36);
    Ok(())
}

#[test]
fn pj_menu_call_restores_delay_only_at_interrupt_depth_and_event_precedes_space() -> Result<()> {
    let (script, mut s) = fixture(&[
        0x01060107, 5, 0, 3, 0, 0, 0, 0x0106020b, 5, 1, 0, 0, 0, 0, 3, 0, 32, 32, 0x01060502, 5,
    ])?;
    for _ in 0..3 {
        step(&script, &mut s)?;
    }
    s.pj.groups.events.insert(14, 36);
    assert_eq!(input(&mut s, 0, 0, b::SPACE)?, b::SPACE);
    assert!(s.returns.is_empty());
    s.pj.groups.events.clear();
    let pc = s.pc;
    s.scene.delay = 37;
    s.scene.skippable = true;
    assert_eq!(input(&mut s, 0, 0, b::SPACE)?, 0);
    assert_eq!(s.scene.delay, 0);
    s.call(36)?;
    step(&script, &mut s)?;
    assert_eq!((s.pc, s.scene.delay), (32, 0));
    step(&script, &mut s)?;
    assert_eq!((s.pc, s.scene.delay, s.scene.skippable), (pc, 37, true));
    Ok(())
}

fn menu_program(entries: &[&[u32]], resources: &[(u8, &str)]) -> Vec<u8> {
    let mut data = if entries.len() == 10 {
        b"ANM4"
    } else {
        b"ANM2"
    }
    .to_vec();
    data.extend((resources.len() as u32).to_le_bytes());
    data.resize(8 + entries.len() * 4, 0);
    for &(k, name) in resources {
        let mut r = [0; 32];
        r[0] = k;
        r[1..1 + name.len()].copy_from_slice(name.as_bytes());
        data.extend(r);
    }
    for (i, e) in entries.iter().enumerate() {
        let start = data.len() as u32;
        data[8 + i * 4..12 + i * 4].copy_from_slice(&start.to_le_bytes());
        data.extend(e.iter().copied().flat_map(u32::to_le_bytes));
    }
    data
}

fn sequence_fixture(data: Vec<u8>) -> Result<(Script, State)> {
    let (mut script, mut s) = fixture(&[
        0x01060107, 9, 1, 3, 0, 0, 0, 0x0106030c, 9, 0, 10, 5, 4, 4, 2, 2, 114, 32, 36, 0x01060502,
        9, 0x01060002, 9,
    ])?;
    script.elapsed_api = true;
    script.defs.insert(
        "item".into(),
        "type=button\nsrc=item.epa\nfilepos=0,0,4,4\npivot=2,1\nalpha=96\nanime=program.bnm".into(),
    );
    script.anim_sheets.0.insert("program.bnm".into(), data);
    for _ in 0..3 {
        step(&script, &mut s)?;
    }
    Ok((script, s))
}

#[test]
fn pj_menu_three_frame_press_preserves_crop_after_end() -> Result<()> {
    let (_, mut s) = sequence_fixture(menu_program(
        &[
            &[0],
            &[0],
            &[26, 4, 0, 0],
            &[0],
            &[26, 8, 0, 26, 4, 0, 26, 8, 0, 0],
            &[0],
        ],
        &[],
    ))?;
    assert_eq!(input(&mut s, 111, 56, b::MOUSE_LEFT)?, 0);
    for x in [8, 4, 8, 8] {
        s.pj.advance(&mut s.scene, 17)?;
        assert_eq!(s.scene.sprites[&45001].crop, Some([x, 0, 4, 4]));
    }
    assert!(!s.pj.object_anim.playing(45001));
    Ok(())
}

#[test]
fn pj_menu_transient_fade_restarts_and_undoes_partial_progress_after_save() -> Result<()> {
    let (_, mut s) = sequence_fixture(menu_program(
        &[
            &[0],
            &[0],
            &[12, 100, 34, 5, 17, 12, (-100i32) as u32, 17, 2, 0],
            &[0],
            &[0],
            &[0],
        ],
        &[],
    ))?;
    input(&mut s, 111, 56, 0)?;
    for alpha in [146, 196, 196, 96, 96, 146] {
        s.pj.advance(&mut s.scene, 17)?;
        assert_eq!(s.scene.sprites[&45001].pose[4], alpha);
    }
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    assert!(s.pj.menus.valid());
    input(&mut s, 200, 200, 0)?;
    assert_eq!(s.scene.sprites[&45001].pose[4], 96);
    s.pj.advance(&mut s.scene, 17)?;
    assert!(!s.pj.object_anim.playing(45001));
    Ok(())
}

#[test]
fn pj_menu_parallel_motion_and_nonuniform_scale_revert_on_leave() -> Result<()> {
    let (_, mut s) = sequence_fixture(menu_program(
        &[
            &[0],
            &[0],
            &[29, 28, 7, 8, 4, 34, 1, 39, 10, 20, 0, 34, 0],
            &[0],
            &[0],
            &[0],
        ],
        &[],
    ))?;
    let old = layers(&s)[&145003]["rect"][0].as_i64().unwrap();
    input(&mut s, 111, 56, 0)?;
    s.pj.advance(&mut s.scene, 17)?;
    let l = layers(&s);
    let item = &l[&145003];
    assert_eq!(item["rect"][0].as_f64(), Some(old as f64 + 4.));
    assert_eq!(item["transform"]["scale_x"].as_f64(), Some(1.05));
    assert_eq!(item["transform"]["scale_y"].as_f64(), Some(1.1));
    assert_eq!(item["transform"]["pivot_x"].as_f64(), Some(2.));
    input(&mut s, 200, 200, 0)?;
    s.pj.advance(&mut s.scene, 17)?;
    let l = layers(&s);
    assert_eq!(l[&145003]["rect"][0].as_i64(), Some(old));
    assert!(l[&145003]["transform"]["scale_x"].is_null());
    Ok(())
}

#[test]
fn pj_menu_checked_leave_hover_click_and_one_shot_secondary_sound() -> Result<()> {
    let (script, mut s) = sequence_fixture(menu_program(
        &[
            &[0],
            &[0],
            &[0],
            &[0],
            &[26, 4, 0, 0],
            &[0],
            &[0],
            &[50, 0, 0],
            &[26, 8, 0, 0],
            &[26, 12, 0, 0],
        ],
        &[(0x20, "hover.wav")],
    ))?;
    input(&mut s, 111, 56, b::MOUSE_LEFT)?;
    s.pj.advance(&mut s.scene, 17)?;
    assert_eq!(s.pc, 32);
    assert_eq!(s.scene.sprites[&45001].crop.unwrap()[0], 4);
    step(&script, &mut s)?;
    input(&mut s, 200, 200, 0)?;
    s.pj.advance(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites[&45001].crop.unwrap()[0], 8);
    input(&mut s, 111, 56, 0)?;
    s.pj.advance(&mut s.scene, 17)?;
    let out = s.pj.object_sounds()?;
    let [Output::Pan(channel, name, false, 0)] = out.as_slice() else {
        panic!("missing hover sound")
    };
    assert_eq!(name, "hover.wav");
    assert_eq!(s.pj.effect_routes.get(channel), Some(&true));
    input(&mut s, 111, 56, 0)?;
    s.pj.advance(&mut s.scene, 17)?;
    assert!(s.pj.object_sounds()?.is_empty());
    input(&mut s, 111, 56, b::MOUSE_LEFT)?;
    assert_eq!(s.pc, 36);
    s.pj.advance(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites[&45001].crop.unwrap()[0], 12);
    Ok(())
}

#[test]
fn pj_menu_attaches_both_children_then_clears_on_leave() -> Result<()> {
    let (mut script, mut s) = sequence_fixture(menu_program(
        &[
            &[22, 0],
            &[0],
            &[26, 4, 0, 28, 0, 0, 15, 1, 0, 0],
            &[26, 0, 0, 22, 0],
            &[0],
            &[0],
        ],
        &[(0x10, "light"), (0x11, "shadow")],
    ))?;
    for name in ["light", "shadow"] {
        script
            .defs
            .insert(name.to_owned(), format!("src={name}.epa"));
    }
    input(&mut s, 111, 56, 0)?;
    s.pj.advance(&mut s.scene, 17)?;
    assert!(script.pending_object(&mut s)?.is_none());
    s.pj.advance(&mut s.scene, 17)?;
    for child in ["light.epa", "shadow.epa"] {
        let Some(Output::Picture(slot, source)) = script.pending_object(&mut s)? else {
            panic!("expected attached graphic");
        };
        assert_eq!(source, child);
        s.scene.pictures.insert(slot, source);
        s.scene.sprites.get_mut(&slot).unwrap().size = Some([4, 4]);
    }
    assert_eq!(s.scene.sprites.len(), 4);
    assert!(script.pending_object(&mut s)?.is_none());
    input(&mut s, 200, 200, 0)?;
    s.pj.advance(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites.len(), 4);
    s.pj.advance(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites.len(), 2);
    assert_eq!(s.scene.pictures.len(), 2);
    Ok(())
}

#[test]
fn pj_menu_rejects_cross_entry_branches_and_missing_child_names() {
    for body in [
        &[2, 8][..],
        &[15, 0, 0, 0],
        &[29, 4, 0],
        &[26, 0],
        &[50, 0, 0],
        &[999, 0],
    ] {
        let data = menu_program(&[&[0], &[0], body, &[0], &[0], &[0]], &[]);
        assert!(Program::decode(&data, [0.; 2]).is_err());
    }
}

// Read only the index and individual animation programs. This checks
// dispatcher coverage, not whether the scenario uses a menu definition.
#[test]
#[ignore = "requires the 2019 retail graphic.dat in PJADV_MENU_DAT"]
fn pj_menu_installed_bnm_directory() -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(std::env::var("PJADV_MENU_DAT")?)?;
    let mut head = [0; 16];
    f.read_exact(&mut head)?;
    ensure!(
        &head[..12] == b"GAMEDAT PAC2",
        "unexpected menu archive header"
    );
    let n = word(&head, 12)? as usize;
    ensure!(n <= 65536, "oversized directory");
    let mut index = vec![0; n * 40];
    f.read_exact(&mut index)?;
    let mut counts = [0usize; 3];
    for (i, raw) in index[..n * 32].chunks_exact(32).enumerate() {
        let name = raw.split(|&b| b == 0).next().unwrap_or_default();
        if !name.to_ascii_lowercase().ends_with(b".bnm") {
            continue;
        }
        let at = n * 32 + i * 8;
        let offset = word(&index, at)?;
        let len = word(&index, at + 4)? as usize;
        ensure!(len <= 65536, "program {i} too large");
        f.seek(SeekFrom::Start(
            (16 + index.len()) as u64 + u64::from(offset),
        ))?;
        let mut data = vec![0; len];
        f.read_exact(&mut data)?;
        // Compiled menu graphics may run a simple atlas alongside a
        // second sound track, so every file needs the cursor path too.
        Program::decode(&data, [0.; 2]).with_context(|| format!("menu file {i}"))?;
        if atlas(&data).is_ok() {
            counts[0] += 1;
        } else {
            counts[if data.starts_with(b"ANM2") { 1 } else { 2 }] += 1;
        }
    }
    assert_eq!(counts, [51, 24, 5]);
    Ok(())
}

#[test]
fn pj_menu_binary_definition_runs_parallel_slots_on_one_graphic() -> Result<()> {
    let (mut script, mut s) = fixture(&[
        0x01060107, 9, 1, 3, 0, 0, 0, 0x0106030c, 9, 0, 10, 5, 4, 4, 2, 2, 114, 32, 36, 0x01060502,
        9, 0x01060002, 9,
    ])?;
    let mut def = b"PJGraphicDef".to_vec();
    def.extend(1u32.to_le_bytes());
    def.resize(16 + 5752, 0);
    let row = &mut def[16..];
    row[0] = 38;
    row[20] = 32;
    row[68..72].copy_from_slice(b"item");
    row[100..108].copy_from_slice(b"item.epa");
    row[164] = 1;
    row[197..205].copy_from_slice(b"crop.bnm");
    row[276] = 1;
    row[309..316].copy_from_slice(b"cue.bnm");
    row[5664] = 2;
    row[5620..5624].copy_from_slice(&6f32.to_le_bytes());
    row[5624..5628].copy_from_slice(&2f32.to_le_bytes());
    row[5712] = 4;
    row[5716] = 4;
    script.defs.remove("item");
    let mut script = script.definitions(&def)?;
    let mut needed = BTreeSet::new();
    script.need_menu_program(68, &mut needed)?;
    assert_eq!(
        needed,
        BTreeSet::from(["crop.bnm".into(), "cue.bnm".into()])
    );
    script.anim_sheets.0.insert(
        "crop.bnm".into(),
        menu_program(&[&[0], &[0], &[12, 120, 34, 2, 0], &[0], &[0], &[0]], &[]),
    );
    script.anim_sheets.0.insert(
        "cue.bnm".into(),
        menu_program(
            &[&[0], &[0], &[50, 0, 0], &[0], &[0], &[0]],
            &[(0x20, "cue.wav")],
        ),
    );
    for _ in 0..3 {
        step(&script, &mut s)?;
    }
    assert_eq!(s.scene.sprites[&45001].pose, [6, 2, 1000, 1000, 0]);
    assert_eq!(s.scene.sprites[&45001].crop, Some([0, 0, 4, 4]));
    input(&mut s, 111, 56, 0)?;
    s.pj.advance(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites[&45001].pose[4], 60);
    assert!(
        matches!(s.pj.object_sounds()?.as_slice(),[Output::Pan(_,name,false,0)] if name=="cue.wav")
    );
    s.pj.advance(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites[&45001].pose[4], 120);
    assert!(s.pj.object_sounds()?.is_empty());
    input(&mut s, 200, 200, 0)?;
    assert_eq!(s.scene.sprites[&45001].pose[4], 0);
    Ok(())
}
