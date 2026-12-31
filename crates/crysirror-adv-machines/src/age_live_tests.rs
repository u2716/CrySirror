// SPDX-License-Identifier: MPL-2.0
use super::*;

fn step(s: &mut State, words: &[u32]) -> Result<Output> {
    step_revision(s, b"SYS4450 ", words)
}

fn step_revision(s: &mut State, header: &[u8; 8], words: &[u32]) -> Result<Output> {
    let n = words.len() as u32;
    let mut bytes = header.to_vec();
    for w in [16, 4, 0, 4, 2, 0, 28, 0, n, 0, n, 0, n]
        .iter()
        .chain(words)
    {
        bytes.extend(w.to_le_bytes());
    }
    s.pc = 0;
    let result = Script::new(bytes)?.step(s)?;
    assert_eq!(s.pc, n);
    Ok(result)
}

fn cmd(s: &mut State, op: u32, args: &[i32]) -> Result<Output> {
    let mut words = vec![op];
    for &n in args {
        words.extend([0, n as u32]);
    }
    step(s, &words)
}

fn point(s: &State, id: u32, p: [f32; 3]) -> [f32; 3] {
    s.age.live.objects[&id].transform(p)
}

#[test]
fn live_title_sequence_consumes_overrides_once_and_keeps_pose_on_stop() -> Result<()> {
    let mut s = State::default();
    s.put(0xf8c46, 123)?;
    s.put(0xf8c47, 0)?;
    assert!(matches!(
        step(&mut s, &[0x341, 3, 0xf8c46, 3, 0xf8c47])?,
        Output::AgeLive(Load::Model {
            file: 123,
            slot: 0,
            cubism3: false
        })
    ));
    s.age.live.sample_clock(550, 16);
    cmd(&mut s, 0x352, &[0, 0, 0])?;
    cmd(&mut s, 0x352, &[0, 9, 300])?;
    assert!(matches!(
        cmd(&mut s, 0x34e, &[91, 0, 0, 1])?,
        Output::AgeLive(Load::Motion {
            file: 91,
            slot: 0,
            cubism3: false
        })
    ));
    cmd(&mut s, 0x344, &[0x14, 0])?;
    assert_eq!(s.age.live.objects[&0x14].slot, Some(0));
    assert!(s.age.animate_objects(8));
    assert!(!s.age.live.running());
    s.age.live.sample_clock(830, 8);
    cmd(&mut s, 0x34e, &[92, 1, 0, 1])?;
    cmd(&mut s, 0x34e, &[93, 0, 0, -1])?;
    let m = &s.age.live.slots[&0].motions;
    assert_eq!(m.len(), 3);
    assert!(m[0].looping && !m[0].second);
    assert_eq!((m[0].fade_in, m[0].fade_out), (Some(0), Some(300)));
    assert_eq!(m[1].start - m[0].start, 280);
    assert_eq!((m[1].fade_in, m[1].fade_out), (None, None));
    assert!(m[1].second && !m[1].looping && !m[2].looping);
    s.age
        .live
        .slots
        .get_mut(&0)
        .unwrap()
        .pose
        .insert("P".into(), 1.);
    cmd(&mut s, 0x350, &[0])?;
    assert!(s.age.live.slots[&0].motions.is_empty());
    assert_eq!(s.age.live.slots[&0].pose["P"], 1.);
    assert!(!s.age.animate_objects(20));
    Ok(())
}

