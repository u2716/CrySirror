// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::managed::Value as M;
use crate::native::{
    bind::{self, compute, readback},
    gfx::BufferRange,
    session,
};
use crysirror_dotnet::clr::Runtime;

pub(in crate::native::bind::compute) fn constant(
    e: &Engine,
    id: i32,
    vm: &mut Runtime,
    key: &str,
    words: Vec<f32>,
) -> anyhow::Result<()> {
    let p = compute::new_buffer(e, vm, words.len() as i32, 4, 8)?;
    let (addr, _) = compute::batch_range(e, p as u32, 0, 0)?;
    vm.write_native(
        addr,
        &words
            .iter()
            .copied()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    let mut gfx = e.gfx()?;
    let prop = gfx.property_id(key);
    gfx.compute_constants.insert(
        (id, prop),
        BufferRange {
            buffer: p,
            offset: 0,
            size: words.len() * 4,
        },
    );
    Ok(())
}

#[test]
#[ignore = "installed Unity CoreModule, authored SM5 program"]
fn installed_volume_dispatch_preserves_depth_and_mips() -> anyhow::Result<()> {
    use crate::managed::Fields;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, compute::CS)?;
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let tint = vm.builtin("System.Int32");
    let texture = vm.find_type(asm, "UnityEngine.Texture")?;
    let signature = [tint.clone(), tint.clone(), texture, tint.clone()];
    let (attach, with_mip) = match vm.find_method_by_signature(&ty, "SetTexture", &signature) {
        Ok(m) => (m, true),
        Err(_) => (
            vm.find_method_by_signature(&ty, "SetTexture", &signature[..3])?,
            false,
        ),
    };
    let run = vm.find_method(asm, compute::CS, "Dispatch", 4)?;
    let make = |vm: &mut Runtime| -> anyhow::Result<_> {
        let obj = vm.new_object(&rt)?;
        let mut f = rendertexture::defaults(2, 2);
        for (key, value) in [
            ("m_Dimension", 3),
            ("m_VolumeDepth", 5),
            ("m_GraphicsFormat", 52),
            ("m_Flags", 17),
        ] {
            props::set_field(&mut f, key, M::Int(value));
        }
        let id = material::new_asset(&e, vm, obj, 84, "volume", f)?;
        assert_eq!(material::mips::count(&e, id)?, 3);
        Ok((Value::Object(obj), id))
    };
    let (src, input) = make(&mut vm)?;
    let (dst, target) = make(&mut vm)?;
    // Distinct values in every mip and depth slice; w is the SRV LOD.
    for mip in 0..3 {
        let prop = e.gfx()?.property_id("_Seed");
        e.gfx()?.compute_textures.insert(
            (1, 0, prop),
            Binding::Direct {
                id: input,
                mip,
                element: 0,
            },
        );
        assert!(View::resolve(&e, 1, 0, "_Seed", 5, true).is_err());
        let view = View::resolve(&e, 1, 0, "_Seed", 3, true)?;
        let mut image = view.snapshot(&e, true, &mut 320)?;
        assert_eq!(image.levels[0].len(), [20, 2, 1][mip as usize]);
        for (i, v) in image.levels[0].iter_mut().enumerate() {
            *v = [(10. * mip as f32 + i as f32).to_bits(); 4];
        }
        view.publish(&e, image)?;
    }
    // CS 5.0: [numthreads(1,1,2)] dst[id] = src.Load(int4(0,0,1,1)).
    let mut words = vec![
        0x50050u32,
        0,
        4 << 24 | 5 << 11 | 88,
        1 << 20 | 7 << 12 | 2,
        0,
        0x5555,
        2 << 24 | 104,
        1,
        4 << 24 | 5 << 11 | 156,
        1 << 20 | 30 << 12 | 2,
        0,
        0x5555,
        4 << 24 | 155,
        1,
        1,
        2,
        10 << 24 | 45,
        1 << 20 | 0xf2,
        0,
        4 << 12 | 2,
        0,
        0,
        1,
        1,
        1 << 20 | 7 << 12 | 0xe46,
        0,
        6 << 24 | 164,
        1 << 20 | 30 << 12 | 0xf2,
        0,
        32 << 12 | 0xe46,
        1 << 20 | 0xe46,
        0,
        1 << 24 | 62,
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
            ("texDimension".into(), M::Int(3)),
        ]))])
    };
    let kernel = Fields(vec![
        ("code".into(), M::Bytes(code)),
        ("name".into(), M::String("Copy".into())),
        ("textures".into(), resource("_In")),
        ("outBuffers".into(), resource("_Out")),
    ]);
    let obj = vm.new_object(&ty)?;
    material::new_asset(
        &e,
        &mut vm,
        obj,
        72,
        "transfer",
        Fields(vec![("kernels".into(), M::Array(vec![M::Struct(kernel)]))]),
    )?;
    let shader = Value::Object(obj);
    for (name, value, mip) in [("_In", src, 2), ("_Out", dst, 1)] {
        let pid = e.gfx()?.property_id(name);
        let mut args = vec![shader.clone(), Value::I32(0), Value::I32(pid), value];
        if with_mip {
            args.push(Value::I32(mip));
        }
        vm.invoke(attach.clone(), &args)?;
    }
    vm.invoke(
        run,
        &[
            shader,
            Value::I32(0),
            Value::I32(1),
            Value::I32(1),
            Value::I32(1),
        ],
    )?;
    let mip = i32::from(with_mip);
    let level = stored(&e, target, mip)?.expect("written UAV mip");
    let (data, dims) = level.capture(None, Some(20))?.unwrap();
    if with_mip {
        assert_eq!(dims, [1, 1, 2]);
        assert_eq!(data, vec![11f32.to_le_bytes().repeat(4); 2]);
    } else {
        assert_eq!(dims, [2, 2, 5]);
        let mut expected = vec![vec![0; 64]; 5];
        for slice in &mut expected[..2] {
            slice[32..48].copy_from_slice(&11f32.to_le_bytes().repeat(4));
        }
        assert_eq!(data, expected);
    }
    assert!(stored(&e, target, 1 - mip)?.is_none());
    assert!(
        level
            .capture(Some([0, 1, 0, 1, dims[2], 1]), None)?
            .is_none()
    );
    Ok(())
}

