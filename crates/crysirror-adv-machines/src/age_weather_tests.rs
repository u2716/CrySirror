// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::scene::Layers;
use crysirror_image::{color::linear_to_srgb8, gpu_raster as raster};

fn run(s: &mut State, version: &[u8; 8], op: u32, args: &[(u32, u32)]) -> Result<()> {
    let n = 1 + args.len() as u32 * 2;
    let mut bytes = version.to_vec();
    for word in [16, 16, 0, 0, 0, 0, 28, 0, n, 0, n, 0, n, op]
        .into_iter()
        .chain(args.iter().flat_map(|&(k, v)| [k, v]))
    {
        bytes.extend(word.to_le_bytes());
    }
    s.pc = 0;
    Script::new(bytes)?.step(s)?;
    if op != 9 {
        assert_eq!(s.pc, n);
    }
    Ok(())
}
fn cmd(s: &mut State, op: u32, args: &[i32]) -> Result<()> {
    let args = args.iter().map(|&v| (0, v as u32)).collect::<Vec<_>>();
    run(s, b"SYS4448 ", op, &args)
}
fn draw(s: &mut State) -> Layers {
    let mut layers = Layers::default();
    s.age
        .draw_polygons(&mut layers, &Default::default(), [8, 8]);
    s.age
        .weather
        .draw(
            &mut layers,
            &BTreeMap::from([(0, ("snow".to_owned(), [1, 1]))]),
            [8, 8],
        )
        .unwrap();
    layers
}

// Exercise the emitted indices and vertex colours using the shared CPU rasterizer.
// These fixtures use solid, untextured faces at constant depth. Convert linear
// leaf RGB back to bytes to probe the native fixed-function blend equations.
fn pixel(layers: &Layers, id: u32, x: usize, y: usize) -> Result<[u8; 3]> {
    let mut rgba = [80, 80, 80, 255].repeat(64);
    if let Some(layer) = layers.get(&id) {
        let part = &layer["paint"]["frame"]["parts"][0];
        let mut pos = Vec::new();
        let mut colors = Vec::new();
        for v in part["vertices"].as_array().unwrap() {
            let [x, y, _, _]: [f32; 4] = serde_json::from_value(v["position"].clone())?;
            pos.push([x / 4. - 1., 1. - y / 4., 0., 1.]);
            let mut color: [f32; 4] = serde_json::from_value(v["color"].clone())?;
            if id == LEAF {
                for ch in &mut color[..3] {
                    *ch = f32::from(linear_to_srgb8(*ch)) / 255.;
                }
            }
            colors.push(color);
        }
        let indices: Vec<u32> = serde_json::from_value(part["indices"].clone())?;
        let mode = match layer["blend"].as_str().unwrap() {
            "normal" => 2,
            "add" => 3,
            "opaque" => 1,
            "subtract" => 5,
            other => panic!("unexpected blend {other}"),
        };
        let state = raster::State {
            blend: raster::canvas_blend(mode),
            color_write: true,
            stencil: raster::Stencil::Off,
            cull_back: false,
            scissor: None,
            viewport: [8, 8],
        };
        let mut target = raster::Target {
            width: 8,
            height: 8,
            rgba: &mut rgba,
            stencil: None,
        };
        raster::draw(
            &mut target,
            &state,
            raster::Primitive::Triangles,
            &pos,
            &colors,
            Some(&indices),
            &|v, _, _| Some(*v),
            &|| Ok(()),
        )?;
    }
    let i = (y * 8 + x) * 4;
    Ok(rgba[i..i + 3].try_into().unwrap())
}
const LEAF: u32 = 0x7100_0003;
const POLY: u32 = 0x7000_0000;
fn weather(s: &mut State) {
    let w = &mut s.age.weather;
    w.view = Mat4::from_translation(Vec3::new(0., -2.5, 0.));
    w.ambient = Vec3::ONE;
    w.meshes.insert(
        1,
        Mesh {
            vertices: [[-2., 2., 0.], [2., 2., 0.], [0., -2., 0.]]
                .map(|p| (Vec3::from_array(p), Vec3::Z, 0))
                .to_vec(),
            triangles: vec![[0, 1, 2]],
            materials: vec![(Vec4::ONE, Vec3::ZERO)],
            ..Default::default()
        },
    );
    w.files = vec![1];
    w.leaves.push(Leaf {
        p: Vec3::new(0., 2.5, 6.),
        v: Vec3::ZERO,
        angles: Vec3::ZERO,
        spin: Vec3::ZERO,
        scale: 1.,
        file: 1,
    });
    w.snow.flakes = vec![Vec4::new(0., 0., 6., 1.)];
    for life in [0, 10] {
        w.rain.push(Drop {
            p: Vec3::new(0., 2.5, 6.),
            v: Vec3::ZERO,
            a: Vec3::ZERO,
            angles: Vec3::ZERO,
            scale: 1.,
            age: 0,
            life,
        });
    }
}
#[test]
fn weather_blends_all_passes_but_modulates_only_lit_leaves() -> Result<()> {
    let mut s = State::default();
    weather(&mut s);
    let initial = draw(&mut s);
    assert_eq!(pixel(&initial, LEAF, 4, 4)?, [255; 3]);
    for (mode, name, expected) in [
        (0, "normal", [90, 60, 40]),
        (1, "add", [130, 100, 80]),
        (2, "opaque", [100, 40, 0]),
        (3, "subtract", [30, 60, 80]),
        (17, "normal", [90, 60, 40]),
    ] {
        run(
            &mut s,
            b"SYS4443 ",
            0x33f,
            &[(0, mode), (0, 128), (0, 0x642800)],
        )?;
        let layers = draw(&mut s);
        assert_eq!(layers.len(), 4);
        for (&id, layer) in &layers {
            assert_eq!(layer["blend"], name);
            if id != LEAF {
                assert_eq!(layer["paint"], initial[&id]["paint"]);
            }
        }
        assert_eq!(pixel(&layers, LEAF, 4, 4)?, expected, "mode {mode}");
    }
    Ok(())
}

