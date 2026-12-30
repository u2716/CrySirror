// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::managed::{Fields, Value as M};
use crate::native::{bind, gfx::SubMesh, session};
use crysirror_dotnet::clr::Value;

mod global;

#[test]
#[ignore = "installed Unity CoreModule and authored Texture2DMS shader"]
fn installed_multisample_raster_load_resolve_and_release() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, "UnityEngine.ComputeShader")?;
    let rt_name = "UnityEngine.RenderTexture";
    let rt = vm.find_type(asm, rt_name)?;
    let make = |vm: &mut Runtime, flags| -> anyhow::Result<_> {
        let obj = vm.new_object(&rt)?;
        let mut f = rendertexture::defaults(1, 1);
        props::set_field(&mut f, "m_Flags", M::Int(flags));
        let id = material::new_asset(&e, vm, obj, 84, "target", f)?;
        Ok((id, Value::Object(obj)))
    };
    let (source, src) = make(&mut vm, 0)?;
    let (target, dst) = make(&mut vm, 16)?;
    let (resolved, result) = make(&mut vm, 0)?;
    for (name, value) in [("set_antiAliasing", 2), ("set_bindTextureMS", 1)] {
        let method = vm.find_method(asm, rt_name, name, 1)?;
        vm.invoke(method, &[src.clone(), Value::I32(value)])?;
    }
    assert_eq!(rendertexture::msaa::count(&e, source)?, 2);
    assert!(rendertexture::msaa::bind_samples(&e, source)?);
    rendertexture::clear_color(&e, source, [0.; 4])?;
    let mesh = MeshData {
        positions: vec![
            Vec3::new(0., -1., 0.),
            Vec3::new(0., 1., 0.),
            Vec3::new(-1., 0., 0.),
        ],
        submeshes: vec![SubMesh {
            indices: vec![0, 1, 2],
            topology: 0,
            base_vertex: 0,
        }],
        ..Default::default()
    };
    let draw = Draw {
        trace: None,
        viewport: None,
        scissor: None,
        mesh: Arc::new(mesh),
        group: 0,
        model: Mat4::IDENTITY,
        shading: Shading::Surface {
            tint: Vec4::ONE,
            cutoff: 0.5,
        },
        brightness: 1.,
        scale: Vec2::ONE,
        offset: Vec2::ZERO,
        texture: None,
        cull: Cull::None,
    };
    submit(
        &e,
        source,
        2,
        vec![draw],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        Vec3::ZERO,
        false,
        1,
        1,
    )?;
    // D24_S8: reversed depth 0.5 rounds to 0x800000, leaving 0x7fffff
    // in the increasing-depth convention of the CPU rasterizer.
    let stored_half = 8_388_607. / 16_777_215.;
    {
        let g = e.gfx()?;
        assert_eq!(g.offscreen_depth[&source], [1., stored_half]);
        // bindTextureMS keeps the unresolved planes until explicitly resolved.
        assert_eq!(&*g.textures[&source].rgba, &[0; 4]);
    }
    let resolve = vm.find_method(asm, rt_name, "ResolveAntiAliasedSurface", 1)?;
    vm.invoke(resolve, &[src.clone(), result.clone()])?;
    assert_eq!(&*e.gfx()?.textures[&resolved].rgba, &[128; 4]);

    let int = vm.builtin("System.Int32");
    let signature = [
        int.clone(),
        int.clone(),
        vm.find_type(asm, "UnityEngine.Texture")?,
        int,
    ];
    let (attach, with_mip) = match vm.find_method_by_signature(&ty, "SetTexture", &signature) {
        Ok(m) => (m, true),
        Err(_) => (
            vm.find_method_by_signature(&ty, "SetTexture", &signature[..3])?,
            false,
        ),
    };
    let dispatch = vm.find_method(asm, "UnityEngine.ComputeShader", "Dispatch", 4)?;
    for (sample, expected) in [(1, 255), (0, 0)] {
        #[rustfmt::skip]
        let mut words = [
            0x50050u32,0,
            4<<24 | 2<<16 | 4<<11 | 88, 0x107002,0,0x5555,
            4<<24 | 3<<11 | 156, 0x11e002,0,0x5555,
            2<<24 | 104,1,4<<24 | 155,1,1,1,
            12<<24 | 46, 0x1000f2,0, 0x4002,0,0,0,0, 0x107e46,0, 0x4001,sample,
            6<<24 | 164, 0x11e0f2,0, 0x20e46,0x100e46,0,1<<24 | 62
        ];
        words[1] = words.len() as u32;
        let size = words[1] * 4;
        let code = [
            u32::from_le_bytes(*b"DXBC"),
            0,
            0,
            0,
            0,
            1,
            44 + size,
            1,
            36,
            u32::from_le_bytes(*b"SHEX"),
            size,
        ]
        .into_iter()
        .chain(words)
        .flat_map(u32::to_le_bytes)
        .collect();
        let resource = |name: &str| {
            M::Array(vec![M::Struct(Fields(vec![
                ("bindPoint".into(), M::Int(0)),
                ("name".into(), M::String(name.into())),
                ("texDimension".into(), M::Int(2)),
            ]))])
        };
        let kernel = Fields(vec![
            ("code".into(), M::Bytes(code)),
            ("name".into(), M::String("Fetch".into())),
            ("textures".into(), resource("Source")),
            ("outBuffers".into(), resource("Destination")),
        ]);
        let obj = vm.new_object(&ty)?;
        material::new_asset(
            &e,
            &mut vm,
            obj,
            72,
            "load",
            Fields(vec![("kernels".into(), M::Array(vec![M::Struct(kernel)]))]),
        )?;
        let shader = Value::Object(obj);
        for (name, value) in [("Source", &src), ("Destination", &dst)] {
            let pid = e.gfx()?.property_id(name);
            let mut args = vec![
                shader.clone(),
                Value::I32(0),
                Value::I32(pid),
                value.clone(),
            ];
            if with_mip {
                args.push(Value::I32(0));
            }
            vm.invoke(attach.clone(), &args)?;
        }
        vm.invoke(
            dispatch.clone(),
            &[
                shader,
                Value::I32(0),
                Value::I32(1),
                Value::I32(1),
                Value::I32(1),
            ],
        )?;
        assert_eq!(&*e.gfx()?.textures[&target].rgba, &[expected; 4]);
    }
    // Resolve is a queued command. Read the source at execution, not recording.
    let cmd_name = "UnityEngine.Rendering.CommandBuffer";
    if let Ok(record) = vm.find_method(asm, cmd_name, "ResolveAntiAliasedSurface", 2) {
        let cmd_type = vm.find_type(asm, cmd_name)?;
        let list = Value::Object(vm.new_object(&cmd_type)?);
        vm.invoke(
            vm.find_method(asm, cmd_name, ".ctor", 0)?,
            std::slice::from_ref(&list),
        )?;
        vm.invoke(record, &[list.clone(), src.clone(), result])?;
        rendertexture::clear_color(&e, source, [0.25; 4])?;
        assert_eq!(&*e.gfx()?.textures[&resolved].rgba, &[128; 4]);
        vm.invoke(
            vm.find_method(asm, "UnityEngine.Graphics", "ExecuteCommandBuffer", 1)?,
            &[list],
        )?;
        assert_eq!(&*e.gfx()?.textures[&resolved].rgba, &[64; 4]);
    } else {
        eprintln!("CommandBuffer.ResolveAntiAliasedSurface absent in this API");
        rendertexture::clear_color(&e, source, [0.25; 4])?;
    }
    assert!(
        e.gfx()?.offscreen_samples[&source]
            .planes
            .iter()
            .all(|p| *p.rgba == [64; 4])
    );
    // A whole-surface blit must update every sample, including when it
    // reuses the source bytes. It must not change the depth samples.
    rendertexture::clear_color(&e, resolved, [0.75; 4])?;
    bind::graphics::blit(&e, Some(resolved), Some(source), Vec2::ONE, Vec2::ZERO)?;
    let explicit = vm.find_method(asm, rt_name, "ResolveAntiAliasedSurface", 0)?;
    vm.invoke(explicit, std::slice::from_ref(&src))?;
    {
        let g = e.gfx()?;
        assert_eq!(&*g.textures[&source].rgba, &[191; 4]);
        assert_eq!(g.offscreen_depth[&source], [1., stored_half]);
    }
    let release = vm.find_method(asm, rt_name, "Release", 0)?;
    vm.invoke(release, &[src])?;
    assert!(!e.gfx()?.offscreen_samples.contains_key(&source));
    Ok(())
}
#[test]
#[ignore = "installed Unity SystemInfo API"]
fn installed_multisample_device_checks_descriptor() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let query = vm.find_method(
        asm,
        "UnityEngine.SystemInfo",
        "GetRenderTextureSupportedMSAASampleCount",
        1,
    )?;
    let ty = vm.find_type(asm, "UnityEngine.RenderTextureDescriptor")?;
    for (requested, format, dim, flags, expected) in [
        (4, 8, 2, 0, 4),
        (2, 4, 2, 2048, 2),
        (8, 8, 2, 0, 8),
        (4, 52, 2, 0, 1),
        (4, 8, 2, 16, 1),
        (4, 8, 5, 0, 1),
        (1, 8, 2, 0, 1),
    ] {
        let Value::Struct(mut desc) = vm.default_value(&ty)? else {
            anyhow::bail!("RenderTextureDescriptor layout")
        };
        for f in vm.instance_fields(&ty)? {
            let field = vm.assembly(f.assembly)?.field(f.token)?.name.as_str();
            let v = match field {
                "<width>k__BackingField" | "<height>k__BackingField" => 128,
                "<msaaSamples>k__BackingField" => requested,
                "_graphicsFormat" => format,
                "<dimension>k__BackingField" => dim,
                "<volumeDepth>k__BackingField" => 1,
                "_flags" => flags,
                _ => continue,
            };
            desc.fields.insert(f, Value::I32(v));
        }
        assert_eq!(
            vm.invoke(query.clone(), &[Value::Struct(desc)])?
                .unwrap()
                .as_i32()?,
            expected,
            "samples={requested}, format={format}, dimension={dim}, flags={flags}"
        );
    }
    Ok(())
}

