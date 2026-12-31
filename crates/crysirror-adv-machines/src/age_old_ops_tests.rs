// SPDX-License-Identifier: MPL-2.0
use super::*;

fn run(s: &mut State, version: &[u8; 8], op: u32, args: &[u32]) -> Result<Output> {
    let n = (args.len() * 2 + 1) as u32;
    let mut bytes = version.to_vec();
    for i in [0, 0, 0, 0, 0, 0, 28, 0, n, 0, n, 0, n, op] {
        bytes.extend(i.to_le_bytes());
    }
    for &v in args {
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(v.to_le_bytes());
    }
    s.pc = 0;
    let out = Script::new(bytes)?.step(s)?;
    assert_eq!(s.pc, n);
    Ok(out)
}
fn image(size: [u32; 2], f: impl Fn(u32) -> u8) -> Bitmap {
    Bitmap {
        size,
        rgba: (0..size[0] * size[1])
            .flat_map(|i| [f(i), 0, 0, 255])
            .collect::<Vec<_>>()
            .into(),
    }
}
fn reds(b: &Bitmap) -> Vec<u8> {
    b.rgba.iter().step_by(4).copied().collect()
}
fn surface(size: [u32; 2], v: u8) -> Bitmap {
    image(size, |_| v)
}
fn start(s: &mut State, op: u32, args: &[u32], size: [u32; 2]) -> Result<screen::Reveal> {
    let Output::Reveal(pattern) = run(s, b"SYS4422 ", op, args)? else {
        panic!("missing transition");
    };
    let src = image(size, |i| ((i % 254) + 1) as u8);
    let mut reveal = pattern.begin(&BTreeMap::from([(2, src)]), size)?.unwrap();
    reveal.old = Some(surface(size, 0));
    Ok(reveal)
}
#[test]
fn sc2740_random_tiles_keep_the_extra_period_and_rng_draw() -> Result<()> {
    let mut s = State::default();
    let Output::Reveal(pattern) = run(&mut s, b"SYS4460 ", 0x2b, &[2, 8, 16, 16, 4])? else {
        panic!()
    };
    let size = [1280, 720];
    let mut reveal = pattern
        .begin(&BTreeMap::from([(2, surface(size, 255))]), size)?
        .unwrap();
    reveal.old = Some(surface(size, 0));
    assert!(reveal.tick_with_age(7, false, &mut s.age)?.is_none());
    let first = reveal.tick_with_age(1, false, &mut s.age)?.unwrap();
    assert_eq!(
        first.rgba.iter().step_by(4).filter(|&&v| v == 255).count(),
        16 * 16 * 16
    );
    drop(first);
    reveal.tick_with_age(224 * 8, false, &mut s.age)?;
    assert!(!reveal.done());
    reveal.tick_with_age(8, false, &mut s.age)?;
    assert!(reveal.done());
    let mut expected = Display::default();
    for _ in 0..7201 {
        expected.extra.random();
    }
    assert_eq!(s.age.extra.random(), expected.extra.random());
    Ok(())
}
#[test]
fn random_modes_cover_each_lane_and_skip_wraps_as_signed_dword() -> Result<()> {
    let mut s = State::default();
    for style in 0..=4 {
        let mut reveal = start(&mut s, 0x2b, &[2, 1, 1, 16, style], [10, 8])?;
        let frame = reveal.tick_with_age(80, true, &mut s.age)?.unwrap();
        assert_eq!(reds(&frame).iter().filter(|&&v| v != 0).count(), 16);
        let frame = reveal.tick_with_age(4, false, &mut s.age)?.unwrap();
        assert_eq!(frame.rgba, reveal.new.rgba);
        assert!(!reveal.done());
        reveal.tick_with_age(1, false, &mut s.age)?;
        assert!(reveal.done());
    }
    let mut reveal = start(&mut s, 0x2b, &[2, 1, 1, 8, 4], [10, 8])?;
    assert_eq!(
        reds(&reveal.tick_with_age(10, true, &mut s.age)?.unwrap()),
        vec![0; 80]
    );
    Ok(())
}
#[test]
fn spiral_copies_in_opposite_orders_and_never_consumes_random() -> Result<()> {
    let mut s = State::default();
    for (kind, order) in [(0, [0, 1, 2, 5, 4, 3]), (1, [0, 3, 4, 5, 2, 1])] {
        let mut reveal = start(&mut s, 0x2f, &[2, 10, 1, kind], [3, 2])?;
        let mut expected = [0; 6];
        for i in order {
            let frame = reveal.tick_with_age(10, false, &mut s.age)?.unwrap();
            expected[i] = (i + 1) as u8;
            assert_eq!(reds(&frame), expected);
        }
        assert!(reveal.done());
    }
    assert_eq!(s.age.extra.random(), 41);
    Ok(())
}
#[test]
fn slides_move_pixels_once_per_service_even_after_missed_periods() -> Result<()> {
    for kind in 0..4 {
        let mut s = State::default();
        let size = if kind < 2 { [6, 3] } else { [3, 6] };
        let mut reveal = start(&mut s, 0x30, &[2, 10, 1, 1, kind], size)?;
        reveal.tick_with_age(10, false, &mut s.age)?;
        let frame = reveal.tick_with_age(100, false, &mut s.age)?.unwrap();
        let row = reds(&frame);
        let changed = row
            .into_iter()
            .enumerate()
            .filter(|(_, v)| *v != 0)
            .collect::<Vec<_>>();
        let expected = match kind {
            0 => vec![(12, 17), (13, 18)],
            1 => vec![(16, 13), (17, 14)],
            2 => vec![(2, 15), (5, 18)],
            _ => vec![(14, 3), (17, 6)],
        };
        assert_eq!(changed, expected);
        assert!(!reveal.done());
        let end = reveal.tick_with_age(0, true, &mut s.age)?.unwrap();
        assert!(reveal.done());
        assert_eq!(end.rgba, reveal.new.rgba);
    }
    Ok(())
}
#[test]
fn shop_area_crops_crossfade_and_preserves_uncovered_pixels() -> Result<()> {
    let mut s = State::default();
    let size = [4, 2];
    let images = BTreeMap::from([
        (0, surface(size, 70)),
        (1, surface(size, 10)),
        (2, image(size, |i| 30 + i as u8)),
    ]);
    run(&mut s, b"SYS3324 ", 0x31, &[1, 0, 2, 2])?;
    let Output::Fade(fade, _) = run(&mut s, b"SYS3324 ", 0x25, &[1, 2, 10])? else {
        panic!()
    };
    let mut t = fade
        .with_area(s.age.transition_area)
        .capture(&images, size)?;
    assert_eq!(
        reds(&t.tick(80, false).unwrap()),
        [70, 20, 20, 70, 70, 22, 22, 70]
    );
    assert_eq!(
        reds(&t.tick(80, false).unwrap()),
        [70, 30, 31, 70, 70, 34, 35, 70]
    );
    let Output::Reveal(p) = run(&mut s, b"SYS3324 ", 0x26, &[2, 1, 1, 0])? else {
        panic!()
    };
    let mut r = p
        .with_area(s.age.transition_area)
        .begin(&images, size)?
        .unwrap();
    assert_eq!(
        reds(&r.tick_with_age(1, false, &mut s.age)?.unwrap()),
        [70, 30, 70, 70, 70, 34, 70, 70]
    );
    run(&mut s, b"SYS3324 ", 0x31, &[0, 0, 4, 2])?;
    assert_eq!(s.age.transition_area, Some([0, 0, 4, 2]));
    Ok(())
}
#[test]
fn rotated_picture_inverse_sampling_respects_clip_and_fixed_green_key() -> Result<()> {
    let mut s = State::default();
    let size = [2, 2];
    let mut images = BTreeMap::from([(3, image(size, |i| (i + 1) as u8)), (4, surface(size, 0))]);
    let rotate =
        |state: &mut State, args: &[u32], images: &BTreeMap<u32, Bitmap>| -> Result<Bitmap> {
            let Output::RotateAge(r) = run(state, b"SYS3321 ", 0x38, args)? else {
                panic!()
            };
            Ok(r.apply(images)?.unwrap().1)
        };
    assert_eq!(
        reds(&rotate(
            &mut s,
            &[3, 4, 0, 0, 2, 2, 0, 0, 0, 2, 90, 0],
            &images
        )?),
        [0, 0, 2, 4]
    );
    s.age.clips.insert(4, [1, 0, 1, 2]);
    images.insert(4, surface(size, 87));
    std::sync::Arc::make_mut(&mut images.get_mut(&3).unwrap().rgba)[4..8]
        .copy_from_slice(&[0, 255, 0, 255]);
    for (flag, expected) in [(0, 87), (1, 0)] {
        assert_eq!(
            reds(&rotate(
                &mut s,
                &[3, 4, 0, 0, 2, 2, 0, 0, 0, 0, 0, flag],
                &images
            )?),
            [87, expected, 87, 4]
        );
    }
    Ok(())
}
#[test]
fn tile_refusals_do_not_start_a_wait_or_consume_rng() -> Result<()> {
    let mut s = State::default();
    for p in [[2, 10, 0, 1, 0], [2, 10, 1, 0, 0], [2, 10, 1, 1, 5]] {
        assert!(matches!(
            run(&mut s, b"SYS4460 ", 0x2b, &p)?,
            Output::Continue
        ));
    }
    let Output::Reveal(p) = run(&mut s, b"SYS4460 ", 0x2b, &[2, 10, 3, 1, 1])? else {
        panic!()
    };
    assert!(p.begin(&BTreeMap::new(), [4, 4])?.is_none());
    assert!(matches!(
        run(&mut s, b"SYS4422 ", 0x30, &[2, 10, 1, 1, 6])?,
        Output::Continue
    ));
    let Output::Reveal(p) = run(&mut s, b"SYS4422 ", 0x30, &[2, 10, 1, i32::MAX as u32, 4])? else {
        panic!()
    };
    assert!(p.begin(&BTreeMap::new(), [4, 4]).is_err());
    assert_eq!(s.age.extra.random(), 41);
    Ok(())
}

