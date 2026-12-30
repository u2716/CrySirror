// SPDX-License-Identifier: MPL-2.0
//! Installed HDRP D3D11 kernels with synthetic per-sample stencil data.
//! Also feed the original kernels a split stencil from two rasterized UI rectangles.
use super::{dimensions, record, select, table, tests::original_programs};
use crate::managed::Value;
use crate::native::{bind::rendertexture::msaa, shader_corpus_tests::containers};
use anyhow::{Context, Result};
use crysirror_dxbc::{Shader, compute as cs};

#[test]
#[ignore = "set UNITY_DATA and UNITY_QA_STATE for an installed HDRP player"]
fn installed_hdrp_msaa_stencil_resolve_only() -> Result<()> {
    let names = [
        ("", "MAIN_MSAA_2_RESOLVE_ONLY"),
        ("", "MAIN_MSAA_4_RESOLVE_ONLY"),
        ("", "MAIN_MSAA_8_RESOLVE_ONLY"),
    ];
    let mut seen = [false; 3];
    for (case, index, asset) in original_programs(&names)? {
        let label = names[case].1;
        let samples = [2usize, 4, 8][case];
        let kernel = table(&asset)
            .and_then(|t| t.get(index))
            .and_then(record)
            .context("missing HDRP kernel")?;
        let variant = select(kernel, &[], &[]).context("missing default variant")?;
        assert_eq!(dimensions(variant), Some([8, 8, 1]), "{label}");
        let Some(Value::Bytes(code)) = variant.get("code") else {
            anyhow::bail!("{label}: missing bytecode");
        };
        let programs = containers(code);
        let [bytes] = programs.as_slice() else {
            anyhow::bail!("{label}: expected one DXBC program");
        };
        let shader = Shader::parse(bytes)?;
        let loads = shader
            .program
            .instructions
            .iter()
            .filter(|ins| ins.opcode == 46);
        assert_eq!(loads.count(), samples, "{label}");

        // Every pixel has a distinct eight-bit result. Partition its set bits
        // among the samples, with a shared high bit on the second half of the
        // tile to distinguish OR from addition. The low half tests all lanes
        // independently, even at 8x. Poison .x to catch incorrect swizzling.
        let expected = |p: u32| (p * 91 + 131) & 255;
        let mut data = Vec::with_capacity(64 * samples);
        for p in 0..64 {
            for s in 0..samples {
                let mut mask = if p >= 32 { 128 } else { 0 };
                for bit in (s..8).step_by(samples) {
                    mask |= 1 << bit;
                }
                data.push([u32::MAX, expected(p) & mask, 0, 0]);
            }
        }
        let image = |channels, level| cs::Image {
            width: 8,
            height: 8,
            kind: cs::ImageKind::Array(1),
            encoding: cs::Encoding::Uint,
            channels,
            levels: vec![level],
        };
        let mut views = cs::Images::default();
        views.inputs.insert(0, image(2, data));
        views
            .sample_positions
            .insert(0, msaa::positions(samples).unwrap().to_vec());
        views.outputs.insert(0, image(1, vec![[u32::MAX; 4]; 64]));
        let mut bindings = cs::Bindings::default();
        let mut cb = vec![0; 43 * 4];
        cb[42 * 4..42 * 4 + 2].fill(8f32.to_bits());
        bindings.constants.insert(0, cb);
        let (surface, positions) = drawn_stencil(samples, &asset, index)?;
        let mut raster_views = cs::Images::default();
        raster_views.attachments.insert(0, surface);
        raster_views.sample_positions.insert(0, positions);
        raster_views
            .outputs
            .insert(0, image(1, vec![[u32::MAX; 4]; 64]));
        let mut raster_bindings = cs::Bindings::default();
        raster_bindings.constants = bindings.constants.clone();
        let raster_out =
            cs::dispatch_resources(&shader.program, [1; 3], raster_bindings, raster_views)?;
        for (p, texel) in raster_out.images[&0].levels[0].iter().enumerate() {
            assert_eq!(
                texel[0],
                match p % 8 {
                    0..=2 => 2,
                    3 => 130,
                    _ => 128,
                }
            );
        }
        let output = cs::dispatch_resources(&shader.program, [1; 3], bindings, views)
            .with_context(|| label)?;
        for (p, texel) in output.images[&0].levels[0].iter().enumerate() {
            assert_eq!(
                texel[0],
                expected(p as u32),
                "{label} at ({},{})",
                p % 8,
                p / 8
            );
        }
        seen[case] = true;
    }
    assert_eq!(seen, [true; 3], "must execute 2x, 4x and 8x kernels");
    Ok(())
}

