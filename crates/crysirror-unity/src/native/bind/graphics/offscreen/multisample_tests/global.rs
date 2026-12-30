// SPDX-License-Identifier: MPL-2.0
//! Late-bound project SRVs, including depth and color on the same MSAA RT.
use super::*;

#[test]
#[ignore = "installed CoreModule with RenderTextureSubElement and SetTextureFromGlobal"]
fn installed_multisample_global_depth_rebind_and_release() -> anyhow::Result<()> {
    depth_probe(32, 93, [0.625, 0.875, 0.125, 0.375], 0.5, true)
}

#[test]
#[ignore = "installed 2017.4 or 2018.2 CoreModule without RenderTextureSubElement"]
fn installed_legacy_global_default_depth_shadow_and_color() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    assert!(vm.find_type(asm, "UnityEngine.Rendering.RenderTextureSubElement").is_err());
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64], Some(24),
    );
    bind::install(&mut vm, &e);
    let cs = vm.find_type(asm, "UnityEngine.ComputeShader")?;
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let sh = vm.find_type(asm, "UnityEngine.Shader")?;
    let int = vm.builtin("System.Int32");
    let tex = vm.find_type(asm, "UnityEngine.Texture")?;
    let publish = vm.find_method_by_signature(&sh, "SetGlobalTexture", &[int.clone(), tex.clone()])?;
    let direct = vm.find_method_by_signature(&cs, "SetTexture", &[int.clone(), int.clone(), tex])?;
    let from_global = vm.find_method_by_signature(
        &cs, "SetTextureFromGlobal", &[int.clone(), int.clone(), int],
    )?;
    let dispatch = vm.find_method(asm, "UnityEngine.ComputeShader", "Dispatch", 4)?;
    let ms = vm.find_method(asm, "UnityEngine.RenderTexture", "set_bindTextureMS", 1)?;
    let aa = vm.find_method(asm, "UnityEngine.RenderTexture", "set_antiAliasing", 1)?;
    let global = Value::I32(e.gfx()?.property_id("_LegacyGlobal"));
    let input = Value::I32(e.gfx()?.property_id("Depth"));
    let result = Value::I32(e.gfx()?.property_id("Result"));
    let legacy_rt = |width, format, flags| {
        let mut f = rendertexture::defaults(width, 1);
        f.0.retain(|(name, _)| name != "m_DepthStencilFormat");
        props::set_field(&mut f, "m_Depth", M::Int(16));
        props::set_field(&mut f, "m_Format", M::Int(format));
        props::set_field(&mut f, "m_Flags", M::Int(flags));
        f
    };
    for multisampled in [false, true] {
        let obj = vm.new_object(&cs)?;
        let kernels = M::Array(vec![M::Struct(depth_probe_kernel(multisampled))]);
        material::new_asset(&e, &mut vm, obj, 72, "legacy probe", Fields(vec![("kernels".into(), kernels)]))?;
        let shader = Value::Object(obj);
        let output = vm.new_object(&rt)?;
        let out = material::new_asset(&e, &mut vm, output, 84, "ARGBFloat", legacy_rt(1, 11, 16))?;
        vm.invoke(direct.clone(), &[shader.clone(), Value::I32(0), result.clone(), Value::Object(output)])?;
        vm.invoke(from_global.clone(), &[shader.clone(), Value::I32(0), input.clone(), global.clone()])?;
        // The red channel is white on all three targets. Only Depth and
        // Shadowmap expose the rasterized slope through the default SRV.
        for format in [1, 0, 3] {
            let obj = vm.new_object(&rt)?;
            let id = material::new_asset(&e, &mut vm, obj, 84, "legacy slope", legacy_rt(2, format, 0))?;
            let source = Value::Object(obj);
            if multisampled {
                vm.invoke(aa.clone(), &[source.clone(), Value::I32(2)])?;
                vm.invoke(ms.clone(), &[source.clone(), Value::I32(1)])?;
            }
            draw_slope(&e, id)?;
            vm.invoke(publish.clone(), &[global.clone(), source])?;
            rendertexture::clear_color(&e, out, [0.125; 4])?;
            vm.invoke(dispatch.clone(), &[
                shader.clone(), Value::I32(0), Value::I32(1), Value::I32(1), Value::I32(1),
            ])?;
            let (bytes, dims) = bind::readback::capture(&e, out, 0, None, None)?
                .ok_or_else(|| anyhow::anyhow!("missing legacy UAV"))?;
            assert_eq!(dims, [1, 1, 1]);
            let result: [f32; 4] = std::array::from_fn(|i|
                f32::from_le_bytes(bytes[0].as_chunks::<4>().0[i]));
            let codes = match (format, multisampled) {
                (0, _) => [65_535.; 4],
                (_, true) => [40_959., 57_343., 8_192., 24_576.],
                (_, false) => [49_151., 49_151., 16_384., 16_384.],
            };
            assert_eq!(result, codes.map(|v| v / 65_535.), "format={format}, ms={multisampled}");
        }
    }
    Ok(())
}