#[test]
fn live_texture_tint_uses_same_number_object_and_only_loaded_textures() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x341, &[1, 2])?;
    assert!(matches!(
        cmd(&mut s, 0x345, &[11, 2, 3])?,
        Output::AgeLive(Load::Texture {
            file: 11,
            slot: 2,
            number: 3,
            cubism3: false
        })
    ));
    cmd(&mut s, 0x203, &[2, 0, 20, 0x4080ff])?;
    cmd(&mut s, 0x34f, &[2, -1])?;
    cmd(&mut s, 0x345, &[12, 2, 4])?;
    let textures = &s.age.live.slots[&2].textures;
    assert_eq!(textures[&3].rgb, [64. / 255., 128. / 255., 1.]);
    assert_eq!(textures[&4].rgb, [1.; 3]);
    s.strings.insert(3, "PART".into());
    step(&mut s, &[0x351, 0, 2, 5, 3, 0, 800])?;
    assert_eq!(s.age.live.slots[&2].parts["PART"], 1.);
    step(&mut s, &[0x351, 0, 2, 5, 3, 0, u32::MAX])?;
    assert_eq!(s.age.live.slots[&2].parts["PART"], 0.);
    cmd(&mut s, 0x341, &[1, 2])?;
    let fresh = &s.age.live.slots[&2];
    assert!(fresh.parts.is_empty() && fresh.textures.is_empty());
    Ok(())
}

#[test]
fn live_pivot_scale_rotation_translation_and_reset_are_independent() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x34a, &[7, 10, 10, 0])?;
    cmd(&mut s, 0x347, &[7, 200, 50, 100])?;
    cmd(&mut s, 0x348, &[7, 0, 0, 2, 90])?;
    s.floats.insert(8, 1.5f32.to_bits());
    step(&mut s, &[0x349, 0, 7, 4, 8, 1, 2.5f32.to_bits(), 0, 0])?;
    let result = Vec3::from(point(&s, 7, [12., 14., 0.]));
    assert!((result - Vec3::new(9.5, 16.5, 0.)).length() < 0.0001);
    cmd(&mut s, 0x346, &[7])?;
    assert_eq!(point(&s, 7, [12., 14., 0.]), [12., 14., 0.]);
    cmd(&mut s, 0x347, &[7, 200, 100, 100])?;
    assert_eq!(point(&s, 7, [12., 14., 0.]), [14., 14., 0.]);
    Ok(())
}

#[test]
fn live_battle_slide_waits_for_first_draw_delay_and_duration_only() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x341, &[47, 0])?;
    cmd(&mut s, 0x34d, &[11, 0, 100, 4, 8, 0])?;
    assert!(!s.age.live.objects[&11].pending());
    cmd(&mut s, 0x344, &[11, 0])?;
    cmd(&mut s, 0x349, &[11, -100, 20, 0])?;
    cmd(&mut s, 0x34d, &[11, 400, 500, 100, 60, 0])?;
    cmd(&mut s, 0x34e, &[12, 0, 0, 1])?;
    assert!(matches!(cmd(&mut s, 0x21c, &[])?, Output::Frame));
    assert!(s.age.waiting_effects());
    s.age.animate_objects(50);
    s.age.animate_objects(400);
    assert_eq!(point(&s, 11, [0.; 3]), [-100., 20., 0.]);
    s.age.animate_objects(250);
    assert_eq!(point(&s, 11, [0.; 3]), [0., 40., 0.]);
    assert!(s.age.waiting_effects());
    s.age.animate_objects(250);
    assert_eq!(point(&s, 11, [0.; 3]), [100., 60., 0.]);
    assert!(!s.age.waiting_effects());
    assert!(s.age.animate_objects(16));
    Ok(())
}

#[test]
fn live_rotates_on_interpolated_axis_and_detaches_only_from_wait() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x341, &[5, 0])?;
    cmd(&mut s, 0x344, &[2, 0])?;
    cmd(&mut s, 0x348, &[2, 0, 0, 1, 0])?;
    cmd(&mut s, 0x34b, &[2, 0, 200, 300, 100, 100])?;
    cmd(&mut s, 0x34c, &[2, 0, 200, 0, 1, 0, 180])?;
    cmd(&mut s, 0x242, &[2, 1])?;
    cmd(&mut s, 0x243, &[])?;
    assert!(!s.age.live.running());
    assert!(s.age.live.objects[&2].pending());
    s.age.animate_objects(0);
    s.age.animate_objects(100);
    let v = Vec3::from(point(&s, 2, [1., 0., 0.]));
    let r = std::f32::consts::SQRT_2;
    assert!((v - Vec3::new(0., r, -r)).length() < 0.0001);
    cmd(&mut s, 0x21d, &[2, 3])?;
    cmd(&mut s, 0x242, &[3, 0])?;
    assert!(s.age.live.running());
    cmd(&mut s, 0x243, &[])?;
    assert!(!s.age.live.objects[&3].pending());
    assert!(s.age.live.objects[&2].pending());
    cmd(&mut s, 0x1f7, &[2, 1])?;
    assert!(!s.age.live.objects.contains_key(&2));
    assert!(s.age.live.objects.contains_key(&3));
    cmd(&mut s, 0x1f6, &[])?;
    assert!(s.age.live.objects.is_empty());
    assert!(s.age.live.slots.contains_key(&0));
    Ok(())
}