#[test]
fn weather_negative_channels_snapshot_the_mode_handle() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x203, &[1, 0, 127, 0x010203])?;
    cmd(&mut s, 0x33f, &[1, -1, 0x123456])?;
    assert_eq!(s.age.weather.effect.leaf, [18, 52, 86, 127]);
    cmd(&mut s, 0x33f, &[1, 999, -1])?;
    cmd(&mut s, 0x203, &[1, 0, 0, 0])?;
    cmd(&mut s, 0x324, &[])?;
    assert_eq!(s.age.weather.effect.leaf, [1, 2, 3, 255]);
    cmd(&mut s, 0x33f, &[3, -1, -1])?;
    assert_eq!(s.age.weather.effect.leaf, [255; 4]);
    assert!(run(&mut s, b"SYS4438 ", 0x33f, &[(0, 0); 3]).is_err());
    assert!(run(&mut s, b"SYS4472 ", 0x340, &[(0, 1)]).is_err());
    Ok(())
}

fn polygon(s: &mut State, points: [[f32; 2]; 4], fan: bool) -> Result<()> {
    for (i, [x, y]) in points.into_iter().enumerate() {
        let i = i as u32;
        s.ints.insert(i, 255);
        s.ints.insert(4 + i, 0xff0000);
        s.floats.insert(i, x.to_bits());
        s.floats.insert(4 + i, y.to_bits());
    }
    run(
        s,
        b"SYS4448 ",
        0x320,
        &[
            (0, 4),
            (4, 0),
            (4, 4),
            (4, 8),
            (3, 0),
            (3, 4),
            (4, 12),
            (4, 16),
            (0, 4),
            (0, u32::from(fan)),
        ],
    )
}
#[test]
fn device_culls_after_strip_parity_and_independently_per_fan_face() -> Result<()> {
    let mut s = State::default();
    let [tl, tr, bl, br] = [[0., 0.], [8., 0.], [0., 8.], [8., 8.]];
    polygon(&mut s, [tl, tr, bl, br], false)?;
    let initial = draw(&mut s);
    assert_eq!(pixel(&initial, POLY, 1, 1)?, [255, 0, 0]);
    assert_eq!(pixel(&initial, POLY, 6, 6)?, [255, 0, 0]);
    for fan in [false, true] {
        polygon(
            &mut s,
            if fan {
                [tl, bl, br, tr]
            } else {
                [tl, bl, tr, br]
            },
            fan,
        )?;
        for (mode, expected) in [
            (3, [80; 3]),
            (1, [255, 0, 0]),
            (2, [255, 0, 0]),
            (-1, [80; 3]),
        ] {
            cmd(&mut s, 0x340, &[mode])?;
            assert_eq!(pixel(&draw(&mut s), POLY, 6, 4)?, expected);
        }
    }
    polygon(&mut s, [tl, tr, bl, br], true)?;
    for (mode, indices) in [
        (3, json!([0, 1, 2])),
        (2, json!([0, 2, 3])),
        (1, json!([0, 1, 2, 0, 2, 3])),
    ] {
        cmd(&mut s, 0x340, &[mode])?;
        assert_eq!(
            draw(&mut s)[&POLY]["paint"]["frame"]["parts"][0]["indices"],
            indices
        );
    }
    Ok(())
}

