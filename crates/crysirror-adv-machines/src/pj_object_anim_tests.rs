// SPDX-License-Identifier: MPL-2.0
use super::*;

fn anm(ops: &[i32]) -> Vec<u8> {
    let mut v = b"ANM1".to_vec();
    for n in [1u32, 48, 48 + ops.len() as u32 * 4] {
        v.extend(n.to_le_bytes());
    }
    v.push(0x10);
    v.extend_from_slice(b"child");
    v.resize(48, 0);
    v.extend(ops.iter().flat_map(|n| n.to_le_bytes()));
    v
}

#[test]
fn legacy_timer_waits_past_equality_and_rounds() -> Result<()> {
    let mut c = Cursor::decode(&anm(&[12, 255, 100, 5, 20, 15, 0, 0, 0]), true, false)?;
    assert_eq!(c.root.interval(false, 17, 100, 255), (0, false));
    assert_eq!(c.root.interval(false, 50, 100, 255), (128, false));
    assert_eq!(c.root.interval(false, 50, 100, 255), (127, false));
    assert_eq!(c.root.interval(false, 1, 100, 255), (0, true));
    assert_eq!(c.root.interval(false, 20, 20, 0), (0, false));
    assert_eq!(c.root.interval(false, 20, 20, 0), (0, false));
    assert_eq!(c.root.interval(false, 1, 20, 0), (0, true));
    Ok(())
}

#[test]
fn rejects_unknown_program_even_after_supported_prefix() {
    assert!(Cursor::decode(&anm(&[15, 0, 0, 99, 0]), false, true).is_err());
    assert!(Cursor::decode(&anm(&[15, 1, 0, 0]), false, true).is_err());
    assert!(Cursor::decode(&anm(&[28, 0, 0, 0]), true, false).is_err());
    assert!(Cursor::decode(&anm(&[15, 0, 64, 0]), false, true).is_err());
}

fn setup(ops: &[i32], modern: bool) -> Result<(Script, State)> {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    if modern {
        code.extend(0x00410103u32.to_le_bytes());
        code.resize(44, 0);
    } else {
        code.extend(0x80030b14u32.to_le_bytes());
        code.resize(116, 0);
    }
    let mut p = Script::new(code, vec![], vec![])?;
    p.layer_definition(
        "root",
        b"type=normal\nsrc=back.epa\nxpos=0\nypos=0\nalpha=0\nanime=root.anm",
    )?;
    p.layer_definition(
        "child",
        b"type=normal\nsrc=different.epa\nxpos=11\nypos=23\nalpha=0\nanime=fade.anm",
    )?;
    p.anim_sheets.0.insert("root.anm".into(), anm(ops));
    p.anim_sheets
        .0
        .insert("fade.anm".into(), anm(&[12, 255, 34, 0]));
    let mut s = State {
        pc: 32,
        ..Default::default()
    };
    let Output::Picture(8, name) = p.place(&mut s, 8, "root".into(), false)? else {
        panic!()
    };
    s.scene.pictures.insert(8, name);
    s.scene.sprites.get_mut(&8).unwrap().size = Some([800, 600]);
    Ok((p, s))
}

fn load_child(p: &Script, s: &mut State) -> Result<()> {
    let Some(Output::Picture(FIRST, name)) = p.pending_object(s)? else {
        panic!()
    };
    assert_eq!(name, "different.epa");
    s.scene.pictures.insert(FIRST, name);
    s.scene.sprites.get_mut(&FIRST).unwrap().size = Some([80, 120]);
    assert_eq!(&s.scene.sprites[&FIRST].pose[..2], &[11, 23]);
    assert!(s.pj.object_anim.valid());
    Ok(())
}