#[test]
#[ignore = "requires installed DXBC compute assets and original Mono module"]
fn original_hdrp_texture_dispatch() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, compute::CS)?;
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let tint = vm.builtin("System.Int32");
    let texture = vm.find_type(asm, "UnityEngine.Texture")?;
    let attach = vm.find_method_by_signature(
        &ty,
        "SetTexture",
        &[tint.clone(), tint.clone(), texture, tint.clone()],
    )?;
    let run = vm.find_method(asm, compute::CS, "Dispatch", 4)?;
    let mut make = |array: bool| -> anyhow::Result<_> {
        let obj = vm.new_object(&rt)?;
        let mut f = rendertexture::defaults(2, 2);
        for (field, n) in [
            ("m_Dimension", if array { 5 } else { 2 }),
            ("m_VolumeDepth", if array { 2 } else { 1 }),
            ("m_GraphicsFormat", 52),
            ("m_Flags", 16),
        ] {
            props::set_field(&mut f, field, M::Int(n));
        }
        let id = material::new_asset(&e, &mut vm, obj, 84, "target", f)?;
        Ok((Value::Object(obj), id))
    };
    let (_, half_id) = make(true)?;
    props::update_fields(&e, half_id, |f| {
        props::set_field(f, "m_GraphicsFormat", M::Int(46));
        props::set_field(f, "m_Flags", M::Int(17));
    })?;
    let bind = |mip, element| -> anyhow::Result<View> {
        {
            let mut g = e.gfx()?;
            let p = g.property_id("_TestArray");
            g.compute_textures.insert(
                (123, 4, p),
                Binding::Direct {
                    id: half_id,
                    mip,
                    element,
                },
            );
        }
        Ok(View::resolve(&e, 123, 4, "_TestArray", 5, true)?)
    };
    assert!(bind(0, 1).is_err());
    assert!(bind(0, 2).is_err());
    assert!(bind(2, 3).is_err());
    let preview = bind(0, 3)?.snapshot(&e, true, &mut 128)?;
    assert!(!e.gfx()?.textures.contains_key(&half_id));
    assert_eq!(preview.levels[0].len(), 8);
    rendertexture::ensure_pixels(&e, half_id)?;
    assert_eq!(
        bind(0, 0)?.snapshot(&e, true, &mut 128)?.levels[0],
        preview.levels[0]
    );
    rendertexture::clear_color(&e, half_id, [1.0004, -3., 2., 0.])?;
    let mip = bind(1, 3)?;
    let mut copy = mip.snapshot(&e, true, &mut 32)?;
    copy.levels[0][1] = [4., -6., 0., 0.].map(f32::to_bits);
    mip.publish(&e, copy)?;
    let (raw, dims) = readback::capture(&e, half_id, 0, None, None)?.unwrap();
    assert_eq!(dims, [2, 2, 2]);
    assert_eq!(raw, vec![[0, 60, 0, 194].repeat(4); 2]);
    let (raw, dims) = readback::capture(&e, half_id, 1, None, Some(20))?.unwrap();
    assert_eq!(dims, [1, 1, 2]);
    assert_eq!(
        raw[1],
        [4f32, -6., 0., 1.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>()
    );
    {
        let mut g = e.gfx()?;
        let key = g.property_id("_TestArray");
        let tex = g.property_id("_GlobalArray");
        g.compute_textures
            .insert((123, 4, key), Binding::Global(tex));
        g.global_textures.insert("_GlobalArray".to_owned(), half_id);
    }
    let read = View::resolve(&e, 123, 4, "_TestArray", 5, false)?;
    assert!(read.snapshot(&e, false, &mut 159).is_err());
    let data = read.snapshot(&e, false, &mut 160)?;
    assert_eq!(data.levels[0], vec![[1., -3., 0., 1.].map(f32::to_bits); 8]);
    assert_eq!(data.levels[1][1], [4., -6., 0., 1.].map(f32::to_bits));
    let (src, sid) = make(true)?;
    let (dst, did) = make(true)?;
    let (exposure, xid) = make(false)?;
    let write = |id, values: Vec<[f32; 4]>| {
        let view = View {
            id,
            mip: 0,
            kind: cs::ImageKind::Array(2),
            channels: 4,
            encoding: cs::Encoding::Float,
            render: true,
            element: 0,
        };
        view.publish(
            &e,
            cs::Image {
                width: 2,
                height: 2,
                kind: cs::ImageKind::Array(2),
                channels: 4,
                encoding: cs::Encoding::Float,
                levels: vec![values.iter().map(|p| p.map(f32::to_bits)).collect()],
            },
        )
    };
    let source: Vec<_> = (0..8).map(|i| [i as f32 * 0.5, 2., -1., 3.]).collect();
    let mut seen = [false; 8];
    for (case, k, fields) in compute::kernel::tests::original_programs(&[
        ("Exposure", "KReset"),
        ("ApplyExposure", "KMain"),
        ("GTAOCopyHistory", "GTAODenoise_CopyHistory"),
        ("DepthOfFieldCoC", "KMainManual"),
        ("NaNKiller", "KMain"),
        ("Exposure", "KFixedExposure"),
        ("Exposure", "KManualCameraExposure"),
        ("DepthOfFieldMipSafe", "KMain"),
    ])? {
        let exposure_out = matches!(case, 0 | 5 | 6);
        let cbuffer = if matches!(case, 5 | 6) {
            use compute::kernel::{name, record, select, table};
            let variant = select(record(&table(&fields).unwrap()[k]).unwrap(), &[], &[]).unwrap();
            let entries = variant.array("cbs").unwrap();
            assert_eq!(entries.len(), 1);
            Some(name(record(&entries[0]).unwrap()).unwrap().to_owned())
        } else {
            None
        };
        let obj = vm.new_object(&ty)?;
        let id = material::new_asset(&e, &mut vm, obj, 72, "compute", fields)?;
        let shader = Value::Object(obj);
        let kernel = Value::I32(k as i32);
        let set = |vm: &mut Runtime, key: &str, v: &Value| -> anyhow::Result<()> {
            let pid = e.gfx()?.property_id(key);
            vm.invoke(
                attach.clone(),
                &[
                    shader.clone(),
                    kernel.clone(),
                    Value::I32(pid),
                    v.clone(),
                    Value::I32(0),
                ],
            )?;
            Ok(())
        };
        let dispatch = |vm: &mut Runtime| {
            vm.invoke(
                run.clone(),
                &[
                    shader.clone(),
                    kernel.clone(),
                    Value::I32(1),
                    Value::I32(1),
                    Value::I32(if exposure_out { 1 } else { 2 }),
                ],
            )
        };
        let mut input = source.clone();
        if case == 4 {
            input[4][0] = f32::NAN;
            input[7][1] = f32::NEG_INFINITY;
        }
        write(sid, input.clone())?;
        write(did, vec![[101.; 4]; 8])?;
        let output = if exposure_out { xid } else { did };
        if !exposure_out {
            set(
                &mut vm,
                if case == 3 {
                    "_CameraDepthTexture"
                } else {
                    "_InputTexture"
                },
                &src,
            )?;
        }
        if let Some(key) = cbuffer {
            // EV compensation 1. Fixed EV 4. Manual EV log2(4*4/2 * 100/100) = 3.
            constant(
                &e,
                id,
                &mut vm,
                &key,
                vec![1., 4., 2., 100., 0., 0., 2., 0.],
            )?;
        }
        if exposure_out || case == 1 {
            rendertexture::clear_color(&e, xid, [1., 0., 0., 1.])?;
        }
        if case == 1 {
            set(&mut vm, "_ExposureTexture", &exposure)?;
            let mut params = vec![0.; 283 * 4];
            params[282 * 4 + 1] = 2.;
            constant(&e, id, &mut vm, "ShaderVariablesGlobal", params)?;
        }
        if case == 3 {
            let mut params = vec![0.; 46 * 4];
            params[45 * 4 + 2] = 1.;
            params[45 * 4 + 3] = 1.;
            constant(&e, id, &mut vm, "ShaderVariablesGlobal", params)?;
            constant(&e, id, &mut vm, "cb0", vec![0., 0.5, 0.75, 1.])?;
        }
        if case == 7 {
            // Sample at the center and beyond the edges of each 2x2 slice.
            // The four outputs use four, two, two and one source pixels.
            let mut params = vec![0.; 44 * 4];
            params[43 * 4..43 * 4 + 2].copy_from_slice(&[1., 1.]);
            constant(&e, id, &mut vm, "ShaderVariablesGlobal", params)?;
            constant(&e, id, &mut vm, "cb0", vec![0., 0., 1., 1.])?;
        }
        let key = if case == 3 {
            "_OutputCoCTexture"
        } else {
            "_OutputTexture"
        };
        set(&mut vm, key, if exposure_out { &exposure } else { &dst })?;
        dispatch(&mut vm)?;
        let result = stored(&e, output, 0)?.expect("published compute output");
        for (i, words) in result.pixels.iter().enumerate() {
            let [r, g, b, _] = input[i];
            let want = match case {
                0 => {
                    if i == 0 {
                        [1., 0., 1., 1.]
                    } else {
                        [1., 0., 0., 1.]
                    }
                }
                1 => [2. * r, 2. * g, 2. * b, 2. * r],
                2 => input[i],
                3 => {
                    let z = 1. / (r + 1.);
                    [(4. * (z - 0.75)).clamp(0., 1.) - (1. - 2. * z).clamp(0., 1.); 4]
                }
                4 => {
                    if i == 4 || i == 7 {
                        [0.; 4]
                    } else {
                        [r, g, b, r]
                    }
                }
                5 | 6 if i > 0 => [1., 0., 0., 1.],
                5 => [0.0625, 3., 0.0625, 0.0625],
                6 => [0.125, 2., 0.125, 0.125],
                7 => {
                    let red = [0.75, 1., 1.25, 1.5][i % 4] + (i / 4) as f32 * 2.;
                    [red, 2., -1., red]
                }
                _ => unreachable!(),
            };
            assert_eq!(words.map(f32::from_bits), want, "case {case} texel {i}");
        }
        if case == 0 {
            // Record a second exposure reset against a texture obtained via
            // the engine's own RenderTargetIdentifier conversion. The old
            // shader binding and both targets must survive until submission.
            let cmd = vm.find_type(asm, "UnityEngine.Rendering.CommandBuffer")?;
            let c = Value::Object(vm.new_object(&cmd)?);
            let _root = vm.root(c.as_object()?)?;
            vm.invoke(
                vm.find_method(asm, "UnityEngine.Rendering.CommandBuffer", ".ctor", 0)?,
                std::slice::from_ref(&c),
            )?;
            let rti = vm.find_type(asm, "UnityEngine.Rendering.RenderTargetIdentifier")?;
            let tex = vm.find_type(asm, "UnityEngine.Texture")?;
            let convert = vm.find_method_by_signature(&rti, "op_Implicit", &[tex])?;
            let target = vm
                .invoke(convert, std::slice::from_ref(&exposure))?
                .unwrap();
            let record = vm.find_method_by_signature(
                &cmd,
                "SetComputeTextureParam",
                &[ty.clone(), tint.clone(), tint.clone(), rti],
            )?;
            let p = e.gfx()?.property_id(key);
            vm.invoke(
                record,
                &[
                    c.clone(),
                    shader.clone(),
                    kernel.clone(),
                    Value::I32(p),
                    target,
                ],
            )?;
            let submit = vm.find_method(
                asm,
                "UnityEngine.Rendering.CommandBuffer",
                "Internal_DispatchCompute",
                5,
            )?;
            vm.invoke(
                submit,
                &[
                    c.clone(),
                    shader.clone(),
                    kernel.clone(),
                    Value::I32(1),
                    Value::I32(1),
                    Value::I32(1),
                ],
            )?;
            rendertexture::clear_color(&e, xid, [0.; 4])?;
            set(&mut vm, key, &Value::Null)?;
            assert_eq!(stored(&e, xid, 0)?.unwrap().pixels[0], [0; 4]);
            assert!(!e.gfx()?.compute_textures.contains_key(&(id, k as i32, p)));
            bind::commandbuffer::execute(&e, &mut vm, &c)?;
            let fresh = stored(&e, xid, 0)?.unwrap();
            assert_eq!(fresh.pixels[0], [1., 0., 1., 1.].map(f32::to_bits));
            assert_eq!(fresh.pixels[1..], [[0; 4]; 3]);
        }
        if case == 2 {
            let (bytes, dims) =
                readback::capture(&e, did, 0, Some([0, 1, 0, 1, 1, 1]), None)?.unwrap();
            assert_eq!(dims, [1, 1, 1]);
            assert_eq!(
                bytes[0],
                source[6]
                    .iter()
                    .copied()
                    .flat_map(f32::to_le_bytes)
                    .collect::<Vec<_>>()
            );
            set(&mut vm, key, &src)?;
            assert!(compute::execute::run(&e, &mut vm, id, k as i32, [1; 3]).is_err());
            assert_eq!(*stored(&e, sid, 0)?.unwrap().pixels, *result.pixels);
        }
        seen[case] = true;
    }
    assert_eq!(seen, [true; 8]);
    Ok(())
}

