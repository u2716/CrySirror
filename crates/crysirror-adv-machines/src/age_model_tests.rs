// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_image::gpu_raster as raster;

const X: &str = "xof 0303txt 0032
Frame root {
 FrameTransformMatrix {1;0;0;0; 0;1;0;0; 0;0;1;0; 0;0;4;1;;}
 Frame moving {
  Mesh { 3; -2;2;0;, 2;2;0;, 0;-2;0;; 1; 3;0;1;2;;
   MeshTextureCoords {3; 0;0;, 1;0;, 0.5;1;;}
   MeshMaterialList {1;1;0; Material{1;1;1;1;;0;0;0;0;;0;0;0;;}}
  }
 }
}";
fn cmd(s: &mut State, op: u32, args: &[i32]) -> Result<Output> {
    let n = 1 + args.len() as u32 * 2;
    let mut bytes = b"SYS4443 ".to_vec();
    for v in [8, 8, 4, 2, 0, 0, 28, 0, n, 0, n, 0, n, op]
        .into_iter()
        .chain(args.iter().flat_map(|&v| [0, v as u32]))
    {
        bytes.extend(v.to_le_bytes());
    }
    s.pc = 0;
    let out = Script::new(bytes)?.step(s)?;
    assert_eq!(s.pc, n);
    Ok(out)
}
fn draw(s: &mut State) -> Result<Layers> {
    let mut layers = Layers::new();
    s.age.draw_models(&mut layers, [32, 32])?;
    Ok(layers)
}
fn mount(s: &mut State, x: &str) -> Result<()> {
    assert!(matches!(cmd(s, 0x329, &[17, 2])?, Output::LoadMesh));
    s.age.weather.cache(17, Mesh::parse(x.as_bytes())?)?;
    cmd(s, 0x33d, &[90, 1, 32])?;
    cmd(s, 0x32d, &[255, 0xffffff])?;
    Ok(())
}
fn image(layer: &Value) -> Result<Vec<u8>> {
    let frame: MeshFrame = serde_json::from_value(layer["paint"]["frame"].clone())?;
    frame.validate()?;
    let part = &frame.parts[0];
    assert!(part.depth_test && part.depth_write);
    let pos = part
        .vertices
        .iter()
        .map(|v| {
            let [x, y, z, w] = v.position;
            [(x / 16. - 1.) * w, (1. - y / 16.) * w, z * w, w]
        })
        .collect::<Vec<_>>();
    let colors = part
        .vertices
        .iter()
        .map(|v| {
            assert_eq!(v.color, [1.; 4], "duplicate shader tint");
            v.varyings[1]
        })
        .collect::<Vec<_>>();
    let mut rgba = vec![0; 32 * 32 * 4];
    let state = raster::State {
        blend: raster::canvas_blend(1),
        color_write: true,
        stencil: raster::Stencil::Off,
        cull_back: false,
        scissor: None,
        viewport: [32, 32],
    };
    let mut dst = raster::Target {
        width: 32,
        height: 32,
        rgba: &mut rgba,
        stencil: None,
    };
    raster::draw(
        &mut dst,
        &state,
        raster::Primitive::Triangles,
        &pos,
        &colors,
        Some(&part.indices),
        &|v, _, _| Some(*v),
        &|| Ok(()),
    )?;
    Ok(rgba)
}
#[test]
fn model_slot_rebind_colour_and_world_change_drawn_pixels() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x330, &[7, 2])?;
    assert!(draw(&mut s)?.is_empty());
    mount(&mut s, X)?;
    cmd(&mut s, 0x203, &[7, 0, 90, 0x204060])?;
    cmd(&mut s, 0x332, &[7, 2, 500, -1])?;
    cmd(&mut s, 0x203, &[7, 0, 1, 0xffffff])?;
    let layers = draw(&mut s)?;
    let layer = &layers[&0x72000000];
    assert_eq!(layer["order"], json!([7, -3]));
    assert_eq!(layer["blend"], "opaque");
    let pixels = image(layer)?;
    let center = (16 * 32 + 16) * 4;
    assert_eq!(&pixels[center..center + 4], &[32, 64, 96, 255]);
    cmd(&mut s, 0x337, &[7, 2, 0, 0])?;
    let moved = image(&draw(&mut s)?[&0x72000000])?;
    assert_eq!(&moved[center..center + 4], &[0; 4]);
    assert_eq!(&moved[center + 32..center + 36], &[32, 64, 96, 255]);
    cmd(&mut s, 0x334, &[7])?;
    assert_eq!(image(&draw(&mut s)?[&0x72000000])?, pixels);
    cmd(&mut s, 0x32a, &[2])?;
    assert!(draw(&mut s)?.is_empty());
    mount(&mut s, X)?;
    assert_eq!(image(&draw(&mut s)?[&0x72000000])?, pixels);
    Ok(())
}

