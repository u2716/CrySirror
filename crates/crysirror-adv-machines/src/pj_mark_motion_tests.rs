// SPDX-License-Identifier: MPL-2.0
use super::*;
use serde_json::json;

fn encode(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|n| n.to_le_bytes()).collect()
}
fn bound(words: &[u32]) -> Result<Mark> {
    let data = [
        b"ANM1".to_vec(),
        encode(&[0, 16, 16 + words.len() as u32 * 4]),
        encode(words),
    ]
    .concat();
    let mut mark = Mark::read_bound(
        &data,
        [30, 20],
        Atlas::parse(Some("wait.epa"), Some("0,0,8,10"), Some("4,5"))?,
    )?;
    mark.images()[0].1 = [32, 32];
    Ok(mark)
}
fn frame(m: &Mark) -> serde_json::Value {
    let mut layers = Layers::new();
    m.draw(&mut layers);
    layers.remove(&159999).unwrap()
}

#[test]
fn pj_mark_byte_branches_resolve_to_real_ops_only() {
    // skip 26 at byte 8, then branch back there from byte 32.
    let mut m = bound(&[2, 20, 26, 8, 0, 26, 16, 0, 2, 8]).unwrap();
    assert!(m.valid());
    assert!(!m.tick(17));
    assert!(m.tick(17));
    assert_eq!(frame(&m)["uv"][0], 0.5);
    let mut m: Mark = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
    assert!(!m.tick(17));
    assert!(m.tick(17));
    assert_eq!(frame(&m)["uv"][0], 0.25);
    for bad in [1, 4, 8, 16, 20, u32::MAX] {
        assert!(bound(&[26, 8, 0, 2, bad]).is_err());
    }
    let mut spin = bound(&[2, 0]).unwrap();
    assert!(!spin.tick(17));
    assert_eq!(spin.next, 1);
    spin.code[1] = Step::Jump(0);
    assert!(!spin.valid());
}

#[test]
fn pj_mark_probability_uses_shared_stream_and_strict_comparison() {
    // First CRT sample 41, clock low word 7, counter 1.
    for (threshold, expected) in [(49, 0.25), (50, 0.5)] {
        let mut m = bound(&[4, threshold, 24, 26, 8, 0, 26, 16, 0, 0]).unwrap();
        let mut rng = (1, 1);
        assert!(!m.tick_with_rng(17, &mut rng, 65543));
        assert_eq!(rng, (2745024, 2));
        assert!(m.tick_with_rng(17, &mut rng, 65560));
        assert_eq!(frame(&m)["uv"][0], expected);
        assert_eq!(rng, (2745024, 2));
    }
}

#[test]
fn pj_mark_tweens_move_fade_and_project_the_original_atlas() {
    let mut m = bound(&[
        7,
        6,
        (-4i32) as u32,
        34,
        48,
        3,
        6,
        2,
        17,
        12,
        (-101i32) as u32,
        34,
        25,
        180,
        0,
        90,
        17,
        0,
    ])
    .unwrap();
    let base = frame(&m);
    assert!(m.valid());
    assert!(m.tick(17));
    assert_eq!(frame(&m)["rect"][0], 33.);
    assert_eq!(frame(&m)["rect"][1], 18.);
    let mut m: Mark = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
    m.tick(17);
    assert_eq!(frame(&m)["rect"][0], 36.);
    m.tick(17);
    assert_eq!(frame(&m)["rect"][0], 37.5);
    assert_eq!(frame(&m)["rect"][1], 19.);
    m.tick(17);
    assert_eq!(frame(&m)["paint"]["tint"], json!([255, 255, 255, 205]));
    m.tick(17);
    assert_eq!(frame(&m)["paint"]["tint"][3], 154);
    m.tick(17);
    let l = frame(&m);
    assert_eq!(l["paint"]["kind"], "projected_mesh");
    let part = &l["paint"]["frame"]["parts"][0];
    assert_eq!(part["texture"], "wait.epa");
    assert_eq!(part["vertices"][3]["uv"][0], 0.25);
    let vertex = &part["vertices"][0];
    assert!((vertex["color"][3].as_f64().unwrap() - 154. / 255.).abs() < 0.0001);
    assert!(
        (l["rect"][0].as_f64().unwrap() + vertex["position"][0].as_f64().unwrap() - 36.5).abs()
            < 0.0001
    );
    assert!(
        (l["rect"][1].as_f64().unwrap() + vertex["position"][1].as_f64().unwrap() - 20.).abs()
            < 0.0001
    );
    m.reset();
    assert_eq!(base, frame(&m));
}