#[test]
#[ignore = "requires original HDRP compute programs and UnityEngine.CoreModule.dll"]
fn original_hdrp_mip_groups() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let cs_ty = vm.find_type(asm, compute::CS)?;
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let tint = vm.builtin("System.Int32");
    let texture = vm.find_type(asm, "UnityEngine.Texture")?;
    let attach = vm.find_method_by_signature(
        &cs_ty,
        "SetTexture",
        &[tint.clone(), tint.clone(), texture, tint],
    )?;
    let dispatch = vm.find_method(asm, compute::CS, "Dispatch", 4)?;
    let w = 32usize;
    let h = 16usize;
    let make = |vm: &mut Runtime| -> anyhow::Result<_> {
        let obj = vm.new_object(&rt)?;
        let mut f = rendertexture::defaults(w as i32, h as i32);
        for (s, v) in [
            ("m_Dimension", 5),
            ("m_VolumeDepth", 2),
            ("m_GraphicsFormat", 52),
            ("m_Flags", 17),
        ] {
            props::set_field(&mut f, s, M::Int(v));
        }
        let id = material::new_asset(&e, vm, obj, 84, "target", f)?;
        Ok((Value::Object(obj), id))
    };
    let pixel = |x: usize, y: usize, z: usize| {
        let a = (x * x + 3 * y + 1000 * z) as f32;
        [a, 2. * a, -a, 1. - a * 0.5]
    };
    let source = (0..w * h * 2)
        .map(|i| pixel(i % w, i / w % h, i / (w * h)).map(f32::to_bits))
        .collect::<Vec<_>>();
    let mut seen = [false; 5];
    for (case, k, fields) in compute::kernel::tests::original_programs(&[
        ("DepthOfFieldMip", "KMainColor"),
        ("DepthOfFieldMip", "KMainColorAlpha"),
        ("DepthOfFieldMip", "KMainCoC"),
        ("DepthOfFieldMip", "KMainColorCopy"),
        ("DepthOfFieldMip", "KMainColorCopyAlpha"),
    ])? {
        let (src, sid) = make(&mut vm)?;
        let (dst, did) = if case >= 3 {
            make(&mut vm)?
        } else {
            (src.clone(), sid)
        };
        View {
            id: sid,
            mip: 0,
            kind: cs::ImageKind::Array(2),
            channels: 4,
            encoding: cs::Encoding::Float,
            render: true,
            element: 0,
        }
        .publish(
            &e,
            cs::Image {
                width: w as u32,
                height: h as u32,
                kind: cs::ImageKind::Array(2),
                channels: 4,
                encoding: cs::Encoding::Float,
                levels: vec![source.clone()],
            },
        )?;
        let obj = vm.new_object(&cs_ty)?;
        material::new_asset(&e, &mut vm, obj, 72, "compute", fields)?;
        let shader = Value::Object(obj);
        let kernel = Value::I32(k as i32);
        let set = |vm: &mut Runtime, name: &str, t: &Value, mip| -> anyhow::Result<()> {
            let id = e.gfx()?.property_id(name);
            vm.invoke(
                attach.clone(),
                &[
                    shader.clone(),
                    kernel.clone(),
                    Value::I32(id),
                    t.clone(),
                    Value::I32(mip),
                ],
            )?;
            Ok(())
        };
        set(&mut vm, "_InputTexture", &src, 0)?;
        if case >= 3 {
            set(&mut vm, "_OutputTexture", &dst, 0)?;
        }
        for level in 1..=4 {
            set(&mut vm, &format!("_OutputMip{level}"), &dst, level)?;
        }
        vm.invoke(
            dispatch.clone(),
            &[shader, kernel, Value::I32(2), Value::I32(1), Value::I32(2)],
        )?;
        let channels = match case {
            2 => 1,
            0 | 3 => 3,
            _ => 4,
        };
        for level in 0..=4 {
            let image = stored(&e, did, level)?.expect("missing dispatch mip");
            let size = 1usize << level;
            let (mw, mh) = (w / size, h / size);
            assert_eq!(
                (image.width, image.height, image.pixels.len()),
                (mw as u32, mh as u32, mw * mh * 2)
            );
            for (i, actual) in image.pixels.iter().enumerate() {
                let (x, y, z) = (i % mw, i / mw % mh, i / (mw * mh));
                let mut expected = [0.; 4];
                for row in y * size..(y + 1) * size {
                    for col in x * size..(x + 1) * size {
                        let sample = pixel(col, row, z);
                        for j in 0..channels {
                            expected[j] += sample[j] / (size * size) as f32;
                        }
                    }
                }
                assert_eq!(
                    &actual.map(f32::from_bits)[..channels],
                    &expected[..channels],
                    "kernel {case} mip {level} ({x},{y},{z})"
                );
            }
        }
        seen[case] = true;
    }
    assert!(seen.into_iter().all(|ok| ok));
    Ok(())
}

