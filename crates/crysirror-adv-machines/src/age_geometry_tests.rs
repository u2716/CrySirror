// SPDX-License-Identifier: MPL-2.0
use super::*;

fn run(s: &mut State, words: &[u32]) -> Result<()> {
    let n = words.len() as u32;
    let mut bytes = b"SYS4443 ".to_vec();
    for w in [16, 4, 0, 4, 2, 0, 28, 0, n, 0, n, 0, n]
        .iter()
        .chain(words)
    {
        bytes.extend(w.to_le_bytes());
    }
    s.pc = 0;
    let script = Script::new(bytes)?;
    ensure!(matches!(script.step(s)?, Output::Continue));
    assert_eq!(s.pc, n);
    Ok(())
}

fn array(s: &mut State, base: u32, v: &[i32]) {
    for (i, &x) in v.iter().enumerate() {
        s.put(base + i as u32, x).unwrap();
    }
}

#[test]
fn winding_requires_shared_pixels_and_keeps_signed_offsets() {
    let mut s = State::default();
    // Two laps of the same square have nonzero winding but even parity.
    array(&mut s, LOCAL, &[0, 2, 2, 0, 0, 2, 2, 0]);
    array(&mut s, LOCAL + 8, &[0, 0, 2, 2, 0, 0, 2, 2]);
    s.age.refs.insert(0, (9, 0));
    s.age.refs.insert(1, (9, 8));
    s.age.refs.insert(2, (3, 20));
    s.age.refs.insert(262144, (10, 0));
    let code = [
        0x2ef, 12, 2, 12, 0, 12, 1, 0, 8, 0, 0, 0, 0, 9, 0, 9, 8, 0, 4, 13, 0, 0, 0,
    ];
    for (dx, want) in [(-2.0f32, 0), (-1.99, 1), (1.99, 1), (2.0, 0)] {
        s.floats.insert(LOCAL, dx.to_bits());
        run(&mut s, &code).unwrap();
        assert_eq!(s.ints[&20], want);
    }
}

#[test]
fn ellipse_polygon_tests_pixels_not_overlapping_boxes() {
    let mut s = State::default();
    array(&mut s, 0, &[0, 10, 0, 10]);
    array(&mut s, 4, &[0, 1, 1, 0]);
    array(&mut s, 8, &[0, 0, 1, 1]);
    // A single pixel on the centre row of the 10x10 GDI octagon.
    for (x, y, want) in [
        (0, 0, 0),
        (0, 4, 1),
        (8, 4, 1),
        (9, 4, 0),
        (4, 8, 1),
        (4, 9, 0),
    ] {
        run(
            &mut s,
            &[0x2f0, 3, 15, 3, 0, 0, 0, 0, 0, 3, 4, 3, 8, 0, 4, 0, x, 0, y],
        )
        .unwrap();
        assert_eq!(s.ints[&15], want, "({x}, {y})");
    }
}

#[test]
fn reversed_ellipse_cells_and_result_alias_are_read_before_write() {
    let mut s = State::default();
    for (dx, want) in [(8, 1), (9, 0)] {
        array(&mut s, LOCAL, &[10, 0, 14, 4]);
        run(&mut s, &[0x2f1, 9, 0, 9, 0, 0, 0, 0, 0, 9, 0, 0, dx, 0, 0]).unwrap();
        assert_eq!(s.ints[&LOCAL], want);
    }
}

#[test]
fn point_reads_float_locals_and_truncated_float_pointer() {
    let mut s = State::default();
    array(&mut s, LOCAL, &[10, 20, 3, 13]);
    s.age.refs.insert(0, (9, 0));
    s.age.refs.insert(1, (3, 0));
    s.age.refs.insert(262144, (10, 2));
    s.floats.insert(LOCAL + 1, 7.9f32.to_bits());
    s.floats.insert(LOCAL + 2, (-15.9f32).to_bits());
    for (x, want) in [(-6f32, 0), (-5.99, 1), (3.99, 1), (4.0, 0)] {
        s.floats.insert(LOCAL, x.to_bits());
        run(&mut s, &[0x2f2, 12, 1, 10, 0, 10, 1, 12, 0, 13, 0, 0, 0]).unwrap();
        assert_eq!(s.ints[&0], want);
    }
}

#[test]
fn gdi_small_paths_and_flattening() {
    let empty = Region::ellipse([5, 5, 8, 8]);
    assert!(empty.contains(4, 7));
    assert!(!empty.contains(5, 8));
    assert!(!Region::ellipse([0, 1, 0, 1]).contains(0, 0));
    let octagon = Region::ellipse([0, 10, 0, 10]);
    assert_eq!(
        octagon.0,
        [
            [112, 16],
            [64, -4],
            [16, 16],
            [-4, 64],
            [16, 112],
            [64, 132],
            [112, 112],
            [132, 64]
        ]
    );
    assert!(octagon.contains(1, 1));
    assert!(!octagon.contains(7, 1));
}

#[test]
fn rejected_regions_write_zero_but_invalid_banks_do_not_write() {
    let mut s = State::default();
    s.put(90, 42).unwrap();
    array(&mut s, 0, &[0, 1 << 27, 0, 10]);
    run(&mut s, &[0x2f2, 3, 90, 0, 5, 0, 5, 3, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(s.ints[&90], 0);
    s.put(90, 42).unwrap();
    run(
        &mut s,
        &[0x2f0, 3, 90, 3, 4, 0, 0, 0, 0, 3, 0, 3, 1, 0, 1, 0, 0, 0, 0],
    )
    .unwrap();
    assert_eq!(s.ints[&90], 0);
    s.put(90, 42).unwrap();
    assert!(run(&mut s, &[0x2f2, 3, 90, 0, 0, 0, 0, 9, 13, 0, 0, 0, 0]).is_err());
    assert!(
        run(
            &mut s,
            &[
                0x2f0,
                3,
                90,
                3,
                0,
                0,
                0,
                0,
                0,
                3,
                4,
                3,
                8,
                0,
                u32::MAX,
                0,
                0,
                0,
                0
            ]
        )
        .is_err()
    );
    assert_eq!(s.ints[&90], 42);
}

#[test]
fn shared_rows_clip_before_scan_and_crossings_widen_before_products() {
    let (l, r) = (i64::from(i32::MIN) * 16, i64::from(i32::MAX) * 16);
    let triangle = Region(vec![[l, l], [r, r], [l, r]]);
    assert!(!triangle.contains(0, 0));
    assert!(triangle.contains(-1, 0));
    assert!(triangle.overlap(&Region::ellipse([-10, 0, 0, 10])).unwrap());
    assert!(!triangle.overlap(&Region::ellipse([0, 10, -10, 0])).unwrap());
}