pub(crate) fn draw_stencil_edge(e: &Engine, target: i32) -> R<()> {
    let rect = |lo, hi, reference| {
        let ui = ui_default::Ui::new(
            &e.unity_version,
            false,
            &MaterialData::default(),
            |name| match name {
                "_StencilOp" => Some(2.),
                "_Stencil" => Some(reference),
                "_ColorMask" => Some(0.),
                _ => None,
            },
            |_, default| default,
        );
        let mesh = MeshData {
            positions: vec![
                Vec3::new(lo, -1., 0.),
                Vec3::new(lo, 1., 0.),
                Vec3::new(hi, 1., 0.),
                Vec3::new(hi, -1., 0.),
            ],
            submeshes: vec![SubMesh {
                indices: vec![0, 1, 2, 0, 2, 3],
                topology: 0,
                base_vertex: 0,
            }],
            ..Default::default()
        };
        Draw {
            trace: None,
            viewport: None,
            scissor: None,
            mesh: Arc::new(mesh),
            group: 0,
            model: Mat4::IDENTITY,
            shading: Shading::Ui(ui),
            brightness: 1.,
            scale: Vec2::ONE,
            offset: Vec2::ZERO,
            texture: None,
            cull: Cull::None,
        }
    };
    // The vertical edge runs through pixel column 3. Sample locations
    // on opposite sides of the edge must retain distinct stencil bits.
    rendertexture::clear_color(e, target, [0.; 4])?;
    submit(
        e,
        target,
        2,
        vec![rect(-1., -0.125, 2.), rect(-0.125, 1., 128.)],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        Vec3::ZERO,
        false,
        8,
        8,
    )
}

