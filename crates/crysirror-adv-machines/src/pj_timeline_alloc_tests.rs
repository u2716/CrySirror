// SPDX-License-Identifier: MPL-2.0
use super::{tests::run, *};

const AUTO: u32 = 0x0fff_ffff;

#[test]
fn automatic_tracks_use_first_hole_and_combine_displacements() -> Result<()> {
    let words = [
        0x04010b03,
        0,
        100,
        0x04010205,
        AUTO,
        77,
        500,
        500,
        0x04010205,
        AUTO,
        1,
        40,
        0,
        0x04010206,
        64,
        1,
        0,
        80,
        100,
        0x04010504,
        0x0fff_fffe,
        1,
        0x0fff_ff80,
        0x04010604,
        AUTO,
        1,
        60,
        0x04010705,
        AUTO,
        1,
        180,
        100,
        0x04010103,
        100,
        0,
    ];
    let s = run(&words, 50)?;
    assert_eq!(
        s.pj.sequences.keys().copied().collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5]
    );
    assert_eq!(s.pj.sequences[&0][0].slot, -1);
    assert_eq!(s.pj.sequences[&1][0].movement.unwrap()[1], [80, 60]);
    assert_eq!(s.scene.sprites[&1].pose, [60, 100, 1000, 1000, 192]);
    assert_eq!(s.pj.transforms[&1], [0, 0, 90, 130]);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    s.scene.delay -= 50;
    s.pj.advance(&mut s.scene, 50)?;
    assert_eq!(s.scene.sprites[&1].pose, [80, 140, 1000, 1000, 128]);
    assert_eq!(s.pj.transforms[&1], [0, 0, 180, 160]);
    Ok(())
}

#[test]
fn early_style_profile_rejects_unsigned_ids_above_nineteen() -> Result<()> {
    let words = [
        0x04010205,
        19,
        1,
        20,
        0,
        0x04010206,
        AUTO,
        1,
        50,
        80,
        100,
        0x04010504,
        20,
        1,
        0x0fff_ff80,
        0x04010b03,
        AUTO,
        20,
        0x04010102,
        100,
    ];
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words.iter().flat_map(|n| n.to_le_bytes()));
    let end = code.len() as u32;
    // A later style record in the same scenario is enough to identify the ABI.
    code.extend(0x80030b14u32.to_le_bytes());
    code.resize(code.len() + 80, 0);
    let p = Script::new(code, vec![], vec![])?;
    let mut s = State {
        pc: 32,
        ..Default::default()
    };
    s.scene.set_sprite(1, 10, 20);
    while s.pc < end {
        p.step(&mut s)?;
    }
    assert_eq!(s.pj.sequences.len(), 1);
    assert!(s.pj.sequences.contains_key(&19));
    s.pj.advance(&mut s.scene, 50)?;
    assert_eq!(s.scene.sprites[&1].pose, [20, 20, 1000, 1000, 256]);
    Ok(())
}

#[test]
fn full_table_only_reclaims_pure_pauses_and_full_tracks_reject_appends() -> Result<()> {
    let mut words = vec![];
    for id in 0..64 {
        if id == 5 || id == 8 {
            words.extend([0x04010b03, id, 100]);
        } else {
            words.extend([0x04010206, id, 1, 0, 0, 50]);
        }
    }
    // Track five has a pause followed by a real key. Only eight is reclaimable.
    words.extend([
        0x04010605, 5, 1, 60, 100, 0x04010206, AUTO, 1, 100, 0, 100, 0x04010205, AUTO, 1, 1000, 0,
    ]);
    for _ in 0..20 {
        words.extend([0x04010206, 8, 1, 1, 0, 1]);
    }
    words.extend([0x04010103, 200, 1]);
    let s = run(&words, 50)?;
    assert_eq!(s.pj.sequences[&5].len(), 2);
    assert_eq!(s.pj.sequences[&8].len(), 20);
    assert_eq!(s.scene.sprites[&1].pose[..2], [90, 60]);
    let s = run(&words, 200)?;
    assert_eq!(s.scene.sprites[&1].pose[..2], [159, 60]);
    assert_eq!(s.pj.transforms[&1][3], 160);
    Ok(())
}

#[test]
fn replacements_clear_previous_kinds_and_zero_span_appends_use_batch_time() -> Result<()> {
    let words = [
        0x04010504,
        42,
        1,
        0x0fff_ff80,
        0x04010604,
        42,
        1,
        80,
        0x04010704,
        42,
        1,
        90,
        0x04010b03,
        2,
        20,
        0x04010206,
        2,
        1,
        100,
        0,
        0,
        0x04010206,
        2,
        1,
        60,
        20,
        1000,
        0x04010103,
        100,
        0,
    ];
    let s = run(&words, 50)?;
    assert_eq!(s.pj.sequences[&42].len(), 1);
    assert_eq!(s.pj.transforms[&1], [0, 0, 45, 100]);
    assert_eq!(s.scene.sprites[&1].pose, [90, 60, 1000, 1000, 256]);
    assert_eq!(run(&words, 100)?.scene.sprites[&1].pose[..2], [200, 80]);
    Ok(())
}

#[test]
fn random_wave_uses_crt_once_per_active_frame_and_preserves_counter() -> Result<()> {
    let words = [
        0x04011509, AUTO, 1, 20, 1000, 0, 180, AUTO, 1000, 0x04010103, 1000, 0,
    ];
    let mut s = run(&words, 250)?;
    assert_eq!(s.pj.random_state, Some((2745024, 1)));
    assert_eq!(s.scene.sprites[&1].pose[..2], [59, 59]);
    s.scene.delay -= 250;
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    s.pj.advance(&mut s.scene, 500)?;
    assert_eq!(s.pj.random_state, Some((3357800067, 1)));
    // sin(3pi/2) is negative on this frame.
    assert_eq!(s.scene.sprites[&1].pose[..2], [58, 52]);
    s.scene.delay -= 500;
    s.pj.advance(&mut s.scene, 250)?;
    assert_eq!(s.pj.random_state, Some((3357800067, 1)));
    assert_eq!(s.scene.sprites[&1].pose[..2], [40, 60]);
    Ok(())
}

#[test]
fn early_wave_truncates_relative_offset_before_adding_sprite_origin() -> Result<()> {
    // The last argument of Aneimo SF 0xadc is a bank-three reference.
    let words = [
        0x04010808u32,
        0,
        100,
        20,
        100,
        0,
        0,
        0x30000000,
        0x04010102,
        1000,
    ];
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words.iter().flat_map(|n| n.to_le_bytes()));
    code.extend(0x80030b14u32.to_le_bytes());
    code.resize(code.len() + 80, 0);
    let p = Script::new(code, vec![], vec![])?;
    let mut s = State {
        pc: 32,
        ..Default::default()
    };
    s.scene.set_sprite(100, 40, 60);
    p.step(&mut s)?;
    p.step(&mut s)?;
    s.pj.advance(&mut s.scene, 250)?;
    assert_eq!(s.scene.sprites[&100].pose[..2], [26, 60]);
    Ok(())
}
