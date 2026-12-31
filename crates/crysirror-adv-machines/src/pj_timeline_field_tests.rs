// SPDX-License-Identifier: MPL-2.0
use super::*;

fn batch(ops: &[u32]) -> Result<(Script, State)> {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(ops.iter().flat_map(|n| n.to_le_bytes()));
    let mut files = b"PJADV_FL0001".to_vec();
    files.extend(1u32.to_le_bytes());
    files.extend(b"cue.wav");
    files.resize(48, 0);
    let p = Script::new(code, vec![], files)?;
    let mut s = State {
        pc: 32,
        ..Default::default()
    };
    while (s.pc as usize) < 32 + ops.len() * 4 {
        p.step(&mut s)?;
    }
    Ok((p, s))
}
fn field_batch(ops: &[u32]) -> Result<State> {
    let mut words = vec![
        0x04030210, 6, 1, 2, 3, 0, 0, 0, 10, 12, 20, 15, 30, 50, 60, 100,
    ];
    words.extend(ops);
    Ok(batch(&words)?.1)
}
fn advance(s: &mut State, dt: u32) -> Result<()> {
    s.pj.advance(&mut s.scene, dt)?;
    s.scene.delay = s.scene.delay.saturating_sub(dt);
    Ok(())
}
fn close(value: f32, expected: f32) {
    assert!(
        (value - expected).abs() < 1.0e-5,
        "{value} versus {expected}"
    );
}
#[test]
fn field_motion_uses_xyz_tenths_of_degrees_and_unclamped_alpha() -> Result<()> {
    let mut s = field_batch(&[
        0x04012006,
        0,
        6,
        20,
        0x0fff_fff6,
        4,
        0x04012106,
        1,
        6,
        1800,
        900,
        0x0fff_fc7c,
        0x04012204,
        2,
        6,
        200,
        0x04010103,
        100,
        1,
    ])?;
    assert!(s.scene.sprites.is_empty());
    advance(&mut s, 50)?;
    let plane = &s.pj.field.planes[&6];
    assert_eq!(plane.position, [11., -3., 5.]);
    close(plane.angles[0], std::f32::consts::FRAC_PI_2);
    close(plane.angles[1], std::f32::consts::FRAC_PI_4);
    close(plane.angles[2], -std::f32::consts::FRAC_PI_4);
    close(plane.alpha, 200. / 255.);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    advance(&mut s, 50)?;
    let plane = &s.pj.field.planes[&6];
    assert_eq!(plane.position, [21., -8., 7.]);
    close(plane.alpha, 300. / 255.);
    assert!(s.pj.sequences.is_empty());
    Ok(())
}
#[test]
fn field_timed_records_chain_additively_and_skip_completes_tail() -> Result<()> {
    let mut s = field_batch(&[
        0x04010b03, 0, 20, 0x04012007, 0, 6, 50, 0, 0, 50, 0x04012107, 0, 6, 900, 0, 0, 40,
        0x04012205, 0, 6, 100, 200, 0x04012006, 1, 6, 10, 0, 0, 0x04010103, 100, 0,
    ])?;
    advance(&mut s, 10)?;
    assert_eq!(s.pj.field.planes[&6].position, [2., 2., 3.]);
    advance(&mut s, 30)?;
    assert_eq!(s.pj.field.planes[&6].position, [25., 2., 3.]);
    advance(&mut s, 50)?;
    let plane = &s.pj.field.planes[&6];
    assert_eq!(plane.position, [60., 2., 3.]);
    close(plane.angles[0], std::f32::consts::FRAC_PI_4);
    close(plane.alpha, 100. / 255.);
    advance(&mut s, 10)?;
    let plane = &s.pj.field.planes[&6];
    assert_eq!(plane.position, [61., 2., 3.]);
    close(plane.angles[0], std::f32::consts::FRAC_PI_2);
    close(plane.alpha, 200. / 255.);
    Ok(())
}
#[test]
fn field_missing_handle_does_not_consume_time_or_an_auto_track() -> Result<()> {
    let mut s = field_batch(&[
        0x04012007,
        0,
        99,
        500,
        0,
        0,
        200,
        0x04012007,
        0x0fff_ffff,
        6,
        100,
        0,
        0,
        100,
        0x04010c02,
        0,
        0x04010102,
        100,
    ])?;
    assert!(s.pj.sequences.is_empty());
    advance(&mut s, 100)?;
    assert_eq!(s.pj.field.planes[&6].position, [1., 2., 3.]);
    Ok(())
}
#[test]
fn sound_key_plays_staged_effect_at_completion_once_even_after_snapshot() -> Result<()> {
    for prefix in [0x05050000, 0x05060000] {
        let (p, mut s) = batch(&[
            prefix | 4,
            1,
            1,
            6,
            0x04010b03,
            2,
            20,
            0x04018004,
            2,
            1,
            40,
            0x04010102,
            100,
        ])?;
        advance(&mut s, 59)?;
        assert!(p.timeline_sounds(&mut s.pj)?.is_empty());
        advance(&mut s, 1)?;
        let effects = p.timeline_sounds(&mut s.pj)?;
        assert!(matches!(effects.as_slice(),[Output::Pan(3,name,false,10000)] if name=="cue.wav"));
        assert_eq!(s.pj.effect_routes[&3], prefix == 0x05060000);
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        advance(&mut s, 40)?;
        assert!(p.timeline_sounds(&mut s.pj)?.is_empty());
    }
    Ok(())
}
#[test]
fn sound_key_resolves_current_clip_and_skips_an_unloaded_slot() -> Result<()> {
    let (p, mut s) = batch(&[
        0x05050004, 1, 1, 3, 0x04018004, 0, 1, 80, 0x05050102, 1, 0x04010102, 50,
    ])?;
    advance(&mut s, 50)?;
    assert!(p.timeline_sounds(&mut s.pj)?.is_empty());
    Ok(())
}
#[test]
fn saturated_auto_tracks_recycle_only_pure_pauses_and_reject_excess_keys() -> Result<()> {
    let mut ops = vec![];
    for id in 0..64 {
        if id == 7 {
            ops.extend([0x04010b03, id, 50]);
        } else {
            ops.extend([0x04012007, id, 6, 1, 0, 0, 100]);
        }
    }
    ops.extend([0x04012007, 0x0fff_ffff, 6, 10, 0, 0, 100]);
    ops.extend([0x04012007, 0x0fff_ffff, 6, 1000, 0, 0, 100]);
    for _ in 0..20 {
        ops.extend([0x04012007, 7, 6, 1, 0, 0, 5]);
    }
    ops.extend([0x04010102, 100]);
    let mut s = field_batch(&ops)?;
    assert_eq!(s.pj.sequences[&7].len(), 20);
    advance(&mut s, 100)?;
    // 63 other tracks, one recycled track with 19 appended keys.
    assert_eq!(s.pj.field.planes[&6].position, [93., 2., 3.]);
    Ok(())
}
