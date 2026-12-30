// SPDX-License-Identifier: MPL-2.0
//! Authored SM5 depth comparisons through Unity's serialized binding tables.
use super::{Fields, M, cs, load, sampler};
use anyhow::{Context, Result};

fn asset(inline: Option<i64>, comparison: bool) -> Fields {
    asset_with_table(inline, comparison, if inline.is_some() { -1 } else { 5 }, 2, 2)
}

fn asset_with_table(inline: Option<i64>, comparison: bool, linked: i64, src: i64, dst: i64) -> Fields {
    // t2 and s5 deliberately differ. SampleCmpLevelZero writes one result
    // per channel: equality, above, below and a four-tap footprint.
    #[rustfmt::skip]
    let mut words = vec![
        0x50050u32, 0,
        4 << 24 | 3 << 11 | 88, 0x107002, 2, 0x5555,
        3 << 24 | u32::from(comparison) << 11 | 90, 0x106000, 5,
        4 << 24 | 3 << 11 | 156, 0x11e002, 0, 0x5555,
        2 << 24 | 104, 1,
        4 << 24 | 155, 1, 1, 1,
    ];
    for (mask, u, v) in [
        (1, 0.25f32, 0.25f32), (2, 0.75, 0.25),
        (4, 0.25, 0.75), (8, 0.625, 0.375),
    ] {
        words.extend([
            14 << 24 | 71, 0x100002 | mask << 4, 0,
            0x4002, u.to_bits(), v.to_bits(), 0, 0,
            0x107006, 2, 0x106000, 5, 0x4001, 0.5f32.to_bits(),
        ]);
    }
    words.extend([6 << 24 | 164, 0x11e0f2, 0, 0x20e46, 0x100e46, 0, 1 << 24 | 62]);
    words[1] = words.len() as u32;
    let size = words[1] * 4;
    let code = [
        u32::from_le_bytes(*b"DXBC"), 0, 0, 0, 0, 1, 44 + size, 1, 36,
        u32::from_le_bytes(*b"SHEX"), size,
    ].into_iter().chain(words).flat_map(u32::to_le_bytes).collect();
    let resource = |name: &str, reg, linked, dim| M::Array(vec![M::Struct(Fields(vec![
        ("name".into(), M::String(name.into())),
        ("bindPoint".into(), M::Int(reg)),
        ("samplerBindPoint".into(), M::Int(linked)),
        ("texDimension".into(), M::Int(dim)),
    ]))]);
    let samplers = inline.into_iter().map(|flags| M::Struct(Fields(vec![
        ("bindPoint".into(), M::Int(5)),
        ("sampler".into(), M::Int(flags)),
    ]))).collect();
    let kernel = Fields(vec![
        ("code".into(), M::Bytes(code)),
        ("name".into(), M::String("Compare".into())),
        ("threadGroupSize".into(), M::Array(vec![M::Int(1); 3])),
        ("textures".into(), resource("_Depth", 2, linked, src)),
        ("outBuffers".into(), resource("_Result", 0, -1, dst)),
        ("builtinSamplers".into(), M::Array(samplers)),
    ]);
    Fields(vec![("kernels".into(), M::Array(vec![M::Struct(kernel)]))])
}

// The bytecode is unchanged across all cases. Only the Unity resource table
// differs, so checking the DXBC instructions alone cannot separate them.
pub(super) fn support_cases() -> [(Fields, bool); 8] {
    [
        (asset(None, true), true),
        (asset(Some(0x154), true), true),
        (asset(Some(0x55), true), false),
        (asset_with_table(None, true, 2, 2, 2), false),
        (asset_with_table(None, true, -1, 2, 2), false),
        (asset_with_table(Some(0x154), true, 5, 2, 2), false),
        (asset_with_table(None, true, 5, 5, 2), false),
        (asset_with_table(None, true, 5, 2, 3), false),
    ]
}

#[test]
fn kernel_support_checks_serialized_sampler_and_view_contracts() {
    for (n, (fields, expected)) in support_cases().into_iter().enumerate() {
        let kernel = load(&fields, 0, &[], &[]);
        assert_eq!(kernel.is_ok(), expected, "resource table {n}");
        if let Ok(k) = kernel {
            cs::validate_kernel(&k.program).unwrap();
        }
    }
}