fn drawn_stencil(
    samples: usize,
    asset: &crate::managed::Fields,
    kernel: usize,
) -> Result<(cs::Attachment, Vec<[f32; 2]>)> {
    use super::super::textures::View;
    use crate::native::{
        bind::{self, graphics::offscreen, material, props, rendertexture},
        session,
    };
    use crysirror_dotnet::clr::{Runtime, Value as V};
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
    let cs = vm.find_type(asm, "UnityEngine.ComputeShader")?;
    let obj = vm.new_object(&rt)?;
    let mut f = rendertexture::defaults(8, 8);
    for (name, value) in [
        ("m_Dimension", 5),
        ("m_AntiAliasing", samples as i64),
        ("m_Flags", 2048),
    ] {
        props::set_field(&mut f, name, Value::Int(value));
    }
    let target = material::new_asset(&e, &mut vm, obj, 84, "msaa", f)?;
    offscreen::multisample_tests::draw_stencil_edge(&e, target)?;
    let shader = vm.new_object(&cs)?;
    let id = material::new_asset(&e, &mut vm, shader, 72, "resolve", asset.clone())?;
    let int = vm.builtin("System.Int32");
    let element = vm.find_type(asm, "UnityEngine.Rendering.RenderTextureSubElement")?;
    let attach = vm.find_method_by_signature(
        &cs,
        "SetTexture",
        &[int.clone(), int.clone(), rt.clone(), int.clone(), element.clone()],
    )?;
    let pid = e.gfx()?.property_id("_StencilTexture");
    // Read the same attachment as depth first. Plane-major rows must stay
    // in order, and conversion to shader space must happen exactly once.
    let z: Vec<f32> = (0..samples * 64).map(|i| (i % 3) as f32 * 0.5).collect();
    e.gfx()?.offscreen_depth.insert(target, z.clone());
    vm.invoke(attach.clone(), &[
        V::Object(shader), V::I32(kernel as i32), V::I32(pid),
        V::Object(obj), V::I32(0), V::I32(1),
    ])?;
    let depth = View::resolve(&e, id, kernel as i32, "_StencilTexture", 5, false)?;
    let mut remaining = z.len() * 4;
    let (plane, _) = depth.snapshot_ms(&e, &mut remaining)?;
    assert_eq!(remaining, 0);
    let super::super::textures::Multisample::Attachment(cs::Attachment {
        samples: cs::AttachmentSamples::Depth(values), ..
    }) = plane else { anyhow::bail!("expected depth attachment") };
    assert_eq!(values.len(), z.len());
    for (sample, input) in values.iter().zip(z) {
        assert!((*sample - (1. - input)).abs() < 1e-6);
    }
    vm.invoke(
        attach.clone(),
        &[
            V::Object(shader),
            V::I32(kernel as i32),
            V::I32(pid),
            V::Object(obj),
            V::I32(0),
            V::I32(2),
        ],
    )?;
    let view = View::resolve(&e, id, kernel as i32, "_StencilTexture", 5, false)?;
    let mut budget = 64 * samples - 1;
    assert!(view.snapshot_ms(&e, &mut budget).is_err());
    assert_eq!(budget, 64 * samples - 1);
    budget += 1;
    let (data, positions) = view.snapshot_ms(&e, &mut budget)?;
    assert_eq!(budget, 0);
    let super::super::textures::Multisample::Attachment(surface) = data else {
        anyhow::bail!("missing compact stencil snapshot")
    };
    let cs::AttachmentSamples::Stencil(data) = &surface.samples else {
        anyhow::bail!("unexpected depth snapshot")
    };
    assert_eq!(data.len(), 64 * samples);
    for (i, texel) in data.iter().enumerate() {
        let col = i % 8;
        let expected = if col as f32 + positions[i / 64][0] < 3. {
            2
        } else {
            128
        };
        assert_eq!(*texel, expected, "stencil sample {i}");
    }
    let output = vm.new_object(&rt)?;
    let mut f = rendertexture::defaults(8, 8);
    for (name, value) in [
        ("m_Dimension", 5),
        ("m_GraphicsFormat", 37),
        ("m_Flags", 16),
    ] {
        props::set_field(&mut f, name, Value::Int(value));
    }
    let dest = material::new_asset(&e, &mut vm, output, 84, "stencil output", f)?;
    let output_property = e.gfx()?.property_id("_OutputStencilBuffer");
    vm.invoke(
        attach,
        &[
            V::Object(shader),
            V::I32(kernel as i32),
            V::I32(output_property),
            V::Object(output),
            V::I32(0),
            V::I32(0),
        ],
    )?;
    let mut globals = vec![0.; 43 * 4];
    globals[42 * 4..42 * 4 + 2].fill(8.);
    super::super::textures::tests::constant(&e, id, &mut vm, "ShaderVariablesGlobal", globals)?;
    let run = vm.find_method(asm, "UnityEngine.ComputeShader", "Dispatch", 4)?;
    let check = |vm: &mut Runtime, route: &str| -> Result<()> {
        // A failed dispatch leaves the prior UAV untouched. Reset even
        // when the two routes should produce identical output.
        rendertexture::clear_color(&e, dest, [217.; 4])?;
        vm.invoke(
            run.clone(),
            &[
                V::Object(shader),
                V::I32(kernel as i32),
                V::I32(1),
                V::I32(1),
                V::I32(1),
            ],
        )?;
        let (bytes, dims) =
            bind::readback::capture(&e, dest, 0, None, None)?.context("typed output")?;
        assert_eq!(dims, [8, 8, 1]);
        assert_eq!(bytes[0].len(), 64 * 4);
        for (pixel, word) in bytes[0].as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(
                u32::from_le_bytes(*word),
                match pixel % 8 {
                    0..=2 => 2,
                    3 => 130,
                    _ => 128,
                },
                "{route}: {samples}x, pixel {pixel}"
            );
        }
        Ok(())
    };
    check(&mut vm, "direct")?;
    let sh = vm.find_type(asm, "UnityEngine.Shader")?;
    let set = vm.find_method_by_signature(&sh, "SetGlobalTexture", &[int.clone(), rt, element])?;
    let bind = vm.find_method_by_signature(
        &cs, "SetTextureFromGlobal", &[int.clone(), int.clone(), int],
    )?;
    let global = e.gfx()?.property_id("_ResolveStencilSource");
    vm.invoke(set, &[V::I32(global), V::Object(obj), V::I32(2)])?;
    vm.invoke(bind, &[V::Object(shader), V::I32(kernel as i32), V::I32(pid), V::I32(global)])?;
    // Verify the direct slot really has been replaced. A stale direct
    // binding to the same instance would otherwise mask a missing setter.
    assert!(matches!(
        e.gfx()?.compute_textures.get(&(id, kernel as i32, pid)),
        Some(super::super::textures::Binding::Global(p)) if *p == global
    ));
    check(&mut vm, "global stencil")?;
    Ok((surface, positions))
}