#[test]
fn child_has_own_source_position_and_timer_after_parent_stops() -> Result<()> {
    let (p, mut s) = setup(&[12, 255, 100, 5, 20, 15, 0, 0, 0], false)?;
    for dt in [1, 50, 50, 1, 1, 20, 1] {
        s.pj.tick_objects(&mut s.scene, dt)?;
        assert!(p.pending_object(&mut s)?.is_none());
    }
    s.pj.tick_objects(&mut s.scene, 1)?;
    load_child(&p, &mut s)?;
    s.pj.tick_objects(&mut s.scene, 1)?;
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites[&8].pose[4], 255);
    assert_eq!(s.scene.sprites[&FIRST].pose[4], 128);
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    let a = &layers[&100010]["order"];
    let b = &layers[&(100002 + FIRST as u32)]["order"];
    assert_eq!(a[0], b[0]);
    assert!(a[1].as_i64().unwrap() < b[1].as_i64().unwrap());
    s.pj.release_picture(&mut s.scene, 8);
    assert!(!s.scene.sprites.contains_key(&FIRST));
    assert!(!s.scene.pictures.contains_key(&FIRST));
    Ok(())
}

#[test]
fn modern_attach_yields_except_for_28_and_clear_precedes_release() -> Result<()> {
    for op in [15, 28] {
        let (p, mut s) = setup(&[op, 0, 0, 12, 255, 34, 22, 19], true)?;
        s.pj.tick_objects(&mut s.scene, 1)?;
        load_child(&p, &mut s)?;
        if op == 15 {
            assert_eq!(s.scene.sprites[&8].pose[4], 0);
            s.pj.tick_objects(&mut s.scene, 1)?;
        }
        assert_eq!(s.scene.sprites[&8].pose[4], 127);
        s.pj.tick_objects(&mut s.scene, 1)?;
        assert_eq!(s.scene.sprites[&8].pose[4], 255);
        s.pj.tick_objects(&mut s.scene, 1)?;
        assert!(!s.scene.sprites.contains_key(&FIRST));
        assert!(s.scene.sprites.contains_key(&8));
        s.pj.tick_objects(&mut s.scene, 1)?;
        assert!(!s.scene.sprites.contains_key(&8));
    }
    Ok(())
}

#[test]
fn independent_graphic_survives_clear_and_release() -> Result<()> {
    let (p, mut s) = setup(&[15, 0, -1, 22, 19], true)?;
    s.pj.tick_objects(&mut s.scene, 1)?;
    load_child(&p, &mut s)?;
    s.pj.tick_objects(&mut s.scene, 1)?;
    s.pj.tick_objects(&mut s.scene, 1)?;
    assert!(!s.scene.sprites.contains_key(&8));
    assert_eq!(s.scene.sprites[&FIRST].pose[4], 255);
    assert!(s.pj.object_anim.valid());
    Ok(())
}

fn image(s: &State, slot: i32) -> serde_json::Value {
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    layers.remove(&(100002 + slot as u32)).unwrap()
}

#[test]
fn relative_byte_jump_repeats_fade_without_replaying_initial_delay() -> Result<()> {
    // LYRSADV EF_SYU_B, 41F1C7. Jump 8 targets the first fade, not the delay.
    let (_, mut s) = setup(&[5, 100, 12, 255, 100, 12, -255, 100, 2, 8, 0], true)?;
    let mut alpha = vec![];
    for _ in 0..17 {
        s.pj.tick_objects(&mut s.scene, 1)?;
        alpha.push(s.scene.sprites[&8].pose[4]);
    }
    assert_eq!(
        alpha,
        [
            0, 0, 0, 0, 0, 51, 102, 153, 204, 255, 204, 153, 102, 51, 0, 0, 51
        ]
    );
    assert!(Cursor::decode(&anm(&[5, 100, 2, 4]), false, true).is_err());
    assert!(Cursor::decode(&anm(&[29, 100, 1]), false, true).is_err());
    Ok(())
}