#[test]
fn transition_area_uses_the_smaller_picture_and_fade_in_final_source_offset() -> Result<()> {
    let mut s = State::default();
    let size = [4, 2];
    let images = BTreeMap::from([
        (0, surface(size, 77)),
        (1, surface([1, 1], 11)),
        (2, image(size, |i| 20 + i as u8)),
    ]);
    run(&mut s, b"SYS3324 ", 0x31, &[1, 0, 2, 2])?;
    let Output::Fade(fade, _) = run(&mut s, b"SYS3324 ", 0x25, &[1, 2, 10])? else {
        panic!()
    };
    let mut t = fade
        .with_area(s.age.transition_area)
        .capture(&images, size)?;
    assert_eq!(
        reds(&t.tick(0, true).unwrap()),
        [77, 20, 77, 77, 77, 77, 77, 77]
    );
    let Output::Fade(fade, _) = run(&mut s, b"SYS3324 ", 0x21, &[2, 10])? else {
        panic!()
    };
    let mut t = fade
        .with_area(s.age.transition_area)
        .capture(&images, size)?;
    assert_eq!(
        reds(&t.tick(80, false).unwrap()),
        [77, 10, 10, 77, 77, 12, 12, 77]
    );
    assert_eq!(
        reds(&t.tick(80, false).unwrap()),
        [77, 21, 22, 77, 77, 25, 26, 77]
    );
    Ok(())
}