#[test]
#[ignore = "requires installed DXBC compute assets and original Mono module"]
fn original_hdrp_sampled_clouds() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, compute::CS)?;
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let tint = vm.builtin("System.Int32");
    let texture = vm.find_type(asm, "UnityEngine.Texture")?;
    let attach = vm.find_method_by_signature(
        &ty,
        "SetTexture",
        &[tint.clone(), tint.clone(), texture, tint.clone()],
    )?;
    let run = vm.find_method(asm, compute::CS, "Dispatch", 4)?;
    let mut seen = [false; 4];
    for (case, k, fields) in compute::kernel::tests::original_programs(&[
        ("CloudCompositor", "SHADOWMAP"),
        ("CloudCompositor", "REFLECTION"),
        ("ExpanseCommon", "LERP2D"),
        ("ExpanseCommon", "LERP2D_AMORTIZED"),
    ])? {
        let array = case < 2;
        let mut make = |pixels: Vec<[f32; 4]>, layered: bool| -> anyhow::Result<_> {
            let obj = vm.new_object(&rt)?;
            let mut f = rendertexture::defaults(2, 2);
            let kind = if layered {
                cs::ImageKind::Array(2)
            } else {
                cs::ImageKind::Plane
            };
            for (field, n) in [
                ("m_Dimension", if layered { 5 } else { 2 }),
                ("m_VolumeDepth", if layered { 2 } else { 1 }),
                ("m_GraphicsFormat", 52),
                ("m_Flags", 16),
            ] {
                props::set_field(&mut f, field, M::Int(n));
            }
            let id = material::new_asset(&e, &mut vm, obj, 84, "surface", f)?;
            View {
                id,
                mip: 0,
                kind,
                channels: 4,
                encoding: cs::Encoding::Float,
                render: true,
                element: 0,
            }
            .publish(
                &e,
                cs::Image {
                    width: 2,
                    height: 2,
                    kind,
                    channels: 4,
                    encoding: cs::Encoding::Float,
                    levels: vec![pixels.iter().map(|p| p.map(f32::to_bits)).collect()],
                },
            )?;
            Ok((Value::Object(obj), id))
        };
        let grid = |i: usize| [1. + (i % 2) as f32, 0.25 * (1. + (i / 2) as f32), 0.5, 0.25];
        let b = [0.25, 2., 3., 0.75];
        let mut first: Vec<_> = (0..4).map(grid).collect();
        let mut second = vec![b; 4];
        if array {
            first.extend([b; 4]);
            second.extend([[2., 4., 6., 1.]; 4]);
        }
        let (a_tex, _) = make(first, array)?;
        let (b_tex, _) = make(second, array)?;
        let sentinel = [-7.; 4];
        let (out, oid) = make(vec![sentinel; 4], false)?;
        let (depth, did) = make(vec![sentinel; 4], false)?;
        let obj = vm.new_object(&ty)?;
        let id = material::new_asset(&e, &mut vm, obj, 72, "compute", fields)?;
        let shader = Value::Object(obj);
        let kernel = Value::I32(k as i32);
        let set = |vm: &mut Runtime, key: &str, v: &Value| -> anyhow::Result<()> {
            let pid = e.gfx()?.property_id(key);
            vm.invoke(
                attach.clone(),
                &[
                    shader.clone(),
                    kernel.clone(),
                    Value::I32(pid),
                    v.clone(),
                    Value::I32(0),
                ],
            )?;
            Ok(())
        };

        match case {
            0 => {
                set(&mut vm, "_CloudLightingFramebuffers", &a_tex)?;
                set(&mut vm, "_ShadowMapFramebuffer", &out)?;
            }
            1 => {
                set(&mut vm, "_CloudReflectionFramebuffers", &a_tex)?;
                set(&mut vm, "_CloudReflectionTFramebuffers", &b_tex)?;
                set(&mut vm, "_ReflectionLightingFramebuffer", &out)?;
                set(&mut vm, "_ReflectionTFramebuffer", &depth)?;
            }
            _ => {
                set(&mut vm, "_inA2D", &a_tex)?;
                set(&mut vm, "_inB2D", &b_tex)?;
                set(&mut vm, "_Target2D", &out)?;
            }
        }
        let mut expected = [sentinel; 4];
        let passes = [2, 1, 2, 4][case];
        for phase in 0..passes {
            let mut params = vec![0.; if array { 40 } else { 36 }];
            params[32..34].fill(2.);
            if array {
                params[28..30].fill(2.);
                params[36] = f32::from_bits(if phase == 0 { 2 } else { 0 });
            } else {
                params[28] = 0.25;
                params[29..31].fill(if case == 2 && phase == 1 { 2. } else { 1. });
                params[31] = f32::from_bits(phase);
            }
            constant(&e, id, &mut vm, "$Globals", params)?;
            vm.invoke(
                run.clone(),
                &[
                    shader.clone(),
                    kernel.clone(),
                    Value::I32(1),
                    Value::I32(1),
                    Value::I32(1),
                ],
            )?;
            let result = stored(&e, oid, 0)?.expect("color");
            assert_eq!(result.pixels.len(), 4);
            for i in 0..4 {
                let x = 1. + 0.5 * (i % 2) as f32;
                let y = 0.25 * (1. + 0.5 * (i / 2) as f32);
                expected[i] = match case {
                    0 if phase > 0 => [1.; 4],
                    0 => [x * b[0], y * b[1], 1., 1.],
                    1 => [x + b[0], y + b[1], 0.5 + b[2], 0.25 * b[3]],
                    // The table encodes x in bit 1, y in bit 0. Convert it to row-major order.
                    3 if i != [0, 3, 2, 1][phase as usize] => expected[i],
                    _ => {
                        // Twice the frequency samples the repeat seam, mixing all corners.
                        let a = if phase == 1 && case == 2 {
                            [1.5, 0.375, 0.5, 0.25]
                        } else {
                            grid(i)
                        };
                        [0, 1, 2, 0].map(|c| 0.75 * a[c] + 0.25 * b[c])
                    }
                };
                assert_eq!(
                    result.pixels[i].map(f32::from_bits),
                    expected[i],
                    "case {case} phase {phase} texel {i}"
                );
            }
            if case == 1 {
                let distance = stored(&e, did, 0)?.expect("reflection distance");
                assert_eq!(distance.pixels.as_slice(), [[1.125f32.to_bits(); 4]; 4]);
            }
        }
        seen[case] = true;
    }
    assert!(seen.into_iter().all(|s| s));
    Ok(())
}