#[test]
fn model_pivot_axis_product_then_scale_and_translation_keep_object_independent() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x33b, &[7, 1, 0, 0])?;
    cmd(&mut s, 0x33e, &[7, 0, 0, 2, 90])?;
    cmd(&mut s, 0x33e, &[7, 1, 0, 0, 90])?;
    cmd(&mut s, 0x335, &[7, 100, 200, 300])?;
    cmd(&mut s, 0x337, &[7, 4, 5, 6])?;
    cmd(&mut s, 0x332, &[7, 1, -1, -1])?;
    cmd(&mut s, 0x330, &[7, 3])?;
    let m = &s.age.models.records[&7];
    assert_eq!(m.color, [255; 4]);
    assert!(
        m.world()
            .transform_point3(Vec3::X * 2.)
            .abs_diff_eq(Vec3::new(5., 5., 9.), 1e-4)
    );
    cmd(&mut s, 0x21d, &[7, 8])?;
    cmd(&mut s, 0x214, &[7, 8])?;
    assert!(!s.age.models.records.contains_key(&8));
    cmd(&mut s, 0x1f7, &[7, 1])?;
    assert!(s.age.models.is_empty());
    Ok(())
}

#[test]
fn model_axis_angle_replaces_after_scale_and_leaves_axis_product_intact() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x33e, &[7, 0, 0, 1, 90])?;
    cmd(&mut s, 0x335, &[7, 100, 200, 300])?;
    cmd(&mut s, 0x336, &[7, 0, 0, 1, 45])?;
    cmd(&mut s, 0x336, &[7, 2, 0, 0, 90])?;
    let point = |s: &State| s.age.models.records[&7].world().transform_point3(Vec3::X);
    assert!(point(&s).abs_diff_eq(Vec3::Z * 2., 1e-5));
    cmd(&mut s, 0x334, &[7])?;
    assert_eq!(point(&s), Vec3::X);
    Ok(())
}

#[test]
fn model_tracks_wait_for_first_draw_restart_and_finish_independently() -> Result<()> {
    let mut s = State::default();
    cmd(&mut s, 0x33a, &[7, 0, 10, 4, 0, 0])?;
    assert!(!s.age.models.records[&7].pending());
    cmd(&mut s, 0x330, &[7, 2])?;
    cmd(&mut s, 0x338, &[7, 50, 100, 300, 100, 100])?;
    cmd(&mut s, 0x339, &[7, 0, 200, 0, 0, 2, 180])?;
    cmd(&mut s, 0x33a, &[7, 0, 200, 4, 0, 0])?;
    s.age.advance_weather(500);
    assert!(draw(&mut s)?.is_empty());
    assert_eq!(s.age.models.records[&7].elapsed, None);
    assert!(!s.age.models.running(&s.age.weather));
    mount(&mut s, X)?;
    assert!(s.age.models.running(&s.age.weather));
    assert!(s.age.advance_weather(500));
    let first = image(&draw(&mut s)?[&0x72000000])?;
    let point = |s: &State| s.age.models.records[&7].world().transform_point3(Vec3::X);
    assert_eq!(point(&s), Vec3::X);
    assert!(s.age.advance_weather(100));
    let middle = image(&draw(&mut s)?[&0x72000000])?;
    assert_ne!(first, middle);
    assert!(point(&s).abs_diff_eq(Vec3::new(2., 2., 0.), 1e-5));
    s.age.models = serde_json::from_slice(&serde_json::to_vec(&s.age.models)?)?;
    assert_eq!(image(&draw(&mut s)?[&0x72000000])?, middle);
    cmd(&mut s, 0x244, &[])?;
    assert_eq!(image(&draw(&mut s)?[&0x72000000])?, first);
    s.age.advance_weather(150);
    draw(&mut s)?;
    assert!(s.age.models.records[&7].targets[0].is_none());
    assert!(s.age.models.running(&s.age.weather));
    s.age.advance_weather(50);
    draw(&mut s)?;
    assert!(!s.age.models.running(&s.age.weather));
    assert!(point(&s).abs_diff_eq(Vec3::X, 1e-5));
    assert_eq!(s.age.models.records[&7].translation, Vec3::X * 4.);
    Ok(())
}