#[test]
fn device_survives_scene_reset_and_load_without_being_serialized() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x340, &[2])?;
    cmd(&mut s, 0x33f, &[3, 88, 0x112233])?;
    let snapshot = serde_json::to_value(&s.age.weather)?;
    assert!(snapshot.get("cull").is_none());
    cmd(&mut s, 9, &[])?;
    weather(&mut s);
    let layers = draw(&mut s);
    assert!(!layers.contains_key(&LEAF));
    assert!(!layers.contains_key(&(LEAF - 1)));
    assert!(layers.contains_key(&(LEAF - 2)));
    let mut loaded: Weather = serde_json::from_value(snapshot)?;
    assert!(matches!(loaded.cull, Cull::CounterClockwise));
    loaded.inherit_device(&s.age.weather);
    assert!(matches!(loaded.cull, Cull::Clockwise));
    assert_eq!(loaded.effect.leaf, [17, 34, 51, 88]);
    Ok(())
}

#[test]
fn light_slots_and_directions_match_the_display_revision() -> Result<()> {
    let mut args = [
        (0, 2),
        (0, 1),
        (1, f32::NAN.to_bits()),
        (0, 9),
        (0, 3),
        (0, 1),
        (1, (-0.3f32).to_bits()),
        (0, 1),
        (0, 255),
        (0, 0xcc9966),
        (1, f32::INFINITY.to_bits()),
    ];
    for rev in [b"SYS4482J", b"SYS4485Q"] {
        let mut s = State::default();
        for i in 0..=2 {
            args[0] = (0, i);
            run(&mut s, rev, 0x32e, &args)?;
            let light = &s.age.weather.lights[&(i as i32)];
            assert_eq!(light.direction, Vec3::new(1., -0.3, 1.));
            assert_eq!(light.rgb, Vec3::new(204., 153., 102.) / 255.);
        }
        let mut zero = [(0, 0); 11];
        zero[0].1 = 2;
        run(&mut s, rev, 0x32e, &zero)?;
        assert_eq!(s.age.weather.lights[&2].direction, Vec3::ZERO);
        let snapshot = serde_json::to_value(&s.age.weather)?;
        s.scene.dirty = false;
        for index in [3, 9, u32::MAX] {
            args[0].1 = index;
            run(&mut s, rev, 0x32e, &args)?;
            run(&mut s, rev, 0x32f, &args[..1])?;
        }
        assert!(!s.scene.dirty);
        assert_eq!(serde_json::to_value(&s.age.weather)?, snapshot);
        run(&mut s, rev, 0x32f, &[(0, 1)])?;
        assert_eq!(
            s.age.weather.lights.keys().copied().collect::<Vec<_>>(),
            [0, 2]
        );
    }
    let mut s = State::default();
    args[0] = (0, 9);
    args[1] = (0, 3);
    args[2] = (0, 0);
    args[10] = (0, 1);
    run(&mut s, b"SYS4472 ", 0x32e, &args)?;
    let dir = s.age.weather.lights[&9].direction;
    assert!(dir.abs_diff_eq(Vec3::new(1., -0.3, 1.).normalize(), 1e-6));
    run(&mut s, b"SYS4472 ", 0x32f, &[(0, 9)])?;
    assert!(s.age.weather.lights.is_empty());
    Ok(())
}

