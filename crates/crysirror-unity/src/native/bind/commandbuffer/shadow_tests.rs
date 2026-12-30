// SPDX-License-Identifier: MPL-2.0
//! Unity documents RawDepth as scoped to the current command list.
//! https://docs.unity3d.com/ja/6000.0/ScriptReference/Rendering.CommandBuffer.SetShadowSamplingMode.html
use crate::managed::Value as Field;
use crate::native::{
    Engine,
    bind::{self, material, props, readback, rendertexture},
    session,
};
use anyhow::{Context, Result};
use crysirror_dotnet::clr::{Runtime, Value};

fn red(e: &Engine, id: i32, channels: usize) -> Result<[f32; 4]> {
    let format = if channels == 1 { 18 } else { 20 };
    let (data, dims) = readback::capture(e, id, 0, None, Some(format))?
        .context("missing shadow destination")?;
    assert_eq!(dims, [2, 2, 1]);
    assert_eq!(data.len(), 1);
    assert_eq!(data[0].len(), 4 * channels * 4);
    let (words, _) = data[0].as_chunks::<4>();
    Ok(std::array::from_fn(|i| f32::from_le_bytes(words[i * channels])))
}

#[test]
#[ignore = "set UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION to a player with SetShadowSamplingMode"]
fn installed_command_buffer_shadow_sampling_mode_blit_and_restore() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = if version.starts_with("5.") {
        if dir.join("mscorlib.dll").is_file() {
            vm.load_assembly(&std::fs::read(dir.join("mscorlib.dll"))?)?;
        }
        vm.load_assembly(&std::fs::read(dir.join("UnityEngine.dll"))?)?
    } else {
        vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?
    };
    let e = session::empty_engine_for_target(&version, [64, 64], Some(19));
    bind::install(&mut vm, &e);
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let rti = vm.find_type(asm, "UnityEngine.Rendering.RenderTargetIdentifier")?;
    let mode = vm.find_type(asm, "UnityEngine.Rendering.ShadowSamplingMode")?;
    let cb = vm.find_type(asm, super::CB)?;
    // The original implicit conversion widened from RenderTexture to Texture
    // between the 5.4.6 and 5.5.6 player assemblies.
    let input = if version.starts_with("5.3.") || version.starts_with("5.4.") {
        rt.clone()
    } else {
        vm.find_type(asm, "UnityEngine.Texture")?
    };
    let convert = vm.find_method_by_signature(&rti, "op_Implicit", &[input])?;
    let mode = vm.find_method_by_signature(&cb, "SetShadowSamplingMode", &[rti.clone(), mode])?;
    let blit = vm.find_method_by_signature(&cb, "Blit", &[rti.clone(), rti])?;
    let ctor = vm.find_method(asm, super::CB, ".ctor", 0)?;
    let submit = vm.find_method(asm, "UnityEngine.Graphics", "ExecuteCommandBuffer", 1)?;
    let list = |vm: &mut Runtime| -> Result<_> {
        let obj = vm.new_object(&cb)?;
        let root = vm.root(obj)?;
        vm.invoke(ctor.clone(), &[Value::Object(obj)])?;
        Ok((Value::Object(obj), root))
    };
    let target = |vm: &mut Runtime, format: i64| -> Result<_> {
        let obj = vm.new_object(&rt)?;
        let root = vm.root(obj)?;
        let mut f = rendertexture::defaults(2, 2);
        let shadow = format == 3;
        for (key, n) in [
            ("m_Format", format),
            ("m_Depth", if shadow { 32 } else { 0 }),
            ("m_DepthStencilFormat", if shadow { 93 } else { 0 }),
            ("m_Flags", 0), ("m_ShadowSamplingMode", 0),
        ] {
            props::set_field(&mut f, key, Field::Int(n));
        }
        if !shadow {
            props::set_field(&mut f, "m_GraphicsFormat", Field::Int(if format == 14 { 49 } else { 52 }));
        }
        let id = material::new_asset(&e, vm, obj, 84, "shadow test", f)?;
        rendertexture::ensure_pixels(&e, id)?;
        let value = vm.invoke(convert.clone(), &[Value::Object(obj)])?.context("RTI")?;
        Ok((value, id, root))
    };
    let (shadow, source, _src_root) = target(&mut vm, 3)?;
    for (format, channels) in [(14, 1), (11, 4)] {
        let (a, first, _first_root) = target(&mut vm, format)?;
        let (b, other, _other_root) = target(&mut vm, format)?;
        let (c, before, _before_root) = target(&mut vm, format)?;
        let (d, after, _after_root) = target(&mut vm, format)?;
        let (raw, _raw_root) = list(&mut vm)?;
        let (plain, _plain_root) = list(&mut vm)?;
        let (mixed, _mixed_root) = list(&mut vm)?;
        for id in [first, other, before, after] {
            rendertexture::clear_color(&e, id, [0.; 4])?;
        }
        let set = |vm: &mut Runtime, buffer: &Value, value| -> Result<()> {
            vm.invoke(mode.clone(), &[buffer.clone(), shadow.clone(), Value::I32(value)])?;
            Ok(())
        };
        let copy = |vm: &mut Runtime, buffer: &Value, dest| -> Result<()> {
            vm.invoke(blit.clone(), &[buffer.clone(), shadow.clone(), dest])?;
            Ok(())
        };
        set(&mut vm, &raw, 1)?;
        copy(&mut vm, &raw, a)?;
        copy(&mut vm, &plain, b)?;
        set(&mut vm, &mixed, 1)?;
        copy(&mut vm, &mixed, c)?;
        set(&mut vm, &mixed, 0)?;
        copy(&mut vm, &mixed, d)?;
        assert_eq!(red(&e, first, channels)?, [0.; 4], "recording wrote destination");
        assert_eq!(red(&e, before, channels)?, [0.; 4]);

        // Depth is supplied after recording. Readback starts at the bottom
        // row. None of the nonzero fractions survive an RGBA8 preview exactly.
        for (z, expected) in [
            ([0.125, 0.625, 0.25, 0.9375], [0.75, 0.0625, 0.875, 0.375]),
            ([0.375, 0.0625, 0.75, 0.875], [0.25, 0.125, 0.625, 0.9375]),
        ] {
            e.gfx()?.offscreen_depth.insert(source, z.to_vec());
            vm.invoke(submit.clone(), std::slice::from_ref(&raw))?;
            assert_eq!(red(&e, first, channels)?, expected, "raw format {format}");
            vm.invoke(submit.clone(), std::slice::from_ref(&plain))?;
            // A plain blit with a comparison sampler has no defined colour.
            // Only reject a leaked RawDepth copy, never require a sentinel.
            assert_ne!(red(&e, other, channels)?, expected, "mode escaped command list");
            vm.invoke(submit.clone(), std::slice::from_ref(&mixed))?;
            assert_eq!(red(&e, before, channels)?, expected, "mode changed too early");
            assert_ne!(red(&e, after, channels)?, expected, "CompareDepths did not restore");
        }
    }
    Ok(())
}
