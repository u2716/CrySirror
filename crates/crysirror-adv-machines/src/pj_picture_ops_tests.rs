// SPDX-License-Identifier: MPL-2.0
use super::*;
fn script(words: &[u32]) -> Result<Script> {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    let mut names = b"PJADV_FL0001\x01\0\0\0next".to_vec();
    names.resize(48, 0);
    Script::new(code, vec![], names)
}
fn state() -> State {
    let mut s = State::default();
    s.pc = 32;
    for slot in 1..=3 {
        s.scene.set_sprite(slot, 2, 4);
        s.scene.sprites.get_mut(&slot).unwrap().size = Some([64, 64]);
        s.scene.pictures.insert(slot, "original.epa".to_owned());
    }
    s
}
fn layers(s: &State) -> Layers {
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    layers
}
#[test]
fn visibility_and_replacement_preserve_pose_mask_and_order() -> Result<()> {
    let mut s = state();
    let p = script(&[0x04000e03, 1, 0, 0x04001405, 1, 1, 12, 0, 0x04000e03, 1, 1])?;
    let sp = s.scene.sprites.get_mut(&1).unwrap();
    sp.animate([7, 9, 1000, 1000, 138], 0)?;
    sp.crop = Some([0, 0, 32, 32]);
    s.pj.transforms.insert(1, [8, 4, 90, 80]);
    s.pj.copy_order.insert(1, 22);
    p.step(&mut s)?;
    assert_eq!(layers(&s)[&100003]["visible"], false);
    assert!(matches!(p.step(&mut s)?,Output::Picture(1,name) if name=="next"));
    let sp = &s.scene.sprites[&1];
    assert!(sp.crop.is_none() && sp.size.is_none());
    assert_eq!(sp.pose, [7, 9, 1000, 1000, 138]);
    assert_eq!(s.pj.transforms[&1], [8, 4, 90, 80]);
    assert_eq!(s.pj.copy_order[&1], 22);
    assert!(s.pj.read_files.contains(&1));
    assert_eq!(value(&s, 0x40000000)?, 1);
    assert_eq!(layers(&s)[&100003]["visible"], false);
    p.step(&mut s)?;
    assert_ne!(layers(&s)[&100003]["visible"], false);
    Ok(())
}
#[test]
fn relative_move_stops_at_group_boundary() -> Result<()> {
    let mut s = state();
    let p = script(&[
        0x04001003, 1, 2, 0x04000f03, 1, 0xfffffff, 0x04000f03, 1, 99999,
    ])?;
    p.step(&mut s)?;
    let order = |s: &State, slot: u32| layers(s)[&(100002 + slot)]["order"][1].as_u64().unwrap();
    assert!(order(&s, 1) > order(&s, 2));
    p.step(&mut s)?;
    assert!(order(&s, 1) < order(&s, 2));
    p.step(&mut s)?;
    assert!(order(&s, 1) > order(&s, 2));
    assert_eq!(layers(&s)[&100003]["order"][0], 2);
    assert_eq!(layers(&s)[&100005]["order"][0], 3);
    Ok(())
}
#[test]
fn immediate_scroll_and_ripple_share_the_timeline_buffers() -> Result<()> {
    let p = script(&[
        0x04001204, 1, 16, 8, 0x04001306, 1, 4, 1, 2, 30, 0x04001306, 1, 0, 1, 0, 0,
    ])?;
    let mut s = state();
    p.step(&mut s)?;
    assert_eq!(
        layers(&s)[&100003]["uv"],
        json!([-0.25, -0.125, 0.75, 0.875])
    );
    p.step(&mut s)?;
    let l = layers(&s);
    let vertices = &l[&100003]["paint"]["frame"]["parts"][0]["vertices"];
    assert_eq!(vertices.as_array().unwrap().len(), 64 * 4);
    assert_ne!(vertices[0]["position"][0], vertices[4]["position"][0]);
    assert!(s.pj.channels.tick());
    assert_ne!(
        vertices[0]["position"][0],
        layers(&s)[&100003]["paint"]["frame"]["parts"][0]["vertices"][0]["position"][0]
    );
    p.step(&mut s)?;
    assert_eq!(layers(&s)[&100003]["paint"]["kind"], "image");
    Ok(())
}
#[test]
fn gated_filter_sheet_uses_real_crop_and_wait_ticks() -> Result<()> {
    let mut p = script(&[0x04000004, 1, 1, 0, 0x04000e03, 1, 1])?;
    p.layer_definition(
        "next",
        b"type=filter\nanime=filter.anm\nlayer=L_screen\nshow=0\nscale=250\nxsize=8\nysize=4",
    )?;
    let mut bytes = b"ANM1\x01\0\0\0\x30\0\0\0\0\0\0\0\0tile.epa".to_vec();
    bytes.resize(48, 0);
    for n in [
        27u32, 24, 0, 0, 0, 8, 4, 0, 0, 5, 34, 24, 0, 0, 0, 8, 4, 0, 4, 5, 33, 19,
    ] {
        bytes.extend(n.to_le_bytes());
    }
    let len = bytes.len() as u32;
    bytes[12..16].copy_from_slice(&len.to_le_bytes());
    assert!(Animation::parse(&bytes, [1, 1], false).is_err());
    p.anim_sheets.0.insert("filter.anm".to_owned(), bytes);
    let mut s = state();
    assert!(matches!(p.step(&mut s)?,Output::Picture(1,name) if name=="tile.epa"));
    assert!(s.pj.validate_sheet(1, [8, 4]).is_err());
    s.pj.validate_sheet(1, [8, 8])?;
    s.scene.pictures.insert(1, "tile.epa".to_owned());
    s.scene.sprites.get_mut(&1).unwrap().size = Some([8, 8]);
    for _ in 0..6 {
        assert!(!s.pj.tick_sheets(&mut s.scene));
    }
    p.step(&mut s)?;
    assert!(!s.pj.tick_sheets(&mut s.scene));
    assert!(s.pj.tick_sheets(&mut s.scene));
    assert!(!s.pj.tick_sheets(&mut s.scene));
    s.pj.picture_ops = serde_json::from_slice(&serde_json::to_vec(&s.pj.picture_ops)?)?;
    assert!(s.pj.tick_sheets(&mut s.scene));
    let l = layers(&s);
    assert_eq!(l[&100003]["uv"], json!([0., 0.5, 1., 1.]));
    assert_eq!(l[&100003]["blend"], "screen");
    assert_eq!(l[&100003]["transform"]["scale_x"], 2.5);
    assert!(s.pj.tick_sheets(&mut s.scene));
    assert!(!layers(&s).contains_key(&100003));
    assert!(!s.pj.planes.has(1));
    assert!(!s.pj.transforms.contains_key(&1));
    assert!(!s.pj.picture_ops.programs.contains_key(&1));
    assert!(!s.pj.tick_sheets(&mut s.scene));
    Ok(())
}

