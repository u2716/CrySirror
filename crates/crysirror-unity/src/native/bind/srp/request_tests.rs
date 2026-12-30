// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "requires stock Unity 6 Mono modules and CameraRenderRequest.dll"]
fn original_camera_submit_custom_request() -> anyhow::Result<()> {
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["SharedInternals", "ManagedKernel", "Scripting", "Core"] {
        let path = dir.join(format!("UnityEngine.{name}Module.dll"));
        if path.exists() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let scripting = dir.join("Unity.Scripting.dll");
    if scripting.exists() {
        vm.load_assembly(&fs::read(scripting)?)?;
    }
    let script = vm.load_assembly(&fs::read(env::var("UNITY_REQUEST_HARNESS")?)?)?;
    let e = session::empty_engine_for_target(
        &env::var("UNITY_FRAMEWORK_VERSION")?,
        [320, 180],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Preview", "Preview.unity", 0);
    e.world()?.scene_mut(scene).unwrap().loaded = true;
    e.world()?.active_scene = scene;
    let result = vm
        .invoke_static(script, "RequestPipeline", "Run", &[])?
        .unwrap();
    assert_eq!(
        result.as_i32()?,
        1,
        "request identity, destination pixels and regular render"
    );
    let gfx = e.gfx()?;
    assert!(!gfx.srp.running && !gfx.srp.active && gfx.srp.alone.is_none());
    Ok(())
}

// Player CoreModule defines a private SubmitBuiltInObjectIDRenderRequest but the
// public managed entry throws before reaching it. Test the real generic methods,
// including their result and destination side effects, without an editor fallback.
#[test]
#[ignore = "requires UNITY_FRAMEWORK_DIR, UNITY_FRAMEWORK_VERSION and UNITY_FRAMEWORK_TARGET for a 2022.3/2023.x player"]
fn original_player_object_id_request_rejects_without_writing_target() -> anyhow::Result<()> {
    const REQUEST: &str = "UnityEngine.Rendering.ObjectIdRequest";
    const PIPELINE: &str = "UnityEngine.Rendering.RenderPipeline";
    const CAMERA: &str = "UnityEngine.Camera";
    let target = match env::var("UNITY_FRAMEWORK_TARGET")?.as_str() {
        "win64" => 19,
        "linux64" => 24,
        other => anyhow::bail!("unsupported player target {other}"),
    };
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version, [32, 32], Some(target));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Preview", "Preview.unity", 0);
    e.world()?.scene_mut(scene).unwrap().loaded = true;
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "camera", false)?;
    let camera_ty = vm.find_type(asm, CAMERA)?;
    let camera = bind::core::add_component(&e, &mut vm, go, &camera_ty)?;
    let rt_ty = vm.find_type(asm, "UnityEngine.RenderTexture")?;
    let rt_obj = vm.new_object(&rt_ty)?;
    let _target = vm.root(rt_obj)?;
    let rt = material::new_asset(
        &e,
        &mut vm,
        rt_obj,
        rendertexture::CLASS_RENDER_TEXTURE,
        "sentinel",
        rendertexture::defaults(2, 2),
    )?;
    rendertexture::ensure_pixels(&e, rt)?;
    rendertexture::clear_color(&e, rt, [1., 0., 1., 1.])?;
    let before = material::pixels(&e, rt)?.unwrap();
    assert_eq!(&*before.rgba, [255, 0, 255, 255].repeat(4).as_slice());
    let ty = vm.find_type(asm, REQUEST)?;
    let request = vm.new_object(&ty)?;
    let _request = vm.root(request)?;
    let args = [e.world()?.wrapper(camera)?, Value::Object(request)];
    let ctor = vm.find_method(asm, REQUEST, ".ctor", 4)?;
    vm.invoke(
        ctor,
        &[
            args[1].clone(),
            Value::Object(rt_obj),
            Value::I32(0),
            Value::I32(-1),
            Value::I32(0),
        ],
    )?;
    let result = vm.find_method(asm, REQUEST, "get_result", 0)?;
    let mut supports = vm.find_method(asm, PIPELINE, "SupportsRenderRequest", 2)?;
    supports.method_args = vec![ty.clone()].into();
    assert_eq!(vm.invoke(supports, &args)?.unwrap().as_i32()?, 0);
    for (owner, arity) in [(CAMERA, 1), (PIPELINE, 2)] {
        let mut submit = vm.find_method(asm, owner, "SubmitRenderRequest", arity)?;
        submit.method_args = vec![ty.clone()].into();
        let err = vm.invoke(submit, &args).unwrap_err().to_string();
        assert!(
            err.contains("ArgumentException")
                && err.contains("The Built-In Render Pipeline does not support ObjectIdRequest outside of the editor."),
            "{owner}: {err}"
        );
        assert_eq!(vm.invoke(result.clone(), &args[1..])?, Some(Value::Null));
        let after = material::pixels(&e, rt)?.unwrap();
        assert_eq!(before.revision, after.revision);
        assert_eq!(before.rgba, after.rgba);
    }
    // The player's decoder remains usable independently of the editor renderer.
    // Each component is truncated after multiplying by 255, including the alpha byte.
    let color = e.layouts.make(&mut vm, "UnityEngine.Color", &[0.25, 0.5, 0.75, 1.])?;
    let id = vm.invoke_static(
        asm,
        "UnityEngine.Rendering.ObjectIdResult",
        "DecodeIdFromColor",
        &[color],
    )?;
    assert_eq!(id.unwrap().as_i32()?, i32::from_le_bytes([63, 127, 191, 255]));
    Ok(())
}