#[test]
fn global_views_follow_replacement_and_texture_destruction() -> R<()> {
    let e = session::empty_engine("2019.4.9f1", [8, 8]);
    let key = e.gfx()?.property_id("_View");
    material::bind_global_texture(&e, key, Some(7), 2)?;
    assert!(material::bind_global_texture(&e, key, Some(8), 4).is_err());
    let mut g = e.gfx()?;
    assert_eq!(g.global_textures.view("_View"), Some((7, 2)));
    g.global_textures.insert("_View".into(), 7);
    assert_eq!(g.global_textures.view("_View"), Some((7, 3)));
    g.global_textures.insert_view("_Depth".into(), 7, 1);
    g.global_textures.insert_view("_View".into(), 8, 2);
    g.forget_texture(7);
    assert_eq!(g.global_textures.view("_Depth"), None);
    assert_eq!(g.global_textures.view("_View"), Some((8, 2)));
    g.forget_texture(8);
    assert_eq!(g.global_textures.view("_View"), None);
    Ok(())
}

pub(super) fn verify(
    e: &Engine,
    vm: &mut Runtime,
    shader: Value,
    source: Value,
    out: i32,
    slope: [f32; 4],
    probe: impl Fn(&mut Runtime) -> anyhow::Result<[f32; 4]>,
) -> anyhow::Result<()> {
    // Dispatch reports validation failures through a warning, not a managed
    // exception. A known float UAV sentinel detects skipped/stale writes.
    const SENTINEL: [f32; 4] = [0.25; 4];
    let probe = |vm: &mut Runtime| -> anyhow::Result<[f32; 4]> {
        rendertexture::clear_color(e, out, SENTINEL)?;
        probe(vm)
    };
    let cs = e.managed_type(vm, "UnityEngine.ComputeShader")?;
    let asm = cs.assembly;
    let int = vm.builtin("System.Int32");
    let texture = vm.find_type(asm, "UnityEngine.Texture")?;
    let rt = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let element = vm.find_type(asm, "UnityEngine.Rendering.RenderTextureSubElement")?;
    let sh = vm.find_type(asm, "UnityEngine.Shader")?;
    let plain = vm.find_method_by_signature(&sh, "SetGlobalTexture", &[int.clone(), texture.clone()])?;
    let set = vm.find_method_by_signature(
        &sh, "SetGlobalTexture", &[int.clone(), rt.clone(), element.clone()],
    )?;
    let get = vm.find_method_by_signature(&sh, "GetGlobalTexture", std::slice::from_ref(&int))?;
    let from_global = vm.find_method_by_signature(
        &cs, "SetTextureFromGlobal", &[int.clone(), int.clone(), int.clone()],
    )?;
    let property = Value::I32(e.gfx()?.property_id("_GlobalSurface"));
    let input = Value::I32(e.gfx()?.property_id("Depth"));
    vm.invoke(set.clone(), &[property.clone(), source.clone(), Value::I32(1)])?;
    vm.invoke(from_global, &[shader, Value::I32(0), input, property.clone()])?;
    assert_eq!(vm.invoke(get.clone(), std::slice::from_ref(&property))?, Some(source.clone()));
    assert_eq!(probe(vm)?, slope);
    // Color is white over the entire sloped mesh. Replacing the same
    // property with the same object must nevertheless change the view.
    vm.invoke(plain.clone(), &[property.clone(), source.clone()])?;
    assert_eq!(probe(vm)?, [1.; 4]);

    const CB: &str = "UnityEngine.Rendering.CommandBuffer";
    let cb = vm.find_type(asm, CB)?;
    let list = Value::Object(vm.new_object(&cb)?);
    let _list = vm.root(list.as_object()?)?;
    vm.invoke(vm.find_method(asm, CB, ".ctor", 0)?, std::slice::from_ref(&list))?;
    let rti = vm.find_type(asm, "UnityEngine.Rendering.RenderTargetIdentifier")?;
    let convert = vm.find_method_by_signature(&rti, "op_Implicit", &[texture])?;
    let named = vm.find_method_by_signature(&rti, "op_Implicit", std::slice::from_ref(&int))?;
    let record = vm.find_method_by_signature(&cb, "SetGlobalTexture", &[int, rti, element])?;
    let submit = vm.find_method(asm, "UnityEngine.Graphics", "ExecuteCommandBuffer", 1)?;
    let target = vm.invoke(convert.clone(), std::slice::from_ref(&source))?.unwrap();
    vm.invoke(record, &[list.clone(), property.clone(), target, Value::I32(1)])?;
    assert_eq!(probe(vm)?, [1.; 4], "recording changed a global view");
    vm.invoke(submit, &[list])?;
    assert_eq!(probe(vm)?, slope);

    // Same textual name, different identifier kind. Explicit project
    // resources remain addressable. A name-only pipeline target is internal.
    let name = "_CameraDepthAttachment";
    let other = vm.new_object(&rt)?;
    let mut fields = rendertexture::defaults(2, 1);
    props::set_field(&mut fields, "m_AntiAliasing", M::Int(2));
    props::set_field(&mut fields, "m_Flags", M::Int(2048));
    let id = material::new_asset(e, vm, other, 84, name, fields)?;
    rendertexture::clear_color(e, id, [0.; 4])?;
    let other = Value::Object(other);
    let explicit = vm.invoke(convert, std::slice::from_ref(&other))?.unwrap();
    let symbol = e.gfx()?.property_id(name);
    let symbolic = vm.invoke(named, &[Value::I32(symbol)])?.unwrap();
    for v in [&other, &explicit] {
        assert_eq!(bind::srp::targets::global_texture(e, vm, v)?, Some(id));
    }
    assert_eq!(bind::srp::targets::global_texture(e, vm, &symbolic)?, None);
    vm.invoke(set.clone(), &[property.clone(), other.clone(), Value::I32(0)])?;
    assert_eq!(probe(vm)?, [0.; 4]);
    vm.invoke(vm.find_method(asm, "UnityEngine.RenderTexture", "Release", 0)?, &[other])?;
    assert_eq!(probe(vm)?, SENTINEL, "released samples must not be reused");
    vm.invoke(set.clone(), &[property.clone(), source.clone(), Value::I32(1)])?;
    assert_eq!(probe(vm)?, slope);
    vm.invoke(plain, &[property.clone(), Value::Null])?;
    assert_eq!(vm.invoke(get, std::slice::from_ref(&property))?, Some(Value::Null));
    assert_eq!(probe(vm)?, SENTINEL, "unbound SRV must not reuse the last attachment");
    vm.invoke(set, &[property, source, Value::I32(1)])?;
    assert_eq!(probe(vm)?, slope);
    Ok(())
}