#[test]
fn leaf_drift_and_respawn_preserve_the_shared_rand_stream() -> Result<()> {
    for rev in [b"SYS4472 ", b"SYS4482J", b"SYS4485Q"] {
        let modern = rev != b"SYS4472 ";
        let mut s = State::default();
        s.age.weather.slots.insert(0, 77);
        run(&mut s, rev, 0x328, &[(0, 1), (3, 0), (0, 1)])?;
        let leaf = &mut s.age.weather.leaves[0];
        leaf.p = Vec3::new(0., 0.25, 1.);
        leaf.v = Vec3::new(0.125, -0.25, 0.);
        leaf.angles = Vec3::ZERO;
        let spin = leaf.spin;
        assert!(!s.age.advance_weather(16));
        assert!(s.age.advance_weather(1));
        let leaf = &s.age.weather.leaves[0];
        // At y == 0 there is no respawn yet. After 14 birth draws the next
        // two CRT rand() values end in 61 and 91.
        assert_eq!(leaf.p, Vec3::new(0.125, 0., 1.));
        assert_eq!(leaf.angles, spin);
        let drift = if modern {
            Vec3::ZERO
        } else {
            Vec3::new(0.00011, 0., 0.00041)
        };
        assert!(
            leaf.v
                .abs_diff_eq(Vec3::new(0.125, -0.25, 0.) + drift, 1e-7)
        );
        assert!(s.age.advance_weather(17));
        let leaf = &s.age.weather.leaves[0];
        // Draws 19, 20 and 21 end in 27, 36 and 91. Only D3D9 replaces y.
        let y = if modern { 1.8 } else { 5. };
        assert!(leaf.p.abs_diff_eq(Vec3::new(-2.3, y, 4.1), 1e-6));
        assert_eq!(leaf.file, 77);
        assert_eq!(s.age.extra.random(), 14771); // draw 33, shared with scripts
    }
    Ok(())
}

#[test]
fn effect_centres_shift_half_a_pixel_without_changing_the_projection_scale() -> Result<()> {
    const RAIN: u32 = 0x7100_0001;
    const SNOW: u32 = 0x7100_0002;
    for rev in [b"SYS4472 ", b"SYS4482J", b"SYS4485Q"] {
        let modern = rev != b"SYS4472 ";
        let mut s = State::default();
        weather(&mut s);
        s.age.weather.leaves.clear();
        // A narrow streak centred just left of x=4. Focal length 4, depth 6.
        s.age.weather.rain[0].p.x = -0.375;
        s.age.weather.rain[0].scale = 3.;
        run(&mut s, rev, 0x33d, &[(0, 90), (0, 1), (0, 100)])?;
        run(&mut s, rev, 0x32d, &[(0, 255), (0, 0xff0000)])?;
        assert_eq!(s.age.weather.ambient, Vec3::X);
        let layers = draw(&mut s);
        let column = if modern { 3 } else { 4 };
        let [r, g, b] = pixel(&layers, RAIN, column, 4)?;
        assert!(r > 80);
        assert_eq!(g, b);
        assert_eq!(g == r, modern);
        assert_eq!(pixel(&layers, RAIN, 7 - column, 4)?, [80; 3]);
        let vertices = &layers[&SNOW]["paint"]["frame"]["parts"][0]["vertices"];
        let centre = if modern { 4. } else { 4.5 };
        for (i, sign) in [(0usize, -1.), (2, 1.)] {
            let [x, y, _, _]: [f32; 4] = serde_json::from_value(vertices[i]["position"].clone())?;
            let expected = centre + sign * 4. / 6.;
            assert!((x - expected).abs() < 1e-6 && (y - expected).abs() < 1e-6);
        }
        let saved = serde_json::to_value(&s.age.weather)?;
        let mut loaded: Weather = serde_json::from_value(saved)?;
        loaded.inherit_device(&Weather::default());
        assert_eq!(loaded.d3d11, modern);
        run(&mut s, rev, 9, &[])?;
        assert_eq!(s.age.weather.d3d11, modern);
    }
    Ok(())
}