#[test]
#[ignore = "installed Unity CoreModule"]
fn installed_cubemap_views_preserve_face_order_mips_and_hdr() -> anyhow::Result<()> {
    use crate::managed::Fields;
    use material::volume::Volume;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, "UnityEngine.Cubemap")?;
    let mut make = |format, data: Vec<u8>| -> anyhow::Result<i32> {
        let obj = vm.new_object(&ty)?;
        let f = Fields(vec![
            ("m_Width".into(), M::Int(2)),
            ("m_Height".into(), M::Int(2)),
            ("m_ImageCount".into(), M::Int(6)),
            ("m_MipCount".into(), M::Int(2)),
            ("m_TextureFormat".into(), M::Int(format)),
            ("m_ColorSpace".into(), M::Int(0)),
            ("image data".into(), M::Bytes(data.into())),
        ]);
        let id = material::new_asset(&e, &mut vm, obj, CUBE_CLASS, "cube", f)?;
        let key = e.gfx()?.property_id("_Cube");
        e.gfx()?.compute_textures.insert(
            (1, 0, key),
            Binding::Direct {
                id,
                mip: 1,
                element: 0,
            },
        );
        Ok(id)
    };
    let pixels: Vec<_> = (0..24).map(|i| [i / 4, i % 4 * 2, 128, 153]).collect();
    let mut raw = Vec::new();
    for face in pixels.chunks_exact(4) {
        for i in [2, 3, 0, 1] {
            raw.extend(face[i]);
        }
        raw.extend([face[0][0], 3, 128, 153]);
    }
    let id = make(4, raw)?;
    assert!(View::resolve(&e, 1, 0, "_Cube", 2, false).is_err());
    assert!(View::resolve(&e, 1, 0, "_Cube", 4, true).is_err());
    let view = View::resolve(&e, 1, 0, "_Cube", 4, false)?;
    let mut budget = 30 * 16;
    let original = view.snapshot(&e, false, &mut budget)?;
    assert_eq!(budget, 0);
    assert!(view.snapshot(&e, false, &mut 479).is_err());
    assert_eq!(original.kind, cs::ImageKind::Cube);
    assert_eq!(rgba(original.levels[0][4]), [1, 4, 128, 153]);
    assert_eq!(rgba(original.levels[1][5]), [5, 3, 128, 153]);
    e.gfx()?
        .volumes
        .insert(id, Volume::rendered_cube(2, 2, pixels, true)?);
    let published = view.snapshot(&e, false, &mut 480)?;
    assert_eq!(original.levels, published.levels);
    let hdr: Vec<_> = [3.5, -1., 0.25, 0.5]
        .into_iter()
        .flat_map(|f| half::f16::from_f32(f).to_le_bytes())
        .collect();
    make(17, hdr.repeat(30))?;
    let hdr = View::resolve(&e, 1, 0, "_Cube", 4, false)?.snapshot(&e, false, &mut 480)?;
    assert_eq!(hdr.levels[1][4].map(f32::from_bits), [3.5, -1., 0.25, 0.5]);
    let bad = make(4, vec![0; 119])?;
    assert!(
        View::resolve(&e, 1, 0, "_Cube", 4, false)?
            .snapshot(&e, false, &mut 480)
            .is_err()
    );
    assert!(!e.gfx()?.volumes.contains_key(&bad));
    Ok(())
}