#[test]
fn pj_mark_blit_starts_delay_without_an_extra_frame() {
    let words = [24, 0, 0, 0, 8, 8, 0, 0, 5, 34, 6, 0, 0, 0, 8, 8, 8, 0, 0];
    let mut bytes = b"ANM1".to_vec();
    bytes.extend(encode(&[1, 48, 48 + 4 * words.len() as u32]));
    bytes.extend_from_slice(b"\0tick.epa");
    bytes.resize(48, 0);
    bytes.extend(encode(&words));
    let mut m = Mark::read(&bytes, [0, 0]).unwrap();
    m.images()[0].1 = [16, 8];
    assert!(m.valid());
    assert!(m.tick(17));
    assert_eq!(m.wait_ms, 34);
    assert!(!m.tick(33));
    assert_eq!(frame(&m)["uv"][0], 0.);
    assert!(m.tick(1));
    assert_eq!(frame(&m)["uv"][0], 0.5);
}

#[test]
fn pj_mark_native_cursor_only_aliases_keep_operand_alignment() {
    let mut m = bound(&[18, 0xffff_ffff, 20, 21, 26, 8, 0, 0]).unwrap();
    for _ in 0..3 {
        assert!(!m.tick(17));
    }
    assert!(m.tick(17));
    assert_eq!(frame(&m)["uv"][0], 0.25);
    assert!(bound(&[18]).is_err());
    assert!(bound(&[7, 0, 0]).is_err());
    assert!(bound(&[48, 0, 0, 1]).is_err());
    assert!(bound(&[12, 1, u32::MAX]).is_err());
    assert!(bound(&[99]).is_err());
}

fn check_xy(m: &Mark, expected: [f64; 2]) {
    let image = frame(m);
    for i in 0..2 {
        let actual = image["rect"][i].as_f64().unwrap();
        assert!(
            (actual - expected[i]).abs() < 0.0002,
            "position {actual} != {}",
            expected[i]
        );
    }
}
fn check_scale(m: &Mark, x: f64, y: f64) {
    let image = frame(m);
    for (k, v) in [("scale_x", x), ("scale_y", y)] {
        let actual = image["transform"][k].as_f64().unwrap();
        assert!((actual - v).abs() < 0.0002, "{k}: {actual} != {v}");
    }
}

#[test]
fn pj_mark_acceleration_uses_a_17ms_tick_and_exact_authored_endpoint() {
    let mut m = bound(&[13, 1000, 0, 0, 2000, 40, 31, 20, 4, 0, 0, 34, 0]).unwrap();
    m.tick(50); // 17 ms, independent of the player's dt
    check_xy(&m, [47., 20.289]);
    m.tick(1);
    check_xy(&m, [70., 21.6]);
    m.tick(1);
    check_xy(&m, [75., 22.6]);
    m.tick(1);
    check_xy(&m, [90., 25.6]);
    assert!(bound(&[31, 100, 100, 1, 2, 0]).is_err());
}

#[test]
fn pj_mark_curve_controls_are_relative_to_start_and_snapshot_resumes_in_place() {
    let mut m = bound(&[36, 8, 0, 4, 8, 34, 37, 8, 0, 0, 8, 8, 8, 34, 0]).unwrap();
    assert!(m.valid());
    m.tick(17);
    check_xy(&m, [34., 24.]);
    m.tick(17);
    check_xy(&m, [38., 20.]);
    m.tick(17);
    check_xy(&m, [42., 26.]);
    let mut restored: Mark = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
    assert!(restored.valid());
    restored.tick(17);
    check_xy(&restored, [46., 20.]);
    restored.reset();
    check_xy(&restored, [30., 20.]);
}

