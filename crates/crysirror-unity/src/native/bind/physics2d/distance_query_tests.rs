// SPDX-License-Identifier: MPL-2.0
use super::*;

#[test]
fn signed_penetration_reports_both_surface_points() {
    let square = rotated_box(Vec2::ZERO, Vec2::splat(4.), 0.);
    let disk = Prim::Capsule(Vec2::X, Vec2::X, 0.25);
    let crossing = rotated_box(Vec2::new(2.5, 0.), Vec2::splat(2.), 0.);
    let rotated = rotated_box(Vec2::new(3., 0.), Vec2::splat(2.), 45.);
    for (shape, expected) in [
        (disk, -1.25),
        (crossing, -0.5),
        (rotated, 1. - std::f32::consts::SQRT_2),
        (rotated_box(Vec2::new(3., 0.), Vec2::splat(2.), 0.), 0.),
        (rotated_box(Vec2::new(4., 0.), Vec2::splat(2.), 0.), 1.),
    ] {
        for (a, b, sign) in [(&square, &shape, 1.), (&shape, &square, -1.)] {
            let (d, pa, pb, n) = separation(a, b).unwrap();
            assert!((d - expected).abs() < 1e-5, "gap {d} for {a:?}, {b:?}");
            assert!(n.distance(sign * Vec2::X) < 1e-5);
            assert!((pa + n * d).distance(pb) < 1e-5);
            assert!(distance(pa, a).abs() < 1e-5);
            assert!(distance(pb, b).abs() < 1e-5);
        }
    }
}

#[test]
fn point_queries_agree_on_boundaries_and_large_world_coordinates() {
    let origin = Vec2::splat(65_536.);
    let mut prims = vec![];
    let corners = [
        Vec2::new(-1., -1.),
        Vec2::new(-1., 1.),
        Vec2::new(1., 1.),
        Vec2::new(1., -1.),
    ];
    polygon_fixtures(
        corners.into_iter().map(|p| origin + p).collect(),
        &mut prims,
    );
    assert_eq!(prims.len(), 1, "no internal diagonal");
    let square = Collider2 {
        id: 10,
        body: Some(1),
        layer: 0,
        trigger: false,
        z: 0.,
        prims,
    };
    let capsule = Collider2 {
        id: 11,
        body: Some(1),
        layer: 0,
        trigger: false,
        z: 0.,
        prims: vec![Prim::Capsule(
            origin + Vec2::new(4., -1.),
            origin + Vec2::new(4., 1.),
            0.5,
        )],
    };
    let cols = [square, capsule];
    let f = Filter {
        triggers: false,
        mask: None,
        normal: None,
        depth: None,
    };
    for (offset, nearest, expected) in [
        (Vec2::ZERO, Vec2::ZERO, vec![10]),
        (Vec2::ONE, Vec2::ONE, vec![10]),
        (1.25 * Vec2::X, Vec2::X, vec![]),
        (3. * Vec2::X, 3.5 * Vec2::X, vec![]),
        (3.5 * Vec2::X, 3.5 * Vec2::X, vec![11]),
        (4. * Vec2::X, 4. * Vec2::X, vec![11]),
    ] {
        let p = origin + offset;
        assert_eq!(closest_on_colliders(&cols, &[10, 11], p), origin + nearest);
        assert_eq!(overlap(&cols, &f, &Prim::Capsule(p, p, 0.), None), expected);
        for c in &cols {
            assert_eq!(contains_point(c, p), expected.contains(&c.id));
        }
    }
    let point = origin + Vec2::new(2., 2.);
    assert_eq!(closest_on_colliders(&cols, &[], point), point);
    let mut degenerate = Vec::new();
    polygon_fixtures(
        vec![origin, origin + Vec2::X, origin + Vec2::X * 2.],
        &mut degenerate,
    );
    assert!(prims_separation(&degenerate, &cols[0].prims).is_none());
}