#[test]
fn unorm_depth_reads_preserve_codes_at_both_ends_and_halfway() {
    for (precision, max) in [(Depth::D16, 65_535u32), (Depth::D24, 16_777_215)] {
        let normalized = |n: u32| n as f32 / max as f32;
        for code in [0, 1, 2, max / 2, max / 2 + 1, max - 2, max - 1, max] {
            let forward = normalized(max - code);
            assert_eq!(precision.raster(forward), forward);
            assert_eq!(precision.shader(forward), normalized(code));
        }
        assert_eq!(precision.raster(0.5), normalized(max / 2));
        assert_eq!(
            precision.shader(precision.raster(0.5)),
            normalized(max / 2 + 1)
        );
        assert_eq!(precision.raster(-1.), 0.);
        assert_eq!(precision.raster(2.), 1.);
    }
}

#[test]
fn unorm_depth_quantizes_before_less_equal_and_color_write() -> R<()> {
    let e = session::empty_engine_for_target("2019.4.9f1", [1, 1], Some(24));
    let white = texture(&e, None)?;
    let mesh = Arc::new(MeshData {
        positions: vec![Vec3::new(-1., -1., 0.), Vec3::new(1., -1., 0.), Vec3::Y],
        submeshes: vec![SubMesh {
            indices: vec![0, 1, 2],
            ..Default::default()
        }],
        ..Default::default()
    });
    for (format, expected) in [
        (Depth::D16, [0, 0, 255, 255]),
        (Depth::D24, [0, 255, 0, 255]),
        (Depth::D32, [255, 0, 0, 255]),
    ] {
        let mut pixel = Pixels {
            width: 1,
            height: 1,
            rgba: vec![0; 4].into(),
            revision: 0,
        };
        let mut depth = [1.];
        // Three successively farther planes at 0.25, 0.25 + 2^-25 and
        // 0.25 + 2^-24. All map to one D16 code, only the first pair
        // share a D24 code, and D32 distinguishes all three.
        for (step, tint) in [Vec4::X, Vec4::Y, Vec4::Z].into_iter().enumerate() {
            let clip_z = -0.5 + step as f32 / 16_777_216.;
            let draw = Draw {
                trace: None,
                viewport: None,
                scissor: None,
                mesh: mesh.clone(),
                group: 0,
                model: Mat4::from_translation(Vec3::Z * clip_z),
                shading: Shading::Surface {
                    tint: tint + Vec4::W,
                    cutoff: 0.5,
                },
                brightness: 1.,
                scale: Vec2::ONE,
                offset: Vec2::ZERO,
                texture: None,
                cull: Cull::None,
            };
            draw.draw(
                Mat4::IDENTITY,
                Mat4::IDENTITY,
                Vec3::ZERO,
                &mut pixel,
                &mut depth,
                &mut [],
                &white,
                false,
                [0.; 2],
                format,
            )?;
        }
        assert_eq!(&*pixel.rgba, &expected, "{format:?}");
    }
    Ok(())
}