#[test]
fn live_invalid_slots_are_not_aliased_and_release_does_not_unbind_handles() -> Result<()> {
    let mut s = State::default();
    assert!(cmd(&mut s, 0x341, &[2, 10]).is_err());
    assert!(cmd(&mut s, 0x345, &[4, 2, 0]).is_err());
    assert!(cmd(&mut s, 0x34e, &[4, 0, -1, 0]).is_err());
    assert!(cmd(&mut s, 0x352, &[1, 0, 20]).is_err());
    cmd(&mut s, 0x341, &[3, 2])?;
    assert!(cmd(&mut s, 0x345, &[4, 2, 10]).is_err());
    cmd(&mut s, 0x344, &[8, 2])?;
    cmd(&mut s, 0x342, &[2])?;
    assert_eq!(s.age.live.objects[&8].slot, Some(2));
    assert!(s.age.live.slots.is_empty());
    cmd(&mut s, 0x341, &[4, 2])?;
    cmd(&mut s, 0x341, &[6, 9])?;
    cmd(&mut s, 0x343, &[])?;
    assert!(s.age.live.slots.is_empty());
    assert!(s.age.live.valid());
    Ok(())
}

#[test]
fn live_motion_pointer_and_rebased_clock_survive_vm_snapshot() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x341, &[10, 2])?;
    cmd(&mut s, 0x344, &[14, 2])?;
    s.put(LOCAL, 91)?;
    s.put(LOCAL + 1, 2)?;
    s.age.refs.insert(0, (9, 0));
    s.age.live.sample_clock(2000, 16);
    assert!(matches!(
        step(&mut s, &[0x34e, 12, 0, 0, 0, 9, 1, 0, 1])?,
        Output::AgeLive(Load::Motion {
            file: 91,
            slot: 2,
            cubism3: false
        })
    ));
    s.age.live.sample_clock(2123, 8);
    cmd(&mut s, 0x34d, &[14, 0, 500, 500, 0, 0])?;
    s.age.animate_objects(0);
    s.age.animate_objects(150);
    assert!((point(&s, 14, [0.; 3])[0] - 150.).abs() < 0.0001);
    s.age.live = serde_json::from_slice(&serde_json::to_vec(&s.age.live)?)?;
    s.age.live.sample_clock(490000, 12);
    assert_eq!(s.age.live.now - s.age.live.slots[&2].motions[0].start, 135);
    cmd(&mut s, 0x244, &[])?;
    s.age.animate_objects(16);
    assert_eq!(point(&s, 14, [0.; 3]), [0.; 3]);
    s.age.animate_objects(250);
    assert!((point(&s, 14, [0.; 3])[0] - 250.).abs() < 0.0001);
    s.age.live.force(2);
    assert!(s.age.live.running());
    s.age.live.force(0);
    assert_eq!(point(&s, 14, [0.; 3]), [500., 0., 0.]);
    Ok(())
}

fn moc3(s: &mut State, op: u32, args: &[i32]) -> Result<Output> {
    let mut words = vec![op];
    words.extend(args.iter().flat_map(|&n| [0, n as u32]));
    step_revision(s, b"SYS4485 ", &words)
}

