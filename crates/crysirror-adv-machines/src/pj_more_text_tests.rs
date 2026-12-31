// SPDX-License-Identifier: MPL-2.0

#[test]
fn automatic_picture_survives_save_sizing_and_scripted_replacement() -> Result<()> {
    const RET: u32 = 0x40000000;
    let mut script = fixture(&[
        0x06000003, 2, 7, 0x06010003, 1, 8, 0x06000104, 0, 7, 3, 0x04000d04, RET, 77, 88,
        0x06000104, RET, 8, 0, 0x04000102, RET,
    ])?;
    script.layer_definition("new", b"type=normal\nsrc=next.epa\nxpos=32\ndrawgroup=29")?;
    let mut s = State::default();
    s.pc = 32;
    s.scene.set_sprite(0, 11, 12);
    s.pj.contexts.boundaries.push(1);
    s.returns.push(32);
    assert_eq!(s.pj.planes.window(41000, 11)? as u32, 0x80b00000);
    script.step(&mut s)?;
    script.step(&mut s)?;
    let output = script.step(&mut s)?;
    let id = value(&s, RET)?;
    assert_eq!(id as u32, 0x84500001); // (40 + 29) << 20, shared sequence
    let slot = s.pj.planes.slot(id);
    assert!(matches!(output,Output::Picture(k,ref name) if k==slot && name=="next.epa"));
    assert_eq!(s.scene.sprites[&0].pose[0], 11);
    assert_eq!(s.scene.sprites[&slot].pose[0], 32);
    s.scene.pictures.insert(slot, "next.epa".into());
    s.pj = serde_json::from_slice(&serde_json::to_vec(&s.pj)?)?;
    assert!(s.pj.planes.valid());
    assert_eq!(s.pj.planes.slot(id), slot);
    assert_eq!(s.pj.planes.group(slot), Some(29));
    assert_eq!(
        s.pj.planes.sized(slot, [64, 64], None, [1280, 720]),
        Some([0, 328])
    );
    let mut layers = s.scene.layers([1280, 720]);
    s.pj.decorate(&s.scene, &mut layers);
    assert_eq!(layers[&(100002 + slot as u32)]["order"][0], 65536 + 29);
    script.step(&mut s)?;
    assert_eq!(s.pj.transforms[&slot][3], 77);
    assert!(
        matches!(script.step(&mut s)?, Output::Picture(k,ref name) if k==slot && name=="old.epa")
    );
    assert_eq!(value(&s, RET)?, id);
    assert_eq!(s.pj.planes.group(slot), Some(5));
    assert!(!s.pj.transforms.contains_key(&slot));
    script.step(&mut s)?;
    assert_eq!(s.pj.planes.slot(id), id);
    assert!(!s.scene.sprites.contains_key(&slot));
    assert_eq!(s.pj.planes.window(41001, 11)? as u32, 0x80b00002);
    Ok(())
}

#[test]
fn automatic_picture_wraps_skips_live_handles_and_survives_plane_clear() -> Result<()> {
    let mut script = fixture(&[0x06000003, 2, 3, 0x06000104, 0, 3, 0, 0x06000104, 0, 3, 0])?;
    script.layer_definition("new", b"src=new.epa\ndrawgroup=0")?;
    let mut s = State::default();
    s.pc = 32;
    let collision = 0x80500000u32 as i32;
    let (prior, _) = s.pj.planes.insert(&s.scene, collision, false, 1)?;
    let mut encoded = serde_json::to_value(&s.pj.planes)?;
    encoded["next_handle"] = serde_json::json!(0xfffff);
    s.pj.planes = serde_json::from_value(encoded)?;
    script.step(&mut s)?;
    script.step(&mut s)?;
    let first = value(&s, 0x40000000)?;
    assert_eq!(first as u32, 0x805fffff);
    script.step(&mut s)?;
    let second = value(&s, 0x40000000)?;
    assert_eq!(second as u32, 0x80500001);
    assert_eq!(s.pj.planes.slot(collision), prior);
    s.pj.planes.presented(0);
    s.pj.planes.assign(&mut s.scene, 12, false, 1)?;
    assert!(!s.pj.planes.has(prior));
    for id in [first, second] {
        let slot = s.pj.planes.slot(id);
        assert!(s.pj.planes.is_picture(slot) && s.scene.sprites.contains_key(&slot));
    }
    assert!(s.pj.planes.valid());
    Ok(())
}