#[test]
fn diagonal_bands_clip_both_edges_and_restore_after_passing_the_endpoint() -> Result<()> {
    // With seed 1 the first two draws select bands 1 and 3 of eight.
    // Their leading edge is clipped on entry; after passing the endpoint,
    // uncovered pixels retain the previous sample until the stationary copy.
    for (kind, enter, overshoot, rest) in [
        (
            4,
            vec![(0, 16), (8, 14)],
            vec![(0, 6), (5, 11), (8, 14), (10, 16), (13, 9)],
            [(8, 9), (13, 14)],
        ),
        (
            5,
            vec![(3, 13), (11, 15)],
            vec![(3, 7), (6, 10), (9, 13), (11, 15), (14, 12)],
            [(11, 12), (14, 15)],
        ),
    ] {
        let mut s = State::default();
        let mut r = start(&mut s, 0x30, &[2, 10, 1, 1, kind], [4, 4])?;
        let mut tick =
            || -> Result<Vec<u8>> { Ok(reds(&r.tick_with_age(10, false, &mut s.age)?.unwrap())) };
        let changed = |frame: Vec<u8>| {
            frame
                .into_iter()
                .enumerate()
                .filter(|(_, p)| *p != 0)
                .collect::<Vec<_>>()
        };
        assert!(changed(tick()?).is_empty());
        assert_eq!(changed(tick()?), enter);
        assert_eq!(changed(tick()?), overshoot);
        let stationary = tick()?;
        for (i, v) in rest {
            assert_eq!(stationary[i], v);
        }
        for _ in 0..256 {
            if r.done() {
                break;
            }
            let _ = r.tick_with_age(10, false, &mut s.age)?;
        }
        assert!(r.done());
    }
    Ok(())
}