#[test]
fn star_secondary_rotation_outlives_stop_and_roundtrips() -> Result<()> {
    // SYS_BG_STAR01, 41F753 starts the branch at byte 28 and dispatches
    // 1 immediately. The position program following the loop is unrelated.
    let (p, mut s) = setup(
        &[
            29, 28, 1, 12, 255, 600, 1, 9, 20, 800, 9, -40, 1600, 9, 20, 800, 2, 28, 7, 240, 0,
            1000, 19,
        ],
        true,
    )?;
    p.bind_object_anim(&mut s, 8, "root.anm", "xcenter=17\nycenter=-20")?;
    s.pj.tick_objects(&mut s.scene, 17)?;
    let layer = image(&s, 8);
    assert_eq!(layer["transform"]["pivot_x"].as_f64(), Some(17.));
    assert_eq!(layer["transform"]["pivot_y"].as_f64(), Some(-20.));
    assert!(
        (layer["transform"]["rotate"].as_f64().unwrap() - (20f64 / 47.).to_radians()).abs() < 1e-6
    );
    let encoded = serde_json::to_vec(&s.pj.object_anim)?;
    s.pj.object_anim = serde_json::from_slice(&encoded)?;
    assert!(s.pj.object_anim.valid());
    for _ in 1..47 {
        s.pj.tick_objects(&mut s.scene, 17)?;
    }
    assert!(
        (image(&s, 8)["transform"]["rotate"].as_f64().unwrap() - 20f64.to_radians()).abs() < 1e-5
    );
    assert_eq!(s.scene.sprites[&8].pose[4], 0);
    assert!(s.pj.object_anim.playing(8));
    Ok(())
}

#[test]
fn fork_yield_restart_and_random_branch_use_independent_cursors() -> Result<()> {
    for op in [10, 29] {
        let (_, mut s) = setup(
            &[op, 24, 12, 100, 17, 1, 4, 100, 40, 1, 7, 5, 0, 17, 3],
            true,
        )?;
        s.pj.tick_objects(&mut s.scene, 17)?;
        assert_eq!(s.pj.random_state, Some((2745024, 2)));
        assert_eq!(s.scene.sprites[&8].pose[4], if op == 10 { 0 } else { 100 });
        for _ in 0..4 {
            s.pj.tick_objects(&mut s.scene, 17)?;
        }
        assert_eq!(s.scene.sprites[&8].pose[4], 100);
        assert_eq!(image(&s, 8)["rect"][0].as_f64(), Some(10.));
        assert_eq!(s.pj.random_state.unwrap().1, 3);
    }
    Ok(())
}

#[test]
fn atlas_moves_keep_extent_and_wait_visible_releases_one_frame_later() -> Result<()> {
    let (_, mut s) = setup(&[26, 79, 139, 23, 0, 27, 26, 157, 139, 1], true)?;
    s.scene.sprites.get_mut(&8).unwrap().crop = Some([1, 139, 77, 68]);
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites[&8].crop, Some([79, 139, 77, 68]));
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert_eq!(image(&s, 8)["visible"], false);
    s.pj.tick_objects(&mut s.scene, 17)?;
    s.pj.picture_ops.visibility(8, true);
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites[&8].crop, Some([79, 139, 77, 68]));
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert_eq!(s.scene.sprites[&8].crop, Some([157, 139, 77, 68]));
    let (_, mut bad) = setup(&[26, 800, 0, 0], true)?;
    assert!(bad.pj.tick_objects(&mut bad.scene, 17).is_err());
    Ok(())
}

#[test]
fn child_receives_linked_tweens_and_ticks_once_during_load() -> Result<()> {
    let (p, mut s) = setup(
        &[
            28, 0, 0x8e, 7, 12, -4, 17, 8, 20, 34, 9, 30, 17, 38, -50, -10, 0, 17, 1,
        ],
        true,
    )?;
    s.pj.tick_objects(&mut s.scene, 17)?;
    load_child(&p, &mut s)?;
    assert!(p.pending_object(&mut s)?.is_none());
    assert!(p.pending_object(&mut s)?.is_none());
    assert_eq!(s.scene.sprites[&FIRST].pose[4], 127);
    for _ in 0..4 {
        s.pj.tick_objects(&mut s.scene, 17)?;
    }
    let child = image(&s, FIRST);
    assert_eq!(child["rect"][0].as_f64(), Some(23.));
    assert_eq!(child["rect"][1].as_f64(), Some(19.));
    assert_eq!(child["transform"]["scale_y"].as_f64(), Some(1.2));
    assert!((child["transform"]["rotate"].as_f64().unwrap() - 30f64.to_radians()).abs() < 1e-6);
    assert_eq!(child["paint"]["tint"], json!([205, 245, 255, 255]));
    Ok(())
}