// Run the installed 8x resolve at full HD. The old expanded input alone
// cost 253 MiB, before allocating the output UAV. Each pixel must read
// all eight planes. Alternate rows catch a wrong row or plane stride.
#[test]
#[ignore = "requires original HDRP compute assets and isolated UNITY_QA_STATE"]
fn installed_hdrp_full_size_stencil() -> Result<()> {
    let names = [("", "MAIN_MSAA_8_RESOLVE_ONLY")];
    let mut checked = 0;
    for (_, index, asset) in original_programs(&names)? {
        let kernel = super::super::execute::load(&asset, index, &[], &[])?;
        cs::validate_kernel(&kernel.program)?;
        let (width, height) = (1920u32, 1080u32);
        let size = width as usize * height as usize;
        let expected = |p: usize| ((p % 191 + 73 * (p / width as usize)) & 255) as u8;
        let planes = (0..8)
            .flat_map(|bit| (0..size).map(move |p| expected(p) & (1 << bit)))
            .collect::<Vec<_>>();
        let bytes = planes.len() + 16 * size;
        assert!(bytes <= 128 << 20);
        let mut views = cs::Images::default();
        views.attachments.insert(0, cs::Attachment {
            width, height, kind: cs::ImageKind::Array(1),
            samples: cs::AttachmentSamples::Stencil(planes),
        });
        views.sample_positions.insert(0, msaa::positions(8)?.to_vec());
        views.outputs.insert(0, cs::Image {
            width, height, kind: cs::ImageKind::Array(1), encoding: cs::Encoding::Uint,
            channels: 1, levels: vec![vec![[u32::MAX; 4]; size]],
        });
        let mut bindings = cs::Bindings::default();
        let mut cb = vec![0; 43 * 4];
        cb[42 * 4] = (width as f32).to_bits();
        cb[42 * 4 + 1] = (height as f32).to_bits();
        bindings.constants.insert(0, cb);
        let result = cs::dispatch_resources(&kernel.program, [width / 8, height / 8, 1], bindings, views)?;
        for (p, value) in result.images[&0].levels[0].iter().enumerate() {
            assert_eq!(value[0], u32::from(expected(p)), "8x stencil at pixel {p}");
        }
        eprintln!("8x stencil checked {size} pixels, input + output texels={bytes} bytes");
        checked += 1;
    }
    assert!(checked > 0);
    Ok(())
}