#[test]
fn straight_slide_requires_the_service_after_reaching_the_edge() -> Result<()> {
    let mut s = State::default();
    let mut r = start(&mut s, 0x30, &[2, 10, 1, 1, 0], [2, 2])?;
    // Draws 41, 18467, 6334, 26500 start the second band at t3.
    // The t2 choice on the last allowable draw is not admitted.
    for _ in 0..4 {
        r.tick_with_age(10, false, &mut s.age)?;
        assert!(!r.done());
    }
    let last = r.tick_with_age(10, false, &mut s.age)?.unwrap();
    assert!(r.done());
    assert_eq!(reds(&last), [1, 2, 3, 4]);
    Ok(())
}

#[test]
fn sys4433_mask_fast_forward_uses_only_the_target_and_black_scratch() -> Result<()> {
    let mut s = State::default();
    let size = [2, 1];
    let args = [23, 17, 9, 240, 3];
    assert!(run(&mut s, b"SYS4433 ", 0x2e, &args).is_err());
    run(&mut s, b"SYS4433 ", 0x88, &[1])?;
    assert!(run(&mut s, b"SYS4422 ", 0x2e, &args).is_err());
    let Output::Fade(fade, true) = run(&mut s, b"SYS4433 ", 0x2e, &args)? else {
        panic!()
    };
    let mut t = fade.capture(&BTreeMap::from([(9, surface(size, 67))]), size)?;
    assert!(!t.legacy);
    assert!(t.scratch(true).is_none());
    assert_eq!(reds(&t.tick(0, true).unwrap()), [67, 67]);
    assert!(t.done());
    let Output::Fade(fade, true) = run(&mut s, b"SYS4433 ", 0x2e, &[23, 17, u32::MAX, 240, 3])?
    else {
        panic!()
    };
    let mut black = fade.capture(&BTreeMap::new(), size)?;
    let scratch = black.scratch(true).unwrap();
    assert_eq!(&*scratch.rgba, &[0, 0, 0, 255, 0, 0, 0, 255]);
    assert_eq!(black.tick(0, true).unwrap().rgba, scratch.rgba);
    assert!(black.done());
    Ok(())
}

#[test]
fn sys4_finalize_reads_only_the_reached_endpoint() -> Result<()> {
    let size = [2, 1];
    let images = BTreeMap::from([(999, surface(size, 27))]);
    for ver in [b"SYS4422 ", b"SYS4433 "] {
        let mut s = State::default();
        run(&mut s, ver, 0x88, &[1])?;
        for (op, args, value) in [
            (0x21, vec![999, 1], None),
            (0x21, vec![(-5i32) as u32, 1], Some(0)),
            (0x22, vec![1000, 30], Some(0)),
            (0x23, vec![999, 30], None),
            (0x24, vec![u32::MAX, 30], Some(255)),
            (0x25, vec![5000, 999, 30], None),
            (0x25, vec![5000, u32::MAX, 30], Some(0)),
            (0x27, vec![u32::MAX, 5, 3, 2], Some(0)),
            (0x28, vec![999, 5, 3, 4], None),
            (0x36, vec![5000, 999, 30], None),
        ] {
            let Output::Fade(f, true) = run(&mut s, ver, op, &args)? else {
                panic!()
            };
            let mut t = f.capture(&images, size)?;
            let end = t.tick(0, true).unwrap();
            assert!(t.done() && !t.release_scratch());
            if let Some(c) = value {
                assert_eq!(&*end.rgba, &[c, c, c, 255, c, c, c, 255]);
                assert_eq!(t.scratch(true).unwrap().rgba, end.rgba);
            } else {
                assert_eq!(end.rgba, images[&999].rgba);
                assert!(t.scratch(true).is_none());
            }
        }
        assert!(run(&mut s, ver, 0x25, &[999, 1000, 1]).is_err());
    }
    Ok(())
}

#[test]
fn sys4_fades_release_scratch_at_completion_only() -> Result<()> {
    let mut s = State::default();
    let size = [2, 1];
    let images = BTreeMap::from([(1, surface(size, 27))]);
    for op in 0x21..=0x24 {
        for forced in [false, true] {
            let Output::Fade(f, false) = run(&mut s, b"SYS4433 ", op, &[1, 10])? else {
                panic!()
            };
            let mut t = f.capture(&images, size)?;
            assert!(t.scratch(false).is_some());
            t.tick(159, false);
            assert!(!t.done() && !t.release_scratch());
            let frame = t.tick(u32::from(!forced), forced).unwrap();
            assert!(t.done() && t.release_scratch());
            assert_eq!(
                reds(&frame),
                [match op {
                    0x22 => 0,
                    0x24 => 255,
                    _ => 27,
                }; 2]
            );
        }
    }
    let Output::Fade(f, false) = run(&mut s, b"SYS4433 ", 0x2a, &[1, 10, 1, 0])? else {
        panic!()
    };
    let mut t = f.capture(&images, size)?;
    t.tick(20, false);
    assert!(t.done() && !t.release_scratch());
    assert!(run(&mut s, b"SYS4433 ", 0x25, &[1000, 1, 10]).is_err());
    Ok(())
}