#[test]
fn pj_mark_orbit_and_endpoint_track_have_distinct_final_positions() {
    let mut m = bound(&[14, 10, 0, 180, 34, 32, 10, 0, (-20i32) as u32, 0, 1, 34, 0]).unwrap();
    m.tick(17);
    check_xy(&m, [40., 30.]);
    m.tick(17);
    check_xy(&m, [50., 20.]);
    m.tick(17);
    check_xy(&m, [60., 10.]);
    m.tick(17);
    check_xy(&m, [30., 20.]);
    assert!(bound(&[32, 0, 0, 10, 20, 1, 34]).is_err());
}

#[test]
fn pj_mark_shake_restores_origin_and_only_random_direction_advances_crt() {
    let mut m = bound(&[
        30,
        10,
        1000,
        0,
        90,
        0,
        34,
        30,
        10,
        1000,
        0,
        0,
        u32::MAX,
        34,
        0,
    ])
    .unwrap();
    let mut rng = (1, 7);
    m.tick_with_rng(17, &mut rng, 0);
    check_xy(&m, [30., 20. - 10. * (0.034 * std::f64::consts::PI).sin()]);
    assert_eq!(rng, (1, 7));
    m.tick_with_rng(17, &mut rng, 0);
    check_xy(&m, [30., 20.]);
    m.tick_with_rng(17, &mut rng, 0);
    assert!(frame(&m)["rect"][0].as_f64().unwrap() > 31.);
    assert_eq!(rng, (2745024, 7));
    m.tick_with_rng(17, &mut rng, 0);
    check_xy(&m, [30., 20.]);
    assert_eq!(rng, (2745024, 7));
}

#[test]
fn pj_mark_mode_one_scale_tracks_preserve_axes_pivot_and_zero_divisor() {
    let mut m = bound(&[
        8,
        20,
        34,
        34,
        10,
        0,
        17,
        35,
        (-40i32) as u32,
        2,
        17,
        39,
        20,
        40,
        2,
        17,
        33,
        20,
        2,
        34,
        0,
    ])
    .unwrap();
    m.tick(17);
    check_scale(&m, 1.1, 1.1);
    m.tick(17);
    check_scale(&m, 1.2, 1.2);
    m.tick(17);
    check_scale(&m, 1.3, 1.2);
    m.tick(17);
    check_scale(&m, 1.3, 1.);
    m.tick(17);
    check_scale(&m, 1.4, 1.2);
    m.tick(17);
    let intermediate = ((140f64.powi(2) + 150f64.powi(2)) * 0.5).sqrt() / 100.;
    check_scale(&m, 1.4 + intermediate, 1.2 + intermediate);
    m.tick(17);
    check_scale(&m, 1.5, 1.3);
    assert_eq!(frame(&m)["transform"]["pivot_y"], 5.);
    m.reset();
    check_scale(&m, 1., 1.);
}

#[test]
fn pj_mark_tint_clips_only_when_drawing_and_survives_rotation() {
    let mut m = bound(&[
        38,
        (-300i32) as u32,
        (-20i32) as u32,
        10,
        34,
        38,
        50,
        20,
        (-15i32) as u32,
        17,
        25,
        180,
        0,
        0,
        17,
        0,
    ])
    .unwrap();
    m.tick(17);
    assert_eq!(frame(&m)["paint"]["tint"], json!([105, 245, 255, 255]));
    m.tick(17);
    assert_eq!(frame(&m)["paint"]["tint"], json!([0, 235, 255, 255]));
    m.tick(17);
    assert_eq!(frame(&m)["paint"]["tint"], json!([5, 255, 250, 255]));
    m.tick(17);
    let l = frame(&m);
    let rgb = &l["paint"]["frame"]["parts"][0]["vertices"][0]["color"];
    assert_eq!(rgb[0], crysirror_image::color::srgb8_to_linear(5));
    assert_eq!(rgb[1], 1.);
    assert_eq!(rgb[2], crysirror_image::color::srgb8_to_linear(250));
}