#[test]
fn live_moc3_ignored_rotations_skip_invalid_references_but_consume_the_full_instruction()
-> Result<()> {
    let mut s = State::default();
    for (op, count) in [(0x348, 5), (0x34c, 7)] {
        let mut words = vec![op];
        words.extend([12, 0].repeat(count));
        assert!(matches!(
            step_revision(&mut s, b"SYS4485 ", &words)?,
            Output::Continue
        ));
        assert!(s.age.live.objects.is_empty());
        assert!(step(&mut s, &words).is_err());
        words.pop();
        assert!(step_revision(&mut s, b"SYS4485 ", &words).is_err());
    }
    Ok(())
}

#[test]
fn live_moc3_motion_templates_keep_overrides_and_capture_outgoing_fade() -> Result<()> {
    let mut s = State::default();
    assert!(matches!(
        moc3(&mut s, 0x341, &[130, 3])?,
        Output::AgeLive(Load::Model {
            file: 130,
            slot: 3,
            cubism3: true
        })
    ));
    assert!(matches!(
        moc3(&mut s, 0x34e, &[131, 0, 3, -1])?,
        Output::AgeLive(Load::Motion {
            file: 131,
            slot: 3,
            cubism3: true
        })
    ));
    let a = s.age.live.slots[&3].motions[0];
    assert!(a.looping);
    assert_eq!((a.fade_in, a.fade_out), (Some(0), Some(0)));
    moc3(&mut s, 0x352, &[3, 0, 300])?;
    moc3(&mut s, 0x352, &[3, 1, 900])?;
    moc3(&mut s, 0x34e, &[132, 2, 3, 1])?;
    moc3(&mut s, 0x352, &[3, 7, 0])?;
    moc3(&mut s, 0x352, &[3, 0, -1])?;
    let slot = &s.age.live.slots[&3];
    assert_eq!(slot.which, 2);
    assert!(slot.motions[1].second && !slot.motions[1].looping);
    assert_eq!(slot.motions[0].requested_fade, Some(true));
    for m in slot.motions.iter().chain(slot.held.iter().flatten()) {
        assert_eq!((m.fade_in, m.fade_out), (Some(300), Some(0)));
    }
    // A newly assigned B supersedes the old B's shared motion object.
    moc3(&mut s, 0x34e, &[133, 1, 3, 1])?;
    moc3(&mut s, 0x352, &[3, 0, 200])?;
    let slot = &s.age.live.slots[&3];
    assert_eq!(slot.which, 1);
    assert_eq!(slot.motions[1].fade_in, Some(300));
    assert_eq!(slot.motions[2].fade_in, Some(200));
    assert_eq!(slot.held[0].unwrap().fade_in, Some(200));
    assert_eq!(slot.held[1].unwrap().file, 133);
    moc3(&mut s, 0x350, &[3])?;
    let slot = &s.age.live.slots[&3];
    assert!(slot.motions.is_empty());
    assert_eq!(slot.which, 0);
    assert_eq!(slot.held[0].unwrap().file, 131);
    Ok(())
}