#[test]
fn bezier_and_fractional_move_keep_subpixel_positions_through_stop() -> Result<()> {
    let (_, mut s) = setup(&[36, 10, 20, 12, 0, 34, 47, 48, 1, -1, 2, 17, 1], true)?;
    for (x, y) in [(8.5, 5.), (10., 20.), (10.5, 19.5), (10.5, 19.5)] {
        s.pj.tick_objects(&mut s.scene, 17)?;
        let l = image(&s, 8);
        assert_eq!(l["rect"][0].as_f64(), Some(x));
        assert_eq!(l["rect"][1].as_f64(), Some(y));
    }
    assert!(!s.pj.object_anim.playing(8));
    Ok(())
}

#[test]
fn single_region_copy_replaces_alpha_and_retains_the_last_frame() -> Result<()> {
    // Layout of the eye programs: 24 copies then continues to the delay,
    // 6 copies and yields. A second transparent quad over a full sprite
    // would incorrectly reveal the original eye through the replacement.
    let (mut p, mut s) = setup(&[0], true)?;
    let mut data = anm(&[
        24, 0, 10, 20, 16, 12, 1, 1, 5, 34, 6, 0, 10, 20, 16, 12, 1, 15, 11, 0,
    ]);
    data[16] = 0;
    p.anim_sheets.0.insert("root.anm".into(), data);
    p.bind_object_anim(&mut s, 8, "root.anm", "")?;
    let Some(Output::Picture(slot, path)) = p.pending_object(&mut s)? else {
        panic!()
    };
    assert_eq!(path, "child");
    s.scene.sprites.get_mut(&slot).unwrap().size = Some([18, 28]);
    s.scene.pictures.insert(slot, "graph/lids.epa".into());
    assert!(p.pending_object(&mut s)?.is_none());
    assert!(!s.scene.pictures.contains_key(&slot));
    for y in [1., 1., 15., 15., 15.] {
        s.pj.tick_objects(&mut s.scene, 17)?;
        let l = image(&s, 8);
        let parts = l["paint"]["frame"]["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[4]["texture"], "graph/lids.epa");
        assert_eq!(parts[4]["vertices"][0]["uv"][1].as_f64(), Some(y / 28.));
        let mut area = 0;
        for part in &parts[..4] {
            let a = &part["vertices"][0]["position"];
            let b = &part["vertices"][3]["position"];
            let [x, y, r, d] = [&a[0], &a[1], &b[0], &b[1]].map(|v| v.as_i64().unwrap());
            assert!(x >= 26 || r <= 10 || y >= 32 || d <= 20);
            area += (r - x) * (d - y);
        }
        assert_eq!(area, 800 * 600 - 16 * 12);
    }
    assert!(s.pj.object_anim.valid());
    assert!(!s.pj.object_anim.playing(8));
    s.pj.release_picture(&mut s.scene, 8);
    assert!(s.pj.object_anim.patches.is_empty());
    Ok(())
}

#[test]
fn multiple_destinations_retain_the_first_copy() -> Result<()> {
    let mut s = rasters(&[24, 0, 0, 0, 1, 1, 0, 0, 6, 0, 2, 0, 1, 1, 1, 0, 0])?;
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert_eq!(
        &*s.pj.thumbnails.0[&8].rgba,
        &[7, 12, 20, 30, 1, 2, 3, 4, 30, 40, 50, 60]
    );
    Ok(())
}

fn rasters(ops: &[i32]) -> Result<State> {
    let (mut p, mut s) = setup(&[0], true)?;
    let mut data = anm(ops);
    data[16] = 0;
    p.anim_sheets.0.insert("root.anm".into(), data);
    p.bind_object_anim(&mut s, 8, "root.anm", "")?;
    s.scene.sprites.get_mut(&8).unwrap().size = Some([3, 1]);
    assert_eq!(s.pj.object_image(), Some((8, None)));
    let src = Bitmap {
        size: [2, 1],
        rgba: vec![7, 12, 20, 30, 30, 40, 50, 60].into(),
    };
    assert!(
        s.pj.accept_object_image(8, Some("child".into()), src.clone())
            .is_err()
    );
    s.pj.accept_object_image(
        8,
        None,
        Bitmap {
            size: [3, 1],
            rgba: [1, 2, 3, 4].repeat(3).into(),
        },
    )?;
    assert_eq!(s.pj.object_image(), Some((8, Some("child".into()))));
    s.pj.accept_object_image(8, Some("child".into()), src)?;
    assert!(s.pj.object_image().is_none());
    Ok(s)
}

#[test]
fn blend_modes_share_a_retained_destination_and_resume_without_loading_again() -> Result<()> {
    // 42: add, then 41: replace alpha, all in one tick. Another 41
    // subtracts from that updated pixel after serialization.
    let mut s = rasters(&[
        42, 0, 0, 0, 1, 1, 1, 0, 5, 41, 0, 0, 0, 1, 1, 0, 0, 10, 41, 0, 0, 0, 1, 1, 0, 0, 6, 19,
    ])?;
    s.scene.sprites.get_mut(&8).unwrap().crop = Some([1, 0, 2, 1]);
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert_eq!(
        &*s.pj.thumbnails.0[&8].rgba,
        &[1, 2, 3, 4, 31, 42, 53, 30, 1, 2, 3, 4]
    );
    s.scene.pictures.remove(&8);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    assert!(s.pj.object_anim.valid());
    assert!(s.pj.object_image().is_none());
    let lease = s.pj.thumbnails.0[&8].rgba.clone();
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert_eq!(
        &*s.pj.thumbnails.0[&8].rgba,
        &[1, 2, 3, 4, 24, 30, 33, 30, 1, 2, 3, 4]
    );
    assert_eq!(&lease[4..8], &[31, 42, 53, 30]);
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert!(!s.pj.thumbnails.0.contains_key(&8));
    assert!(!s.pj.object_anim.rasters.contains_key(&8));
    assert!(s.pj.object_image().is_none());
    Ok(())
}

#[test]
fn invalid_blend_selector_or_coordinate_cannot_mutate_owner() -> Result<()> {
    let mut data = anm(&[42, 0, 0, 0, 1, 1, 0, 0, 13, 0]);
    data[16] = 0;
    assert!(Cursor::decode(&data, false, true).is_err());
    let mut s = rasters(&[41, 0, 2, 0, 2, 1, 0, 0, 9, 0])?;
    let before = s.pj.thumbnails.0[&8].rgba.clone();
    assert!(s.pj.tick_objects(&mut s.scene, 17).is_err());
    assert_eq!(s.pj.thumbnails.0[&8].rgba, before);
    Ok(())
}

#[test]
fn clock_wait_releases_only_on_change_and_clip_moves_uv_and_pivot() -> Result<()> {
    let (_, mut s) = setup(&[44, 45, 80, 60, -160, -120, 34, 1], true)?;
    s.pj.transforms.insert(8, [100, 100, 0, 100]);
    for _ in 0..2 {
        s.pj.tick_objects(&mut s.scene, 0)?;
    }
    assert_eq!(image(&s, 8)["rect"], json!([0, 0, 800, 600]));
    s.pj.clock = s.pj.clock.wrapping_add(1);
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert_eq!(image(&s, 8)["rect"], json!([0, 0, 800, 600]));
    s.pj.tick_objects(&mut s.scene, 17)?;
    let l = image(&s, 8);
    assert_eq!(l["rect"], json!([40., 30., 680., 510.]));
    assert_eq!(l["transform"]["pivot_y"].as_f64(), Some(70.));
    s.pj.tick_objects(&mut s.scene, 17)?;
    let l = image(&s, 8);
    assert_eq!(l["rect"], json!([80., 60., 560., 420.]));
    for (i, x) in [0.1, 0.1, 0.8, 0.8].into_iter().enumerate() {
        assert!((l["uv"][i].as_f64().unwrap() - x).abs() < 1e-6);
    }
    Ok(())
}

#[test]
fn area_scale_reads_owner_percentage_and_settles_to_authored_delta() -> Result<()> {
    let (_, mut s) = setup(&[33, 100, 2, 34, 1], true)?;
    s.pj.transforms.insert(8, [0, 0, 0, 50]);
    s.pj.tick_objects(&mut s.scene, 17)?;
    let x = image(&s, 8)["transform"]["scale_x"].as_f64().unwrap();
    assert!((x - (0.5 + 0.625f64.sqrt())).abs() < 1e-5);
    s.pj.tick_objects(&mut s.scene, 17)?;
    let x = image(&s, 8)["transform"]["scale_x"].as_f64().unwrap();
    assert!((x - 1.).abs() < 1e-5);
    Ok(())
}

#[test]
fn audio_cues_share_the_effect_allocator_and_respect_primary_voice_rules() -> Result<()> {
    let (_, mut s) = setup(&[16, 0, 50, 0, 17, 0, 40, 0, 46, 0, 1, 350, 1], true)?;
    s.pj.next_sound = 3;
    s.pj.voice_rules.push(("chi".to_owned(), 0, 2));
    s.pj.music_word = 71;
    s.pj.secondary = [Some(4200), Some(3000)];
    s.ints.insert(0x40000000, 77);
    s.pj.tick_objects(&mut s.scene, 17)?;
    let bytes = serde_json::to_vec(&s.pj.object_anim)?;
    s.pj.object_anim = serde_json::from_slice(&bytes)?;
    assert!(s.pj.object_anim.valid());
    assert!(
        matches!(s.pj.object_sounds()?.as_slice(),[Output::Pan(5,name,false,0)] if name=="child")
    );
    assert!(s.pj.object_sounds()?.is_empty());
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert!(
        matches!(s.pj.object_sounds()?.as_slice(),[Output::Pan(7,name,false,0)] if name=="child")
    );
    assert_eq!(s.pj.effect_routes, BTreeMap::from([(5, false), (7, true)]));
    assert_eq!(s.pj.gain(7), 0.3);
    s.pj.tick_objects(&mut s.scene, 17)?;
    let out = s.pj.object_sounds()?;
    let [Output::Audio(1, name, false)] = out.as_slice() else {
        panic!()
    };
    assert!(!s.pj.prepare_voice(name));
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert!(
        matches!(s.pj.object_sounds()?.as_slice(),[Output::Audio(6,name,false)] if name=="child")
    );
    assert_eq!(s.pj.gain(6), 0.42);
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert!(
        matches!(s.pj.object_sounds()?.as_slice(),[Output::PjMusic(0,name,true,350)] if name=="child")
    );
    assert_eq!(s.pj.music_word, 71);
    assert_eq!(s.ints[&0x40000000], 77);
    assert_eq!(s.pj.next_sound, 5);
    Ok(())
}

#[test]
fn animation_cues_are_ordered_even_when_a_sibling_releases_the_owner() -> Result<()> {
    let (_, mut s) = setup(&[29, 28, 29, 40, 16, 0, 1, 50, 0, 1, 19], true)?;
    s.pj.next_sound = 0;
    s.pj.tick_objects(&mut s.scene, 17)?;
    assert!(!s.scene.sprites.contains_key(&8));
    assert!(matches!(
        s.pj.object_sounds()?.as_slice(),
        [Output::Pan(2, _, false, 0), Output::Pan(3, _, false, 0)]
    ));
    assert_eq!(s.pj.effect_routes, BTreeMap::from([(2, false), (3, true)]));
    assert!(s.pj.object_sounds()?.is_empty());
    Ok(())
}

#[test]
fn audio_directory_dialect_and_music_parameters_are_validated() {
    for op in [16, 17] {
        assert!(Cursor::decode(&anm(&[op, 0, 0]), true, false).is_ok());
    }
    for op in [40, 46] {
        let input = anm(&[op, 0, 0, 0, 0]);
        assert!(Cursor::decode(&input, true, false).is_err());
        assert!(Cursor::decode(&input, false, false).is_ok());
    }
    assert!(Cursor::decode(&anm(&[50, 0, 0]), false, false).is_err());
    assert!(Cursor::decode(&anm(&[16, 9, 0]), false, true).is_err());
    assert!(Cursor::decode(&anm(&[46, 0, 0, -1, 0]), false, true).is_err());
    assert!(Cursor::decode(&anm(&[46, 0, 0]), false, true).is_err());
}