/// Fetch two samples of two adjacent pixels into one float4. Single-sample
/// textures duplicate each lane pair. Always swizzle depth from .x.
fn depth_probe_kernel(multisampled: bool) -> Fields {
    let resource: u32 = if multisampled { 2 << 16 | 4 << 11 } else { 3 << 11 };
    #[rustfmt::skip]
    let mut words = vec![
        0x50050u32, 0,
        4 << 24 | resource | 88, 0x107002, 0, 0x5555,
        4 << 24 | 3 << 11 | 156, 0x11e002, 0, 0x5555,
        2 << 24 | 104, 1, 4 << 24 | 155, 1, 1, 1,
    ];
    for lane in 0..4u32 {
        let mask = 0x100002 | (0x10 << lane);
        words.extend([
            if multisampled { 12 << 24 | 46 } else { 10 << 24 | 45 },
            mask,
            0,
            0x4002,
            lane / 2,
            0,
            0,
            0,
            0x107006,
            0,
        ]);
        if multisampled {
            words.extend([0x4001, lane % 2]);
        }
    }
    words.extend([
        6 << 24 | 164,
        0x11e0f2,
        0,
        0x20e46,
        0x100e46,
        0,
        1 << 24 | 62,
    ]);
    words[1] = words.len() as u32;
    let size = words[1] * 4;
    let code = [
        u32::from_le_bytes(*b"DXBC"),
        0,
        0,
        0,
        0,
        1,
        44 + size,
        1,
        36,
        u32::from_le_bytes(*b"SHEX"),
        size,
    ]
    .into_iter()
    .chain(words)
    .flat_map(u32::to_le_bytes)
    .collect();
    let resource = |name: &str| {
        M::Array(vec![M::Struct(Fields(vec![
            ("bindPoint".into(), M::Int(0)),
            ("name".into(), M::String(name.into())),
            ("texDimension".into(), M::Int(2)),
        ]))])
    };
    Fields(vec![
        ("code".into(), M::Bytes(code)),
        ("name".into(), M::String("DepthProbe".into())),
        ("textures".into(), resource("Depth")),
        ("outBuffers".into(), resource("Result")),
    ])
}