#[test]
fn live_moc3_texture_failure_continues_and_drops_unrestorable_binding() -> Result<()> {
    let mut s = State::default();
    assert!(matches!(
        moc3(&mut s, 0x345, &[11, 0, 3])?,
        Output::Continue
    ));
    for (op, args) in [(0x34f, &[1, -1][..]), (0x350, &[1]), (0x352, &[1, 0, 10])] {
        assert!(matches!(moc3(&mut s, op, args)?, Output::Continue));
    }
    s.strings.insert(2, "Body".into());
    step_revision(&mut s, b"SYS4485 ", &[0x351, 0, 1, 5, 2, 0, 255])?;
    assert!(s.age.live.slots.is_empty());
    assert!(moc3(&mut s, 0x34e, &[7, 0, 1, 1]).is_err());
    moc3(&mut s, 0x341, &[10, 0])?;
    step_revision(&mut s, b"SYS4485 ", &[0x351, 0, 0, 5, 2, 0, 128])?;
    assert_eq!(s.age.live.slots[&0].parts["Body"], 128. / 255.);
    assert!(matches!(
        moc3(&mut s, 0x345, &[11, 0, 10])?,
        Output::Continue
    ));
    moc3(&mut s, 0x34f, &[0, 0xff4000])?;
    let Output::AgeLive(first) = moc3(&mut s, 0x345, &[11, 0, 2])? else {
        panic!()
    };
    assert_eq!(
        first,
        Load::Texture {
            file: 11,
            slot: 0,
            number: 2,
            cubism3: true
        }
    );
    assert!(s.age.live.slots[&0].textures.is_empty());
    s.age.live.texture_result(first, true);
    let slot = &s.age.live.slots[&0];
    assert_eq!(slot.rgb, [1., 64. / 255., 0.]);
    assert_eq!(slot.textures[&2].rgb, [1.; 3]);
    let Output::AgeLive(other) = moc3(&mut s, 0x345, &[12, 0, 2])? else {
        panic!()
    };
    s.age.live.texture_result(other, false);
    assert_eq!(s.age.live.slots[&0].textures[&2].file, 11);
    s.age.live.texture_result(first, false);
    assert!(s.age.live.slots[&0].textures.is_empty());
    Ok(())
}

#[test]
fn live_moc3_release_count_is_per_manager_draw_and_reuse_is_independent() -> Result<()> {
    let mut s = State::default();
    for slot in 0..2 {
        moc3(&mut s, 0x341, &[20 + slot, slot])?;
        moc3(&mut s, 0x344, &[120200 + slot, slot])?;
        moc3(&mut s, 0x34e, &[30 + slot, 0, slot, 1])?;
    }
    moc3(&mut s, 0x34d, &[120200, 100, 600, 200, 20, 0])?;
    assert!(s.age.live.running());
    moc3(&mut s, 0x342, &[0])?;
    assert!(!s.age.live.running());
    s.age.animate_objects(1000);
    assert_eq!(s.age.live.slots[&0].release, 2);
    s.age.live.tick_releases();
    assert_eq!(s.age.live.slots[&0].release, 1);
    s.age.live.tick_releases();
    assert!(!s.age.live.slots.contains_key(&0));
    assert_eq!(s.age.live.objects[&120200].slot, Some(0));
    moc3(&mut s, 0x343, &[])?;
    let old = s.age.live.slots[&1].serial;
    moc3(&mut s, 0x341, &[21, 1])?;
    s.age.live.tick_releases();
    s.age.live.tick_releases();
    assert_ne!(s.age.live.slots[&1].serial, old);
    assert_eq!(s.age.live.slots[&1].release, 0);
    assert!(s.age.live.valid());
    Ok(())
}

#[test]
fn live_moc3_battle_slide_has_y_up_translation_and_independent_effect_wait() -> Result<()> {
    let mut s = State::default();
    s.put(0xeff5d, 73)?;
    s.put(0xeff5e, 3)?;
    step_revision(&mut s, b"SYS4485 ", &[0x341, 3, 0xeff5d, 3, 0xeff5e])?;
    moc3(&mut s, 0x352, &[3, 0, 0])?;
    moc3(&mut s, 0x34e, &[74, 0, 3, 1])?;
    moc3(&mut s, 0x344, &[120200, 3])?;
    moc3(&mut s, 0x349, &[120200, -100, -10, 0])?;
    moc3(&mut s, 0x34d, &[120200, 100, 600, 100, 30, 0])?;
    moc3(&mut s, 0x21c, &[])?;
    s.age.animate_objects(0);
    s.age.animate_objects(100);
    assert_eq!(point(&s, 120200, [0.; 3]), [-100., -10., 0.]);
    s.age.animate_objects(300);
    assert!((point(&s, 120200, [0.; 3])[1] - 10.).abs() < 0.0001);
    assert!(s.age.waiting_effects());
    s.age.animate_objects(300);
    assert_eq!(point(&s, 120200, [0.; 3]), [100., 30., 0.]);
    assert!(!s.age.waiting_effects());
    assert!(s.age.animate_objects(1));
    Ok(())
}