#[test]
fn automatic_picture_absent_alias_and_full_draw_list_do_not_consume_ids() -> Result<()> {
    let script = fixture(&[
        0x06000104, 0, 3, 0, 0x06000003, 1, 3, 0x06000104, 0, 3, 0, 0x06000104, 0, 3, 0,
    ])?;
    let mut s = State::default();
    s.pc = 32;
    for i in 1..=511 {
        s.scene.set_sprite(i, 0, 0);
    }
    s.put(0x40000000, 77)?;
    script.step(&mut s)?;
    assert_eq!(value(&s, 0x40000000)?, 77);
    script.step(&mut s)?;
    assert!(matches!(script.step(&mut s)?, Output::Continue));
    assert_eq!(value(&s, 0x40000000)?, 0);
    assert!(s.pj.read_files.is_empty());
    assert!(s.pj.planes.slots().is_empty());
    s.scene.remove(511);
    assert!(matches!(script.step(&mut s)?, Output::Picture(..)));
    assert_eq!(value(&s, 0x40000000)? as u32, 0x80500000);
    assert!(s.pj.read_files.contains(&1));
    Ok(())
}

#[test]
fn automatic_picture_released_handle_does_not_move_the_reused_slot() -> Result<()> {
    const OLD: u32 = 0x10000001;
    const RET: u32 = 0x40000000;
    const HOST: u32 = 0x10000002;
    let script = fixture(&[
        0x06000003, 1, 7, 0x06000104, 0, 7, 0, 0x02000103, OLD, RET, 0x04000102, OLD, 0x06000104,
        0, 7, 0, 0x04000304, RET, 31, 42, 0x04000304, OLD, 1, 2, 0x04000503, OLD, 1, 0x04000603,
        OLD, 90, 0x04000703, OLD, 33, 0x04000804, OLD, 7, 8, 0x04001504, OLD, 9, 10, 0x04001604,
        OLD, 1, 2, 0x04000304, HOST, 3, 4, 0x04001504, RET, 5, 6, 0x04000304, OLD, 7, 0x50000000,
    ])?;
    let mut s = State::default();
    s.pc = 32;
    for _ in 0..3 {
        script.step(&mut s)?;
    }
    let old = value(&s, OLD)?;
    let slot = s.pj.planes.slot(old);
    assert_eq!(old as u32, 0x80500000);
    s.put(HOST, slot)?;
    for _ in 0..3 {
        script.step(&mut s)?;
    }
    let new = value(&s, RET)?;
    assert_ne!(old, new);
    assert_eq!(slot, s.pj.planes.slot(new));
    assert_eq!(&s.scene.sprites[&slot].pose[..2], &[31, 42]);
    s.scene.dirty = false;
    let before = serde_json::to_vec(&s.scene)?;
    for _ in 0..8 {
        assert!(matches!(script.step(&mut s)?, Output::Continue));
        assert_eq!(value(&s, RET)?, new);
        assert_eq!(serde_json::to_vec(&s.scene)?, before);
        assert!(!s.scene.dirty && !s.pj.transforms.contains_key(&slot));
    }
    script.step(&mut s)?;
    assert_eq!(&s.scene.sprites[&slot].pose[..2], &[36, 48]);
    // A null handle lookup must not swallow malformed later operands.
    assert!(script.step(&mut s).is_err());
    Ok(())
}