#[test]
#[ignore = "installed Unity CoreModule with RenderTextureSubElement and a synthetic DXBC depth probe"]
fn installed_multisample_depth_dispatch_and_deferred_clear() -> anyhow::Result<()> {
    depth_dispatch(32, 93, [0.625, 0.875, 0.125, 0.375], 0.5)
}

#[test]
#[ignore = "installed Unity CoreModule with RenderTextureSubElement"]
fn installed_multisample_d16_dispatch_and_deferred_clear() -> anyhow::Result<()> {
    let codes = [40_959., 57_343., 8_192., 24_576.];
    depth_dispatch(16, 90, codes.map(|v| v / 65_535.), 32_768. / 65_535.)
}

#[test]
#[ignore = "installed Unity CoreModule with RenderTextureSubElement"]
fn installed_multisample_d24_dispatch_and_deferred_clear() -> anyhow::Result<()> {
    let codes = [10_485_759., 14_680_063., 2_097_152., 6_291_456.];
    depth_dispatch(
        24,
        92,
        codes.map(|v| v / 16_777_215.),
        8_388_608. / 16_777_215.,
    )
}

fn depth_dispatch(bits: i64, format: i64, slope: [f32; 4], midpoint: f32) -> anyhow::Result<()> {
    depth_probe(bits, format, slope, midpoint, false)
}

fn draw_slope(e: &Engine, id: i32) -> R<()> {
    rendertexture::clear_color(e, id, [0.; 4])?;
    // z_clip = x_clip. With w = 1, the internal near-to-far depth is
    // screen_x / 2. D3D 2x samples have x offsets +1/4, -1/4 in that order.
    let mesh = MeshData {
        positions: vec![
            Vec3::new(-1., -1., -1.),
            Vec3::new(-1., 1., -1.),
            Vec3::new(1., 1., 1.),
            Vec3::new(1., -1., 1.),
        ],
        submeshes: vec![SubMesh {
            indices: vec![0, 1, 2, 0, 2, 3],
            ..Default::default()
        }],
        ..Default::default()
    };
    let draw = Draw {
        trace: None,
        viewport: None,
        scissor: None,
        mesh: Arc::new(mesh),
        group: 0,
        model: Mat4::IDENTITY,
        shading: Shading::Surface {
            tint: Vec4::ONE,
            cutoff: 0.5,
        },
        brightness: 1.,
        scale: Vec2::ONE,
        offset: Vec2::ZERO,
        texture: None,
        cull: Cull::None,
    };
    submit(
        e,
        id,
        2,
        vec![draw],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        Vec3::ZERO,
        false,
        2,
        1,
    )
}