#[test]
fn replacing_a_released_picture_returns_zero_without_recording_a_read() -> Result<()> {
    let mut s = state();
    s.put(0x40000000, 99)?;
    let p = script(&[0x04001405, 4, 1, 12, 0])?;
    assert!(matches!(p.step(&mut s)?, Output::Continue));
    assert_eq!(value(&s, 0x40000000)?, 0);
    assert!(!s.pj.read_files.contains(&1));
    assert!(!s.scene.sprites.contains_key(&4));
    Ok(())
}

#[test]
fn picture_list_clear_and_negative_release_drop_all_transient_layers() -> Result<()> {
    for clear in [&[0x04000201][..], &[0x04000102, 0x0fffffff]] {
        let mut s = state();
        s.put(0x10000001, 72)?;
        s.pj.picture_ops.hidden.insert(1);
        s.pj.transforms.insert(2, [0, 0, 10, 100]);
        s.pj.alpha.insert(3, 30);
        script(clear)?.step(&mut s)?;
        assert!(s.scene.pictures.is_empty() && s.scene.sprites.is_empty());
        assert!(
            s.pj.picture_ops.hidden.is_empty()
                && s.pj.transforms.is_empty()
                && s.pj.alpha.is_empty()
        );
        assert_eq!(value(&s, 0x10000001)?, 72);
    }
    Ok(())
}