#[test]
#[ignore = "installed Unity CoreModule"]
fn installed_camera_captures_cube_faces_and_probe_through_public_api() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(19),
    );
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Camera", "Camera.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Camera", false)?;
    let ty = vm.find_type(asm, "UnityEngine.Camera")?;
    let camera = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let wrapper = e.world()?.wrapper(camera)?;
    let set_color = |id, color| {
        props::update_fields(&e, id, |f| {
            props::set_field(f, "m_ClearFlags", M::Int(2));
            props::set_field(f, "m_BackGroundColor", M::Floats(color));
        })
    };
    let cube = vm.find_type(asm, "UnityEngine.Cubemap")?;
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let int = vm.builtin("System.Int32");
    let tex = Value::Object(vm.new_object(&cube)?);
    let boolean = vm.builtin("System.Boolean");
    let ctor = vm.find_method_by_signature(
        &cube,
        ".ctor",
        &[
            int.clone(),
            vm.find_type(asm, "UnityEngine.TextureFormat")?,
            boolean,
        ],
    )?;
    vm.invoke(
        ctor,
        &[tex.clone(), Value::I32(4), Value::I32(4), Value::I32(1)],
    )?;
    let mut fields = rendertexture::defaults(4, 4);
    props::set_field(&mut fields, "m_Dimension", M::Int(3));
    props::set_field(&mut fields, "m_Flags", M::Int(3));
    let obj = vm.new_object(&rt)?;
    let target = material::new_asset(&e, &mut vm, obj, 84, "Target", fields)?;
    let render = Value::Object(obj);
    let call = vm.find_method_by_signature(&ty, "RenderToCubemap", &[rt.clone(), int.clone()])?;
    assert_eq!(
        vm.invoke(call, &[wrapper.clone(), render.clone(), Value::I32(63)])?,
        Some(Value::I32(0))
    );
    assert!(!e.gfx()?.volumes.contains_key(&target));
    props::update_fields(&e, target, |f| {
        props::set_field(f, "m_Dimension", M::Int(4))
    })?;
    for (t, value) in [(rt, render.clone()), (cube, tex)] {
        let id = e.world()?.id(&value)?;
        let call = vm.find_method_by_signature(&ty, "RenderToCubemap", &[t, int.clone()])?;
        for (mask, color) in [(63, vec![1., 0., 0., 1.]), (18, vec![0., 1., 0., 1.])] {
            set_color(camera, color)?;
            assert_eq!(
                vm.invoke(
                    call.clone(),
                    &[wrapper.clone(), value.clone(), Value::I32(mask)]
                )?,
                Some(Value::I32(1))
            );
        }
        let key = e.gfx()?.property_id("_Env");
        e.gfx()?.compute_textures.insert(
            (1, 0, key),
            Binding::Direct {
                id,
                mip: 0,
                element: 0,
            },
        );
        let view = View::resolve(&e, 1, 0, "_Env", 4, false)?;
        let image = view.snapshot(&e, false, &mut 2016)?;
        assert_eq!(image.levels.len(), 3);
        for (mip, level) in image.levels.iter().enumerate() {
            for (i, face) in level.chunks_exact((4 >> mip) * (4 >> mip)).enumerate() {
                let want = if i == 1 || i == 4 {
                    [0, 255, 0, 255]
                } else {
                    [255, 0, 0, 255]
                };
                assert!(face.iter().all(|p| rgba(*p) == want), "face {i} mip {mip}");
            }
        }
    }
    assert_eq!(e.gfx()?.temporary_textures.len(), 1);
    let probe = "UnityEngine.ReflectionProbe";
    let pt = vm.find_type(asm, probe)?;
    let pid = bind::core::add_component(&e, &mut vm, go, &pt)?;
    set_color(pid, vec![0., 0., 1., 1.])?;
    let p = e.world()?.wrapper(pid)?;
    let ticket = vm
        .invoke(
            vm.find_method(asm, probe, "RenderProbe", 1)?,
            &[p.clone(), render],
        )?
        .unwrap();
    assert_eq!(
        vm.invoke(
            vm.find_method(asm, probe, "IsFinishedRendering", 1)?,
            &[p, ticket]
        )?,
        Some(Value::I32(1))
    );
    let (_, pixels) = e.gfx()?.volumes[&target].published_level(0).unwrap();
    assert!(pixels.iter().all(|p| *p == [0, 0, 255, 255]));
    Ok(())
}