fn depth_probe(bits: i64, format: i64, slope: [f32; 4], midpoint: f32, global_view: bool) -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let source = vm.new_object(&rt)?;
    let mut f = rendertexture::defaults(2, 1);
    for (k, v) in [
        ("m_AntiAliasing", 2),
        ("m_Flags", 2048),
        ("m_Depth", bits),
        ("m_DepthStencilFormat", format),
    ] {
        props::set_field(&mut f, k, M::Int(v));
    }
    let id = material::new_asset(&e, &mut vm, source, 84, "slope", f)?;
    draw_slope(&e, id)?;
    // The symmetric slope has the same four values in forward Z, stored
    // plane-major instead of the probe's pixel-major ordering.
    assert_eq!(
        e.gfx()?.offscreen_depth[&id],
        [slope[3], slope[1], slope[2], slope[0]]
    );

    let dest = vm.new_object(&rt)?;
    let mut f = rendertexture::defaults(1, 1);
    props::set_field(&mut f, "m_Flags", M::Int(16));
    props::set_field(&mut f, "m_GraphicsFormat", M::Int(52)); // RGBA32 float
    let out = material::new_asset(&e, &mut vm, dest, 84, "depth result", f)?;
    let cs = vm.find_type(asm, "UnityEngine.ComputeShader")?;
    let obj = vm.new_object(&cs)?;
    let kernels = M::Array(vec![M::Struct(depth_probe_kernel(true))]);
    material::new_asset(
        &e,
        &mut vm,
        obj,
        72,
        "probe",
        Fields(vec![("kernels".into(), kernels)]),
    )?;
    let int = vm.builtin("System.Int32");
    let element = vm.find_type(asm, "UnityEngine.Rendering.RenderTextureSubElement")?;
    let attach = vm.find_method_by_signature(
        &cs,
        "SetTexture",
        &[int.clone(), int.clone(), rt, int, element],
    )?;
    for (name, texture, sub_element) in [("Depth", source, 1), ("Result", dest, 0)] {
        let pid = e.gfx()?.property_id(name);
        vm.invoke(
            attach.clone(),
            &[
                Value::Object(obj),
                Value::I32(0),
                Value::I32(pid),
                Value::Object(texture),
                Value::I32(0),
                Value::I32(sub_element),
            ],
        )?;
    }
    let dispatch = vm.find_method(asm, "UnityEngine.ComputeShader", "Dispatch", 4)?;
    let probe = |vm: &mut Runtime| -> anyhow::Result<[f32; 4]> {
        vm.invoke(
            dispatch.clone(),
            &[
                Value::Object(obj),
                Value::I32(0),
                Value::I32(1),
                Value::I32(1),
                Value::I32(1),
            ],
        )?;
        let (bytes, dims) = bind::readback::capture(&e, out, 0, None, None)?
            .ok_or_else(|| anyhow::anyhow!("missing typed depth-probe output"))?;
        assert_eq!(dims, [1, 1, 1]);
        assert_eq!(bytes[0].len(), 16);
        Ok(std::array::from_fn(|i| {
            f32::from_le_bytes(bytes[0].as_chunks::<4>().0[i])
        }))
    };
    // Unity's D3D11 depth resource is near=1, far=0. Observing the
    // unresolved color or pixel-center depth cannot produce these values.
    assert_eq!(probe(&mut vm)?, slope);
    if global_view {
        return global::verify(&e, &mut vm, Value::Object(obj), Value::Object(source), out, slope, probe);
    }
    assert!(bind::srp::targets::execute(
        &e,
        &mut vm,
        "SetRenderTarget",
        &[Value::Object(source)],
        &[],
        None,
    )?);
    const CB: &str = "UnityEngine.Rendering.CommandBuffer";
    let cb = vm.find_type(asm, CB)?;
    let list = Value::Object(vm.new_object(&cb)?);
    vm.invoke(
        vm.find_method(asm, CB, ".ctor", 0)?,
        std::slice::from_ref(&list),
    )?;
    let color = e.layouts.new_color(&mut vm, [0.; 4])?;
    vm.invoke(
        vm.find_method(asm, CB, "ClearRenderTarget", 3)?,
        &[list.clone(), Value::I32(1), Value::I32(0), color],
    )?;
    assert_eq!(
        probe(&mut vm)?,
        slope,
        "recording must not clear the attachment"
    );
    vm.invoke(
        vm.find_method(asm, "UnityEngine.Graphics", "ExecuteCommandBuffer", 1)?,
        std::slice::from_ref(&list),
    )?;
    assert_eq!(
        probe(&mut vm)?,
        [0.; 4],
        "all samples must be at the far plane"
    );
    // Check a non-endpoint clear in both the stored samples and the shader.
    // Reversing a rounded forward value would choose the wrong half-way code.
    vm.invoke(
        vm.find_method(asm, CB, "Clear", 0)?,
        std::slice::from_ref(&list),
    )?;
    let boolean = vm.builtin("System.Boolean");
    let color_type = vm.find_type(asm, "UnityEngine.Color")?;
    let single = vm.builtin("System.Single");
    let clear = vm.find_method_by_signature(
        &cb,
        "ClearRenderTarget",
        &[boolean.clone(), boolean, color_type, single],
    )?;
    let color = e.layouts.new_color(&mut vm, [0.; 4])?;
    vm.invoke(
        clear,
        &[
            list.clone(),
            Value::I32(1),
            Value::I32(0),
            color,
            Value::F32(0.5),
        ],
    )?;
    vm.invoke(
        vm.find_method(asm, "UnityEngine.Graphics", "ExecuteCommandBuffer", 1)?,
        &[list],
    )?;
    let stored = match bits {
        16 => 32_767. / 65_535.,
        24 => 8_388_607. / 16_777_215.,
        _ => 0.5,
    };
    assert_eq!(e.gfx()?.offscreen_depth[&id], [stored; 4]);
    assert_eq!(probe(&mut vm)?, [midpoint; 4]);
    assert!(
        e.gfx()?.offscreen_samples[&id]
            .planes
            .iter()
            .all(|p| *p.rgba == [255; 8])
    );
    Ok(())
}