#[test]
fn placement_and_fractional_xyz_change_real_layer_transform() -> Result<()> {
    let mut p = script(&[
        0x04000403, 1, 114, 0x04000606, 1, 21, 40, 63, 2, 0x04000603, 1, 90,
    ])?;
    p.screen_size = [1280, 720];
    let mut s = state();
    p.step(&mut s)?;
    assert_eq!(s.scene.sprites[&1].pose[..2], [1138, 328]);
    p.step(&mut s)?;
    let l = layers(&s);
    let t = &l[&100003]["transform"];
    for (field, deg) in [("rotate_x", 10.5), ("rotate_y", 20.), ("rotate", 31.5)] {
        assert!((t[field].as_f64().unwrap().to_degrees() - deg).abs() < 0.0001);
    }
    p.step(&mut s)?;
    assert!(
        (layers(&s)[&100003]["transform"]["rotate"]
            .as_f64()
            .unwrap()
            .to_degrees()
            - 90.)
            .abs()
            < 0.0001
    );
    Ok(())
}

#[test]
fn copy_program_flag_preserves_independent_slots_and_relative_group() -> Result<()> {
    let mut s = state();
    let mut program = sheets::Programs::default();
    program.names[0] = Some("picture.anm".into());
    s.pj.picture_ops.programs.insert(1, program);
    s.pj.picture_ops.set_group(1, 30);
    let p = script(&[
        0x04001705, 2, 1, 5, 1, 0x04001705, 3, 1, 0x0ffffffe, 0, 0x04001705, 2, 99, 0, 1,
    ])?;
    p.step(&mut s)?;
    assert_eq!(value(&s, 0x40000000)?, 2);
    assert_eq!(s.pj.copy_order[&2], 35);
    assert_eq!(
        s.pj.picture_ops.programs[&2].names[0].as_deref(),
        Some("picture.anm")
    );
    p.step(&mut s)?;
    assert_eq!(s.pj.copy_order[&3], 28);
    assert!(!s.pj.picture_ops.programs.contains_key(&3));
    p.step(&mut s)?;
    assert_eq!(value(&s, 0x40000000)?, 0);
    assert_eq!(s.scene.pictures[&2], "original.epa");
    Ok(())
}

#[test]
fn picture_grid_uses_both_dispatches_and_interpolates_across_tile_boundary() -> Result<()> {
    let mut s = state();
    s.scene.sprites.get_mut(&1).unwrap().size = Some([512, 256]);
    let p = script(&[
        0x04000a0a, 1, 0, 0, 20, 0, 0, 0, 20, 0, 0xf000000a, 1, 0, 0, 8, 0, 0, 0, 8, 0,
    ])?;
    for w in [532, 540] {
        p.step(&mut s)?;
        let l = layers(&s);
        let layer = &l[&100003];
        assert_eq!(layer["rect"][2], w);
        let part = &layer["paint"]["frame"]["parts"][0];
        assert_eq!(
            part["vertices"][1]["position"][0].as_f64(),
            Some(f64::from(w / 2))
        );
        assert_eq!(part["vertices"][1]["uv"][0], 0.5);
        assert_eq!(part["indices"].as_array().unwrap().len(), 12);
    }
    Ok(())
}

#[test]
fn private_filter_preserves_alpha_source_and_other_layers() -> Result<()> {
    use crate::agf::Bitmap;
    let image = Bitmap {
        size: [2, 1],
        rgba: vec![255, 0, 0, 13, 0, 255, 0, 100].into(),
    };
    for (mode, expected) in [
        (9, [76, 76, 76, 13, 153, 153, 153, 100]),
        (1, [66, 58, 49, 13, 129, 114, 96, 100]),
        (0x00ff00, [0, 255, 0, 13, 0, 255, 0, 100]),
    ] {
        let p = script(&[0x04001803, 1, mode, 0x04001803, 43, mode])?;
        let mut s = state();
        let Output::GraphicTransfer(path, op) = p.step(&mut s)? else {
            panic!()
        };
        assert_eq!(path, "original.epa");
        op.finish(&mut s, image.clone())?;
        assert_eq!(value(&s, 0x40000000)?, 1);
        assert_eq!(&*s.pj.thumbnails.0[&1].rgba, &expected);
        assert_eq!(image.rgba[0], 255);
        assert_eq!(s.scene.pictures[&2], "original.epa");
        assert!(!s.scene.pictures.contains_key(&1));
        p.step(&mut s)?;
        assert_eq!(value(&s, 0x40000000)?, 0);
    }
    Ok(())
}