#[test]
fn compute_comparison_binds_linked_sampler_by_declaration_and_checks_mismatches() -> Result<()> {
    let run = |inline, comparison| -> Result<_> {
        let k = load(&asset(inline, comparison), 0, &[], &[])?;
        let mut images = cs::Images {
            samplers: k.samplers,
            comparisons: k.comparisons,
            ..Default::default()
        };
        if inline.is_none() {
            images.samplers.insert(k.texture_samplers[&2], sampler(1, 1, 1, 1)?);
        }
        let image = |size, channels, pixels| cs::Image {
            width: size, height: size, kind: cs::ImageKind::Plane,
            channels, encoding: cs::Encoding::Float, levels: vec![pixels],
        };
        images.inputs.insert(2, image(2, 1, [0.5f32, 0.875, 0.125, 0.375]
            .map(|z| [z.to_bits(), 0, 0, 0]).to_vec()));
        images.outputs.insert(0, image(1, 4, vec![[u32::MAX; 4]]));
        let result = cs::dispatch_resources(&k.program, [1; 3], cs::Bindings::default(), images)?;
        Ok(result.images[&0].levels[0][0].map(f32::from_bits))
    };
    assert_eq!(run(None, true)?, [1., 0., 1., 7. / 16.]);
    assert_eq!(run(Some(0x154), true)?, [1., 0., 1., 0.]);
    assert!(run(None, false).is_err(), "non-comparison sampler used by sample_c_lz");
    assert!(run(Some(0x55), true).is_err(), "inline flags disagree with dcl_sampler");
    assert!(run(Some(0x155), false).is_err(), "inline comparison on a default declaration");
    Ok(())
}