#[test]
fn model_detached_motion_respects_service_flags_and_zero_duration() -> Result<()> {
    let mut s = State::default();
    mount(&mut s, X)?;
    cmd(&mut s, 0x330, &[7, 2])?;
    cmd(&mut s, 0x33a, &[7, 100, 0, 1, 0, 0])?;
    cmd(&mut s, 0x242, &[7, 1])?;
    assert!(!s.age.models.running(&s.age.weather));
    cmd(&mut s, 0x243, &[])?;
    assert!(s.age.models.records[&7].pending());
    s.age.models.force(6);
    assert!(s.age.models.records[&7].pending());
    s.age.models.force(4);
    assert_eq!(s.age.models.records[&7].translation, Vec3::X);
    cmd(&mut s, 0x33a, &[7, 10, 0, 0, 0, 0])?;
    assert!(s.age.models.running(&s.age.weather));
    draw(&mut s)?;
    s.age.advance_weather(9);
    draw(&mut s)?;
    assert_eq!(s.age.models.records[&7].translation, Vec3::X);
    s.age.advance_weather(1);
    draw(&mut s)?;
    assert_eq!(s.age.models.records[&7].translation, Vec3::ZERO);
    Ok(())
}

#[test]
fn model_slot_animation_advances_per_handle_and_loops_at_largest_key() -> Result<()> {
    let mut s = State::default();
    let x=format!("{X} AnimTicksPerSecond{{1000;}}
    AnimationSet Walk {{ Animation {{ {{moving}} AnimationKey {{ 2;2; 0;3;0;0;0;;,1000;3;2;0;0;;; }} }} }}");
    mount(&mut s, &x)?;
    cmd(&mut s, 0x330, &[7, 2])?;
    cmd(&mut s, 0x330, &[8, 2])?;
    assert!(s.age.advance_weather(250));
    let first = draw(&mut s)?;
    assert_eq!(s.age.weather.clocks[&2], 500);
    let x = |l: &Layers, id| {
        l[&id]["paint"]["frame"]["parts"][0]["vertices"][0]["position"][0]
            .as_f64()
            .unwrap()
    };
    assert!((x(&first, 0x72000000) - 10.).abs() < 1e-4);
    assert!((x(&first, 0x72000001) - 12.).abs() < 1e-4);
    s.age.advance_weather(250);
    let second = draw(&mut s)?;
    assert!((x(&second, 0x72000001) - 8.).abs() < 1e-4);
    cmd(&mut s, 0x1f6, &[])?;
    assert!(draw(&mut s)?.is_empty());
    Ok(())
}

#[test]
fn model_material_resolves_agf_in_catalog_and_binds_wrapped_uv() -> Result<()> {
    struct Files {
        binary: bool,
    }
    impl ClientStorage for Files {
        fn read(&self, p: &VfsPath) -> crysirror_core::Result<Vec<u8>> {
            assert_eq!(p.mount(), Mount::Asset);
            if p.relative() == "shape.x" {
                if self.binary {
                    return Ok(binary::mesh(true, Some(b"floor.BMP")));
                }
                return Ok(X
                    .replace("0;0;0;;}}", "0;0;0;; TextureFilename {\"floor.BMP\";} }}")
                    .into_bytes());
            }
            assert_eq!(p.relative(), "floor.agf");
            let mut bytes = b"ACGF".to_vec();
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(0u32.to_le_bytes());
            let mut header = [0u8; 56];
            header[20] = 1;
            header[24] = 1;
            header[30] = 24;
            for block in [&header[..], &[90, 60, 30, 0][..]] {
                let n = block.len() as u32;
                for len in [n, 0, n] {
                    bytes.extend(len.to_le_bytes());
                }
                bytes.extend_from_slice(block);
            }
            Ok(bytes)
        }
        fn list(&self, _: Mount, _: &str) -> crysirror_core::Result<Vec<String>> {
            Ok(vec!["shape.x".into(), "floor.agf".into()])
        }
        fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> crysirror_core::Result<()> {
            panic!()
        }
        fn remove(&self, _: &VfsPath) -> crysirror_core::Result<()> {
            panic!()
        }
    }
    let mut bytes = vec![0u8; 160];
    for (record, name) in bytes.chunks_exact_mut(80).zip(["SHAPE.X", "FLOOR.AGF"]) {
        record[..name.len()].copy_from_slice(name.as_bytes());
        record[72..76].copy_from_slice(&u32::MAX.to_le_bytes());
    }
    let catalog = Catalog {
        bytes,
        save_header: vec![],
        opened: Default::default(),
        appends: Default::default(),
        archives: 0,
        count: 2,
        records: 0,
    };
    let text = Mesh::load(&catalog, &Files { binary: false }, 0)?;
    let mesh = Mesh::load(&catalog, &Files { binary: true }, 0)?;
    assert_eq!(mesh.texture_ids, text.texture_ids);
    assert_eq!(mesh.images[&1].rgba, text.images[&1].rgba);
    assert_eq!(mesh.local, text.local);
    assert_eq!(&*mesh.images[&1].rgba, &[30, 60, 90, 255]);
    assert_eq!(mesh.texture_ids[&0], 1);
    let mut s = State::default();
    cmd(&mut s, 0x329, &[0, 2])?;
    cmd(&mut s, 0x330, &[7, 2])?;
    cmd(&mut s, 0x33d, &[90, 1, 32])?;
    s.age.weather.cache(0, mesh)?;
    assert!(draw(&mut s).is_err());
    s.age
        .weather
        .texture_paths
        .insert(1, "fixture/floor.agf".into());
    let result = draw(&mut s)?;
    let part = &result[&0x72000000]["paint"]["frame"]["parts"][0];
    assert_eq!(
        part["program"]["images"][0],
        json!({"asset":"fixture/floor.agf","repeat":true,"linear":true})
    );
    assert_eq!(part["vertices"][2]["uv"], json!([0.5, 1.0]));
    Ok(())
}

#[path = "age_model_binary_tests.rs"]
mod binary;

#[test]
fn cmo_leaves_light_vertex_color_keep_unsaturated_varyings_and_test_depth() -> Result<()> {
    let mut w = Weather {
        d3d11: true,
        view: Mat4::from_translation(Vec3::new(0., -2.5, 0.)),
        ambient: Vec3::ZERO,
        ..Weather::default()
    };
    w.lights.insert(
        0,
        Light {
            direction: -Vec3::Z * 2.,
            rgb: Vec3::X,
        },
    );
    w.effect.leaf = [255, 128, 255, 0];
    w.files.push(11);
    w.leaves.push(Leaf {
        p: Vec3::new(0., 2.5, 6.),
        scale: 2.,
        file: 11,
        v: Vec3::ZERO,
        angles: Vec3::ZERO,
        spin: Vec3::ZERO,
    });
    let mesh = Mesh {
        local: [(-1., 1.), (1., 1.), (0., -1.)]
            .map(|(x, y)| (Vec3::new(x, y, 0.), Vec3::Z, Vec2::new(x, y)))
            .to_vec(),
        colors: vec![[255, 255, 64, 128]; 3],
        triangles: vec![[0, 1, 2]],
        materials: vec![(Vec4::ZERO, Vec3::ZERO)],
        groups: vec![mesh::Group {
            frame: 0,
            material: 0,
            faces: 0..1,
        }],
        texture_ids: BTreeMap::from([(0, 5)]),
        ..Mesh::default()
    };
    w.cache(11, mesh)?;
    let mut layers = Layers::new();
    assert!(w.draw(&mut layers, &BTreeMap::new(), [32, 32]).is_err());
    w.texture_paths.insert(5, "test/leaf.dds".into());
    w.draw(&mut layers, &BTreeMap::new(), [32, 32])?;
    let layer = &layers[&0x7100_0003];
    let frame: MeshFrame = serde_json::from_value(layer["paint"]["frame"].clone())?;
    frame.validate()?;
    let part = &frame.parts[0];
    assert!(part.depth_write && part.depth_test);
    let image = &part.program.as_ref().unwrap().images[0];
    assert_eq!(image.asset.as_deref(), Some("test/leaf.dds"));
    assert!(image.repeat && image.linear);
    // White ambient, unnormalized direction, unit normal after scaling.
    // Vertex alpha survives despite 33F alpha zero. Mid-height gives fade 1.
    for v in &part.vertices {
        assert_eq!(v.varyings[0][..2], v.uv);
        assert_eq!(v.color, [1.; 4]);
        let want = [3., 128. / 255., 64. / 255., 128. / 255.];
        assert!(
            v.varyings[1]
                .into_iter()
                .zip(want)
                .all(|(a, b)| (a - b).abs() < 1e-5),
            "{v:?}"
        );
    }
    // 32D can darken an ordinary model without darkening the same mesh
    // in the leaf pass.
    let m = Model {
        translation: Vec3::Z * 6.,
        ..Default::default()
    };
    let projected = w.project_model(&m, &w.meshes[&11], 0, [32, 32])?;
    assert_eq!(projected.parts[0].vertices[0].varyings[1][1], 0.);
    Ok(())
}