#[test]
#[ignore = "installed Unity CoreModule and HDRP shader"]
fn original_hdrp_cube_ambient_convolution() -> anyhow::Result<()> {
    use crate::managed::Fields;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, compute::CS)?;
    let cb = vm.find_type(asm, compute::CB)?;
    let cube = vm.find_type(asm, "UnityEngine.Cubemap")?;
    let tint = vm.builtin("System.Int32");
    let texture = vm.find_type(asm, "UnityEngine.Texture")?;
    let attach = vm.find_method_by_signature(
        &ty,
        "SetTexture",
        &[tint.clone(), tint.clone(), texture, tint.clone()],
    )?;
    let set = vm.find_method_by_signature(&ty, "SetBuffer", &[tint.clone(), tint, cb.clone()])?;
    let run = vm.find_method(asm, compute::CS, "Dispatch", 4)?;
    let mut found = 0;
    for (_, k, fields) in compute::kernel::tests::original_programs(&[(
        "AmbientProbeConvolution",
        "AmbientProbeConvolution",
    )])? {
        let cs = vm.new_object(&ty)?;
        material::new_asset(&e, &mut vm, cs, 72, "Compute", fields)?;
        let buf = vm.new_object(&cb)?;
        let ptr = compute::new_buffer(&e, &mut vm, 27, 4, 0)?;
        vm.set_field(buf, "m_Ptr", Value::NativeInt(ptr))?;
        let (addr, _) = compute::batch_range(&e, ptr as u32, 0, 0)?;
        let output = e.gfx()?.property_id("_AmbientProbeOutputBuffer");
        let input = e.gfx()?.property_id("_AmbientProbeInputCubemap");
        let shader = Value::Object(cs);
        let index = Value::I32(k as i32);
        vm.invoke(
            set.clone(),
            &[
                shader.clone(),
                index.clone(),
                Value::I32(output),
                Value::Object(buf),
            ],
        )?;
        for (lit, edge, mips) in [
            (None, 8, 1),
            (Some(0), 8, 1),
            (Some(1), 8, 1),
            (None, 32, 4),
            (Some(2), 16, 1),
        ] {
            let o = vm.new_object(&cube)?;
            let raw: Vec<u8> = (0..6)
                .flat_map(|face| {
                    let value = if lit.is_none_or(|f| f == face) {
                        [255, 128, 0, 255]
                    } else {
                        [0, 0, 0, 255]
                    };
                    (0..mips).flat_map(move |m| {
                        let color = if mips == 1 || m == 2 {
                            value
                        } else {
                            [0, 0, 0, 255]
                        };
                        color.repeat((edge >> m) * (edge >> m))
                    })
                })
                .collect();
            let f = Fields(vec![
                ("m_Width".into(), M::Int(edge as i64)),
                ("m_Height".into(), M::Int(edge as i64)),
                ("m_ImageCount".into(), M::Int(6)),
                ("m_MipCount".into(), M::Int(mips)),
                ("m_TextureFormat".into(), M::Int(4)),
                ("m_ColorSpace".into(), M::Int(0)),
                ("image data".into(), M::Bytes(raw.into())),
            ]);
            let id = material::new_asset(&e, &mut vm, o, CUBE_CLASS, "Cube", f)?;
            let measured =
                crate::native::render::static_world::programs::sky::ambient::CubeProbe::default()
                    .read(&e, id, 0.)?;
            vm.invoke(
                attach.clone(),
                &[
                    shader.clone(),
                    index.clone(),
                    Value::I32(input),
                    Value::Object(o),
                    Value::I32(0),
                ],
            )?;
            vm.fill_guest_memory(addr, 0xff, 108)?;
            vm.invoke(
                run.clone(),
                &[
                    shader.clone(),
                    index.clone(),
                    Value::I32(1),
                    Value::I32(1),
                    Value::I32(1),
                ],
            )?;
            let words: Vec<_> = vm
                .read_native(addr, 108)?
                .chunks_exact(4)
                .map(|w| f32::from_le_bytes(w.try_into().unwrap()))
                .collect();
            let error = words
                .iter()
                .zip(measured)
                .map(|(a, b)| (a - b).abs())
                .fold(0f32, f32::max);
            eprintln!("ambient {lit:?} edge={edge} mips={mips} error={error}");
            assert!(error < 0.00002, "original={words:?} actual={measured:?}");
            assert!(words.iter().all(|v| v.is_finite()));
            assert_eq!(words[18..], [0.; 9]);
            for i in 0..9 {
                assert!((words[9 + i] - words[i] * 128. / 255.).abs() < 0.0001);
            }
            match lit {
                None => {
                    assert!((words[0] - 1.).abs() < 0.001);
                    assert!(words[1..9].iter().all(|v| v.abs() < 0.025));
                }
                Some(face) => {
                    assert!((words[0] - 1. / 6.).abs() < 0.03);
                    assert!(if face == 2 {
                        words[1] > 0.2
                    } else if face == 0 {
                        words[3] > 0.2
                    } else {
                        words[3] < -0.2
                    });
                }
            }
        }
        found += 1;
    }
    assert!(found > 0);
    Ok(())
}