#[test]
#[ignore = "requires 2017.4 or 2018.2 CoreModule with the original three-parameter SetTexture"]
fn installed_compute_comparison_legacy_depth_set_texture_dispatch_readback() -> Result<()> {
    use crate::native::{
        bind::{self, material, props, readback, rendertexture},
        session,
    };
    use crysirror_dotnet::clr::{Runtime, Value as V, metadata::Constant};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64], Some(24),
    );
    bind::install(&mut vm, &e);
    // MethodDefs 933 (2017.4.24f1) and 4663 (2018.2.21f1) accept Texture,
    // with no mip or sub-element arguments. Do not route through a newer ABI.
    assert!(vm.assembly(asm)?.type_def_by_name("UnityEngine.Rendering.RenderTextureSubElement").is_none());
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let texture = vm.find_type(asm, "UnityEngine.Texture")?;
    let cs = vm.find_type(asm, "UnityEngine.ComputeShader")?;
    let int = vm.builtin("System.Int32");
    let attach = vm.find_method_by_signature(&cs, "SetTexture", &[int.clone(), int, texture])?;
    let dispatch = vm.find_method(asm, "UnityEngine.ComputeShader", "Dispatch", 4)?;
    let fmt = vm.find_type(asm, "UnityEngine.RenderTextureFormat")?;
    let module = vm.assembly(asm)?;
    for (name, expected) in [("Depth", 1), ("Shadowmap", 3), ("ARGBFloat", 11)] {
        let field = module.type_def(fmt.token)?.fields.iter()
            .filter_map(|&t| module.field(t).ok()).find(|f| f.name == name).context(name)?;
        assert_eq!(field.constant, Some(Constant::I4(expected)), "{name}");
    }
    let descriptor = |size, format, bits, flags| {
        let mut fields = rendertexture::defaults(size, size);
        fields.0.retain(|(name, _)| name != "m_DepthStencilFormat");
        for (name, value) in [("m_Format", format), ("m_Depth", bits), ("m_Flags", flags)] {
            props::set_field(&mut fields, name, M::Int(value));
        }
        fields
    };
    for format in [1, 3] {
        for (inline, filter) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
            let depth = vm.new_object(&rt)?;
            let mut fields = descriptor(2, format, 32, 0);
            props::set_field(&mut fields, "m_TextureSettings.m_FilterMode",
                M::Int(if inline { 1 - filter } else { filter }));
            let source = material::new_asset(&e, &mut vm, depth, 84, "depth", fields)?;
            rendertexture::ensure_pixels(&e, source)?;
            // No colour data is written. Mistakenly selecting the clear colour
            // would make all four comparisons pass, including the top right.
            e.gfx()?.offscreen_depth.insert(source, vec![0.5, 0.125, 0.875, 0.625]);
            let output = vm.new_object(&rt)?;
            let dest = material::new_asset(&e, &mut vm, output, 84, "result", descriptor(1, 11, 0, 16))?;
            let shader = vm.new_object(&cs)?;
            let fields = asset(inline.then_some(0x154 | filter), true);
            material::new_asset(&e, &mut vm, shader, 72, "comparison", fields)?;
            for (key, object) in [("_Depth", depth), ("_Result", output)] {
                let pid = e.gfx()?.property_id(key);
                vm.invoke(attach.clone(), &[
                    V::Object(shader), V::I32(0), V::I32(pid), V::Object(object),
                ])?;
            }
            vm.invoke(dispatch.clone(), &[
                V::Object(shader), V::I32(0), V::I32(1), V::I32(1), V::I32(1),
            ])?;
            let (bytes, dims) = readback::capture(&e, dest, 0, None, None)?.context("missing UAV")?;
            assert_eq!(dims, [1, 1, 1]);
            assert_eq!(bytes[0].len(), 16);
            let result: [f32; 4] = std::array::from_fn(|i|
                f32::from_le_bytes(bytes[0].as_chunks::<4>().0[i]));
            let last = if filter == 0 { 0. } else { 7. / 16. };
            assert_eq!(result, [1., 0., 1., last], "RT format={format} inline={inline} filter={filter}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires Unity CoreModule with the RenderTextureSubElement SetTexture overload"]
fn installed_compute_comparison_depth_set_texture_dispatch_readback() -> Result<()> {
    use crate::native::{
        bind::{self, material, props, readback, rendertexture},
        session,
    };
    use crysirror_dotnet::clr::{Runtime, Value as V};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64], Some(24),
    );
    bind::install(&mut vm, &e);
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let cs = vm.find_type(asm, "UnityEngine.ComputeShader")?;
    let elem = vm.find_type(asm, "UnityEngine.Rendering.RenderTextureSubElement")?;
    let int = vm.builtin("System.Int32");
    let attach = vm.find_method_by_signature(
        &cs, "SetTexture", &[int.clone(), int.clone(), rt.clone(), int, elem],
    )?;
    let dispatch = vm.find_method(asm, "UnityEngine.ComputeShader", "Dispatch", 4)?;
    for (inline, filter) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
        let mut f = rendertexture::defaults(2, 2);
        for (name, value) in [
            ("m_Depth", 32), ("m_DepthStencilFormat", 93),
            // The inline sampler must override the texture's opposite filter.
            ("m_TextureSettings.m_FilterMode", if inline { 1 - filter } else { filter }),
        ] {
            props::set_field(&mut f, name, M::Int(value));
        }
        let depth = vm.new_object(&rt)?;
        let source = material::new_asset(&e, &mut vm, depth, 84, "depth", f)?;
        rendertexture::ensure_pixels(&e, source)?;
        // Rasterizer depth increases with distance. The D3D11 SRV must expose
        // [0.5, 0.875, 0.125, 0.375], compared as reference >= sampled Z.
        e.gfx()?.offscreen_depth.insert(source, vec![0.5, 0.125, 0.875, 0.625]);
        let mut f = rendertexture::defaults(1, 1);
        props::set_field(&mut f, "m_GraphicsFormat", M::Int(52));
        props::set_field(&mut f, "m_Flags", M::Int(16));
        let output = vm.new_object(&rt)?;
        let dest = material::new_asset(&e, &mut vm, output, 84, "result", f)?;
        let shader = vm.new_object(&cs)?;
        let fields = asset(inline.then_some(0x154 | filter), true);
        material::new_asset(&e, &mut vm, shader, 72, "comparison", fields)?;
        for (name, texture, element) in [("_Depth", depth, 1), ("_Result", output, 0)] {
            let pid = e.gfx()?.property_id(name);
            vm.invoke(attach.clone(), &[
                V::Object(shader), V::I32(0), V::I32(pid), V::Object(texture),
                V::I32(0), V::I32(element),
            ])?;
        }
        vm.invoke(dispatch.clone(), &[
            V::Object(shader), V::I32(0), V::I32(1), V::I32(1), V::I32(1),
        ])?;
        let (bytes, dims) = readback::capture(&e, dest, 0, None, None)?.context("missing UAV")?;
        assert_eq!(dims, [1, 1, 1]);
        assert_eq!(bytes[0].len(), 16);
        let result: [f32; 4] = std::array::from_fn(|i|
            f32::from_le_bytes(bytes[0].as_chunks::<4>().0[i]));
        // Only the top-right tap fails. Weight = 3/4 * 3/4.
        let last = if filter == 0 { 0. } else { 7. / 16. };
        assert_eq!(result, [1., 0., 1., last], "inline={inline} filter={filter}");
    }
    Ok(())
}