#[test]
fn pj_mark_bound_wait_visible_and_immediate_advance() {
    let mut m = bound(&[27, 47, 26, 8, 0, 23, 0, 27, 26, 16, 0, 0]).unwrap();
    assert!(m.tick(17));
    assert_eq!(frame(&m)["uv"][0], 0.25);
    assert!(m.tick(17));
    let pc = m.next;
    for _ in 0..3 {
        assert!(!m.tick(17));
        assert_eq!(pc, m.next);
    }
    let mut layers = Layers::new();
    m.draw(&mut layers);
    assert!(layers.is_empty());
    for op in [8, 13, 14, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39] {
        assert!(bound(&[op, 1]).is_err());
    }
}

#[test]
fn pj_mark_clip_changes_visible_rect_and_uv_without_moving_the_pivot() {
    let mut m = bound(&[45, 4, 2, (-2i32) as u32, 0, 34, 45, 2, 0, 0, 0, 17, 0]).unwrap();
    let original = frame(&m);
    m.tick(17);
    let l = frame(&m);
    assert_eq!(l["rect"], json!([32, 21, 5, 9]));
    assert_eq!(l["uv"], json!([0.0625, 0.03125, 0.21875, 0.3125]));
    assert_eq!(l["transform"]["pivot_x"], 2.);
    assert_eq!(l["transform"]["pivot_y"], 4.);
    m.tick(17);
    assert_eq!(frame(&m)["rect"], json!([34, 22, 2, 8]));
    m.tick(17);
    let mut layers = Layers::new();
    m.draw(&mut layers);
    assert!(layers.is_empty());
    m.reset();
    assert_eq!(original, frame(&m));
    assert!(bound(&[45, 0, 0, 0, 0]).is_err());
}

#[test]
fn pj_mark_clock_barrier_survives_snapshot_and_repeated_same_tick() {
    let mut m = bound(&[44, 26, 8, 0, 0]).unwrap();
    let mut rng = (1, 1);
    assert!(!m.tick_with_rng(17, &mut rng, 34));
    let mut m: Mark = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
    assert!(!m.tick_with_rng(0, &mut rng, 34));
    assert_eq!(m.next, 1);
    assert!(!m.tick_with_rng(17, &mut rng, 51));
    assert_eq!(m.next, 2);
    assert!(m.tick_with_rng(17, &mut rng, 68));
    assert_eq!(frame(&m)["uv"][0], 0.25);
}

#[test]
fn pj_mark_children_share_sprite_but_not_tween_clocks() {
    // Parent at byte 0 and child at byte 36 each shift the same sprite.
    let mut m = bound(&[29, 36, 7, 12, 0, 51, 5, 85, 0, 7, 0, 6, 34, 0]).unwrap();
    let initial = frame(&m);
    m.tick(17);
    check_xy(&m, [34., 23.]);
    let mut m: Mark = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
    assert!(m.valid());
    m.tick(17);
    check_xy(&m, [38., 26.]);
    m.tick(17);
    check_xy(&m, [42., 26.]);
    m.tick(17);
    check_xy(&m, [42., 26.]);
    m.reset();
    assert_eq!(initial, frame(&m));
}

#[test]
fn pj_mark_child_restart_uses_child_entry_and_parent_yields_once() {
    // The child changes the UV tile immediately. The parent's 26 waits a
    // tick. A subsequent 3 restarts at byte 32, not parent byte 0.
    let mut m = bound(&[10, 32, 26, 8, 0, 5, 170, 0, 26, 16, 0, 3]).unwrap();
    m.tick(17);
    assert_eq!(frame(&m)["uv"][0], 0.5);
    m.tick(17);
    assert_eq!(frame(&m)["uv"][0], 0.25);
    m.tick(17);
    assert_eq!(frame(&m)["uv"][0], 0.5);
    assert_eq!(m.wait_ms, 9);
    assert!(bound(&[10, 4, 0]).is_err());
    assert!(bound(&[29, 12, 0]).is_err());
}