#[test]
#[ignore = "requires installed Mono CoreModule"]
fn installed_signed_uav_dispatch_and_readback() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64], Some(24));
    bind::install(&mut vm, &e);
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let values = [i32::MIN, -9, 17, i32::MAX];
    // dcl_uav_typed_texture2d (sint,sint,sint,sint) u0
    // store_uav_typed u0.xyzw, vThreadID, l(-2147483648, -9, 17, 2147483647)
    #[rustfmt::skip]
    let words = [
        0x50050u32, 20,
        4 << 24 | 3 << 11 | 156, 0x11e002, 0, 0x3333,
        4 << 24 | 155, 1, 1, 1,
        9 << 24 | 164, 0x11e0f2, 0, 0x20e46, 0x4002,
        values[0] as u32, values[1] as u32, values[2] as u32, values[3] as u32,
        1 << 24 | 62,
    ];
    let code: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    let program = crysirror_dxbc::decode::decode(&code)?;
    for (format, legacy, lanes) in [(41, 19, 1usize), (42, 18, 2), (44, 17, 4)] {
        let obj = vm.new_object(&rt)?;
        let mut f = rendertexture::defaults(2, 1);
        props::set_field(&mut f, "m_Format", M::Int(legacy));
        assert_eq!(graphics_format(&f), format);
        props::set_field(&mut f, "m_GraphicsFormat", M::Int(format));
        props::set_field(&mut f, "m_Flags", M::Int(16));
        let id = material::new_asset(&e, &mut vm, obj, 84, "target", f)?;
        {
            let mut g = e.gfx()?;
            let key = g.property_id("_Signed");
            g.compute_textures.insert((1, 0, key), Binding::Direct { id, mip: 0, element: 0 });
        }
        rendertexture::ensure_pixels(&e, id)?;
        rendertexture::clear_color(&e, id, [-12., 3., -4., 5.])?;
        let view = || View::resolve(&e, 1, 0, "_Signed", 2, true);
        let mut images = cs::Images::default();
        let image = view()?.snapshot(&e, true, &mut 32)?;
        assert!(image.encoding == cs::Encoding::Sint);
        assert_eq!(image.levels[0][1][0] as i32, -12);
        images.outputs.insert(0, image);
        let mut result = cs::dispatch_resources(&program, [1; 3], cs::Bindings::default(), images)?;
        view()?.publish(&e, result.images.remove(&0).unwrap())?;
        let after = view()?.snapshot(&e, true, &mut 32)?;
        assert_eq!(after.levels[0][1][0] as i32, -12);
        if lanes < 4 {
            assert_eq!(after.levels[0][0][3], 1);
        }
        let region = Some([0, 1, 0, 1, 0, 1]);
        let (raw, _) = readback::capture(&e, id, 0, region, None)?.unwrap();
        let expected: Vec<_> = values[..lanes].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(raw[0], expected);
        let (float, _) = readback::capture(&e, id, 0, region, Some(20))?.unwrap();
        assert_eq!(&float[0][..4], &(i32::MIN as f32).to_le_bytes());
    }
    Ok(())
}