#[test]
fn sys4_strips_validate_type_then_divisions_then_surface() -> Result<()> {
    let mut s = State::default();
    let neg = u32::MAX;
    for op in [0x27, 0x28] {
        assert!(matches!(
            run(&mut s, b"SYS4422 ", op, &[neg, 10, 0, 5])?,
            Output::Continue
        ));
        let Output::Fade(f, true) = run(&mut s, b"SYS4422 ", op, &[neg, 10, 0, 1])? else {
            panic!()
        };
        assert_eq!(
            reds(&f.capture(&BTreeMap::new(), [2, 1])?.scratch(true).unwrap()),
            [0, 0]
        );
        for divisions in [2, 3] {
            let Output::Reveal(p) = run(&mut s, b"SYS4422 ", op, &[neg, 10, divisions, 0])? else {
                panic!()
            };
            let result = p.begin(&BTreeMap::new(), [2, 1]);
            if divisions == 3 {
                assert!(result?.is_none());
            } else {
                assert!(result.is_err());
            }
        }
    }
    Ok(())
}

#[test]
fn fixed_tables_distinguish_bad_ids_from_the_adjacent_table() -> Result<()> {
    for ver in [b"SYS4422 ", b"SYS4433 "] {
        let mut s = State::default();
        for (op, n, index) in [
            (0x132, 1, 0),
            (0x133, 2, 0),
            (0x134, 3, 0),
            (0x137, 1, 0),
            (0x138, 2, 0),
            (0x139, 3, 0),
            (0x13a, 6, 0),
            (0x2da, 8, 0),
            (0x23b, 7, 1),
        ] {
            let mut args = vec![0; n];
            for id in [11, u32::MAX] {
                args[index] = id;
                assert!(matches!(run(&mut s, ver, op, &args)?, Output::Continue));
            }
            args[index] = 10;
            assert!(run(&mut s, ver, op, &args).is_err(), "{op:x}");
        }
        assert!(s.ints.is_empty());
        run(&mut s, ver, 0x133, &[9, 42])?;
        run(&mut s, ver, 0x132, &[11])?;
        let mut bytes = ver.to_vec();
        for i in [
            0u32, 0, 0, 0, 0, 0, 28, 0, 7, 0, 7, 0, 7, 0x134, 0, 9, 3, 0, 3, 1,
        ] {
            bytes.extend(i.to_le_bytes());
        }
        s.pc = 0;
        Script::new(bytes)?.step(&mut s)?;
        assert_eq!([s.ints[&0], s.ints[&1]], [1, 42]);
    }
    Ok(())
}

#[test]
fn fixed_sys4_surface_table_checks_both_ends_before_mutation() -> Result<()> {
    for ver in [b"SYS4422 ", b"SYS4433 "] {
        let mut s = State::default();
        for (op, n, idx) in [
            (0x1f8, 4, 0),
            (0x1f9, 3, 1),
            (0x1fa, 1, 0),
            (0x207, 8, 0),
            (0x207, 8, 1),
            (0x20b, 7, 0),
            (0x223, 8, 1),
            (0x249, 3, 1),
            (0x24d, 12, 1),
            (0x24f, 10, 1),
            (0x258, 2, 0),
            (0x32, 10, 0),
            (0x32, 10, 1),
        ] {
            let mut args = vec![1; n];
            args[idx] = 1000;
            assert!(
                run(&mut s, ver, op, &args).is_err(),
                "accepted {op:#x}[{idx}]"
            );
            args[idx] = 999;
            run(&mut s, ver, op, &args)?;
        }
        assert!(s.age.persistence.contains_key(&999));
        assert!(!s.age.persistence.contains_key(&1000));
        assert!(s.age.commands.values().all(|cmd| cmd.slot == 999));
    }
    Ok(())
}