#[test]
fn pj_mark_child_legacy_slot_is_activated_on_the_next_pass() {
    // 24 draws without yielding. 10 yields after reserving a child slot.
    let words = [
        24, 0, 0, 0, 8, 8, 0, 0, 10, 52, 5, 100, 0, 6, 0, 0, 0, 8, 8, 8, 0, 0,
    ];
    let mut bytes = b"ANM1".to_vec();
    bytes.extend(encode(&[1, 48, 48 + 4 * words.len() as u32]));
    bytes.extend_from_slice(b"\0tick.epa");
    bytes.resize(48, 0);
    bytes.extend(encode(&words));
    let mut m = Mark::read(&bytes, [0, 0]).unwrap();
    m.images()[0].1 = [16, 8];
    assert!(m.valid());
    m.tick(17);
    assert_eq!(frame(&m)["uv"][0], 0.);
    m.tick(17);
    assert_eq!(frame(&m)["uv"][0], 0.5);
    m.tick(17);
    assert_eq!(frame(&m)["uv"][0], 0.5);
    assert_eq!(m.wait_ms, 83);
}

#[test]
fn pj_mark_child_spawn_loop_returns_an_error_without_recursive_execution() {
    let mut m = bound(&[10, 0, 0]).unwrap();
    assert!(m.advance_checked(17, &mut (1, 1), 17).is_err());
    m.reset();
    assert!(m.valid());
}

#[test]
fn pj_mark_child_owns_cursor_after_parent_finishes_bound_sheet() {
    let mut m = bound(&[29, 12, 0, 7, 6, 4, 34, 0]).unwrap();
    m.tick(17);
    check_xy(&m, [33., 22.]);
    m.tick(17);
    check_xy(&m, [36., 24.]);
    m.tick(17);
    check_xy(&m, [36., 24.]);
    m.reset();
    check_xy(&m, [30., 20.]);
}

#[test]
fn ripple_uses_integer_speed_deltas_and_survives_a_snapshot() -> Result<()> {
    let mut m = bound(&[43, 6, 1, 4, 5, 34, 0])?;
    assert!(m.tick(17));
    let a = m.bound.as_ref().unwrap();
    assert_eq!(a.ripple, [3., 0.125, 2.]);
    let image = frame(&m);
    let mesh = &image["paint"]["frame"]["parts"][0];
    assert_eq!(mesh["vertices"].as_array().unwrap().len(), 40);
    assert_eq!(mesh["texture"], "wait.epa");
    assert_eq!(mesh["vertices"][0]["uv"], json!([0.0, 0.0]));
    assert!(
        mesh["vertices"][4]["position"][0].as_f64().unwrap()
            > mesh["vertices"][0]["position"][0].as_f64().unwrap()
    );
    let mut copy: Mark = serde_json::from_slice(&serde_json::to_vec(&m)?)?;
    for anim in [&mut m, &mut copy] {
        assert!(anim.tick(17));
        assert_eq!(anim.bound.as_ref().unwrap().ripple, [6., 0.25, 4.]);
        let last = frame(anim);
        assert!(anim.tick(17));
        assert_ne!(frame(anim), last);
    }
    assert_eq!(frame(&m), frame(&copy));
    m.reset();
    assert_eq!(frame(&m)["paint"]["kind"], "image");
    Ok(())
}

#[test]
fn ripple_zero_divisor_and_negative_duration() -> Result<()> {
    let mut m = bound(&[43, 4, 1, 0, (-3i32) as u32, 17, 0])?;
    assert!(m.tick(17));
    assert_eq!(m.bound.as_ref().unwrap().ripple, [4., 1., -3.]);
    assert!(bound(&[43, 4, 1, 0, 2, u32::MAX, 0]).is_err());
    Ok(())
}