#[test]
fn inline_signed_count_must_not_read_or_overwrite_following_words() -> Result<()> {
    for ver in [b"SYS4422 ", b"SYS4433 "] {
        for count in [u32::MAX, 0, 1, 2] {
            let mut s = State::default();
            s.ints.insert(7, 123);
            let mut bytes = ver.to_vec();
            for i in [
                0, 0, 0, 0, 0, 0, 28, 0, 7, 0, 7, 0, 7, 0x64, 3, 7, 0, 5, count, 42,
            ] {
                bytes.extend(i.to_le_bytes());
            }
            let result = Script::new(bytes)?.step(&mut s);
            assert_eq!(result.is_err(), count == 2);
            assert_eq!(s.ints[&7], if count == 1 { 42 } else { 123 });
            assert_eq!(s.pc, 5);
        }
    }
    Ok(())
}

#[test]
fn fixed_sys4_sound_resource_and_playback_limits_differ() -> Result<()> {
    for v in [b"SYS4422 ", b"SYS4433 "] {
        let mut s = State::default();
        assert!(matches!(
            run(&mut s, v, 0xb4, &[71, 9])?,
            Output::ResetSfx(9)
        ));
        for ch in [10, 11, 12, 13, u32::MAX] {
            assert!(run(&mut s, v, 0xb4, &[72, ch]).is_err());
            assert!(run(&mut s, v, 0xb6, &[ch]).is_err());
            for op in [0xb5, 0xba] {
                let out = run(&mut s, v, op, &[ch])?;
                if ch < 13 {
                    assert!(
                        matches!(out, Output::StartSfx(n, looping) if n == ch && looping == (op == 0xba))
                    );
                } else {
                    assert!(matches!(out, Output::Continue));
                }
            }
        }
        assert_eq!(s.age.sounds.len(), 1);
        assert_eq!(s.age.sounds[&9], 71);
        assert!(matches!(run(&mut s, v, 0xb6, &[9])?, Output::ResetSfx(9)));
        assert!(s.age.sounds.is_empty());
    }
    Ok(())
}

#[test]
fn fixed_sys4_delayed_start_survives_invalid_channel_and_fires_once() -> Result<()> {
    for v in [b"SYS4422 ", b"SYS4433 "] {
        let mut s = State::default();
        run(&mut s, v, 0x2bf, &[9, 1, 30])?;
        for ch in [10, 12, 13, i32::MAX as u32] {
            assert!(matches!(
                run(&mut s, v, 0x2bf, &[ch, 0, 1])?,
                Output::Continue
            ));
        }
        assert!(run(&mut s, v, 0x2bf, &[u32::MAX, 0, 1]).is_err());
        assert!(s.age.messages.starts(29).is_empty());
        assert_eq!(s.age.messages.starts(1), vec![(9, true, false)]);
        assert!(s.age.messages.starts(1).is_empty());
    }
    Ok(())
}

#[test]
fn fixed_sys4_stop_voice_keeps_decoded_slot_until_next_load() -> Result<()> {
    for v in [b"SYS4422 ", b"SYS4433 "] {
        let mut s = State::default();
        run(&mut s, v, 0xc4, &[22])?;
        assert_eq!(s.age.messages.starts(0), [(12, false, false)]);
        assert!(matches!(run(&mut s, v, 0x1bc, &[])?, Output::ResetVoices));
        assert!(s.age.messages.starts(0).is_empty());
        assert_eq!(s.age.sounds[&12], 22);
        assert!(matches!(
            run(&mut s, v, 0xba, &[12])?,
            Output::StartSfx(12, true)
        ));
        run(&mut s, v, 0xc4, &[47])?;
        assert_eq!(s.age.sounds[&12], 47);
    }
    Ok(())
}

#[test]
fn fixed_sys4_playing_query_checks_signed_index() -> Result<()> {
    for v in [b"SYS4422 ", b"SYS4433 "] {
        let mut s = State::default();
        for ch in [11, 12, 13, u32::MAX] {
            s.pc = 0;
            s.put(7, 91)?;
            let mut bytes = v.to_vec();
            for word in [0, 0, 0, 0, 0, 0, 28, 0, 5, 0, 5, 0, 5, 0x1be, 3, 7, 0, ch] {
                bytes.extend(word.to_le_bytes());
            }
            let result = Script::new(bytes)?.step(&mut s);
            match ch {
                11 | 12 => assert!(matches!(result?, Output::Playing(7, n) if n == ch)),
                13 => assert!(matches!(result?, Output::Continue)),
                _ => assert!(result.is_err()),
            }
            assert_eq!(s.ints[&7], if ch == 13 { 0 } else { 91 });
        }
    }
    Ok(())
}
