// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{
    bind,
    gfx::{MeshData, SubMesh},
    render, session,
};
use std::{fs, path::PathBuf, sync::Arc};

struct CanvasTest {
    vm: Runtime,
    e: Shared,
    ui: usize,
    receiver: Value,
    parent: i32,
    tr: i32,
    id: i32,
}

fn setup(rect: bool) -> anyhow::Result<CanvasTest> {
    let dir = PathBuf::from(std::env::var("UNITY_MODULES_2017")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for file in [
        "mscorlib.dll",
        "UnityEngine.CoreModule.dll",
        "UnityEngine.SharedInternalsModule.dll",
    ] {
        vm.load_assembly(&fs::read(dir.join(file))?)?;
    }
    let ui = vm.load_assembly(&fs::read(dir.join("UnityEngine.UIModule.dll"))?)?;
    let e = session::empty_engine("2017.4.24f1", [320, 240]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Clipping", "Clipping.unity", 0);
    e.world()?.active_scene = scene;
    let root = bind::core::create_game_object(&e, &mut vm, None, "Root", rect)?;
    let child = bind::core::create_game_object(&e, &mut vm, None, "Quad", rect)?;
    let canvas = vm.find_type(ui, "UnityEngine.Canvas")?;
    bind::core::add_component(&e, &mut vm, root, &canvas)?;
    let renderer = vm.find_type(ui, "UnityEngine.CanvasRenderer")?;
    let id = bind::core::add_component(&e, &mut vm, child, &renderer)?;
    let (receiver, parent, tr) = {
        let mut w = e.world()?;
        let parent = w.transform_of(root)?;
        let tr = w.transform_of(child)?;
        w.set_parent(tr, Some(parent), false)?;
        (w.wrapper(id)?, parent, tr)
    };
    Ok(CanvasTest {
        vm,
        e,
        ui,
        receiver,
        parent,
        tr,
        id,
    })
}

#[test]
#[ignore = "UNITY_MODULES_2017 pointing to the original 2017.4.24f1 Managed directory"]
fn installed_legacy_canvas_clip_uses_offset_rect_extents() -> anyhow::Result<()> {
    let CanvasTest {
        mut vm,
        e,
        ui,
        receiver,
        id,
        ..
    } = setup(false)?;
    let quad = Arc::new(MeshData {
        positions: vec![
            Vec3::ZERO,
            Vec3::X * 128.,
            Vec3::new(128., 128., 0.),
            Vec3::Y * 128.,
        ],
        colors: vec![[1.; 4]; 4],
        submeshes: vec![SubMesh {
            topology: 0,
            indices: vec![0, 1, 2, 0, 2, 3],
            base_vertex: 0,
        }],
        ..Default::default()
    });
    update(&e, id, |s| s.mesh = Some(quad))?;
    let bounds = |vm: &mut Runtime| -> anyhow::Result<[f32; 4]> {
        let frame = render::frame(&e, vm)?;
        let mut lo = Vec2::splat(f32::INFINITY);
        let mut hi = Vec2::splat(f32::NEG_INFINITY);
        for packet in frame.groups.into_iter().flat_map(|g| g.parts) {
            for index in &packet.part.indices {
                let [x, y, ..] = packet.part.vertices[*index as usize].position;
                let p = Vec2::new(x, 240. - y);
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        Ok([lo.x, lo.y, hi.x, hi.y])
    };
    let enable = vm.find_method(ui, "UnityEngine.CanvasRenderer", "EnableRectClipping", 1)?;
    let disable = vm.find_method(ui, "UnityEngine.CanvasRenderer", "DisableRectClipping", 0)?;
    let full = [0., 0., 128., 128.];
    assert_eq!(bounds(&mut vm)?, full);
    // Exercise the real public CIL wrapper and INTERNAL_CALL_... byref Rect.
    for (xywh, expected) in [
        ([24., 12., 48., 32.], [24., 12., 72., 44.]),
        ([-12., 8., 36., 56.], [0., 8., 24., 64.]),
    ] {
        let rect = e.layouts.new_rect(&mut vm, xywh)?;
        vm.invoke(enable.clone(), &[receiver.clone(), rect])?;
        let actual = bounds(&mut vm)?;
        for (got, want) in actual.into_iter().zip(expected) {
            assert!(
                (got - want).abs() < 1e-4,
                "{xywh:?}: {actual:?} vs {expected:?}"
            );
        }
    }
    vm.invoke(disable, &[receiver])?;
    assert_eq!(bounds(&mut vm)?, full);
    Ok(())
}

#[test]
#[ignore = "UNITY_MODULES_2017 pointing to the original 2017.4.24f1 Managed directory"]
fn installed_canvas_movement_tracks_geometry_until_rebuild() -> anyhow::Result<()> {
    let CanvasTest {
        mut vm,
        e,
        ui,
        receiver,
        id,
        parent,
        tr,
    } = setup(true)?;
    let get = vm.find_method(ui, "UnityEngine.CanvasRenderer", "get_hasMoved", 0)?;
    let moved = |vm: &mut Runtime| -> anyhow::Result<bool> {
        match vm.invoke(get.clone(), std::slice::from_ref(&receiver))? {
            Some(Value::I32(v)) => Ok(v != 0),
            other => anyhow::bail!("unexpected hasMoved value {other:?}"),
        }
    };
    assert!(moved(&mut vm)?);
    refresh_canvas_depths(&e)?;
    assert!(!moved(&mut vm)?);
    let revision = e.gfx()?.canvas_positions[&id].0;
    refresh_canvas_depths(&e)?;
    assert_eq!(e.gfx()?.canvas_positions[&id].0, revision);
    // Root canvas sizing can write a rect without marking descendants.
    e.world()?.tr_mut(parent)?.rect.as_mut().unwrap().size_delta.y += 4.;
    refresh_canvas_depths(&e)?;
    assert!(e.gfx()?.canvas_positions[&id].0 > revision);
    assert!(!moved(&mut vm)?);
    let root = e.world()?.owner(parent)?;
    e.world()?.go_mut(root)?.active_self = false;
    refresh_canvas_depths(&e)?;
    assert!(moved(&mut vm)?);
    e.world()?.go_mut(root)?.active_self = true;
    refresh_canvas_depths(&e)?;
    assert!(!moved(&mut vm)?);
    e.world()?.set_local_position(parent, Vec3::Y)?;
    e.world()?.tr_mut(tr)?.has_changed = false;
    assert!(moved(&mut vm)? && moved(&mut vm)?);
    refresh_canvas_depths(&e)?;
    assert!(!moved(&mut vm)?);
    e.world()?.tr_mut(tr)?.rect.as_mut().unwrap().size_delta.x += 10.;
    assert!(moved(&mut vm)?);
    refresh_canvas_depths(&e)?;
    update(&e, id, |r| r.color = [0.5; 4])?;
    assert!(!moved(&mut vm)?);
    canvas_renderer_native::replace_mesh(&e, &mut vm, id, Some(Arc::new(Default::default())))?;
    assert!(moved(&mut vm)?);
    refresh_canvas_depths(&e)?;
    assert!(!moved(&mut vm)?);
    Ok(())
}

#[test]
#[ignore = "requires installed Unity Mono modules and mcs"]
fn original_canvas_event_phase_order() -> anyhow::Result<()> {
    use std::{env, process::Command, time::{SystemTime, UNIX_EPOCH}};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?).canonicalize()?;
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    if dir.join("Unity.Scripting.dll").is_file() {
        vm.load_assembly(&fs::read(dir.join("Unity.Scripting.dll"))?)?;
    }
    for module in ["SharedInternals", "ManagedKernel", "Scripting", "Core"] {
        let path = dir.join(format!("UnityEngine.{module}Module.dll"));
        if path.is_file() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let ui = vm.load_assembly(&fs::read(dir.join("UnityEngine.UIModule.dll"))?)?;
    let pre = vm.find_method(ui, "UnityEngine.Canvas", "add_preWillRenderCanvases", 1).is_ok();
    let scratch = env::temp_dir().join(format!("canvas-events-{}-{}",
        std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()));
    fs::create_dir(&scratch)?;
    fs::write(scratch.join("Events.cs"), r#"
using UnityEngine;
public static class Events {
    static int history;
    static void Pre() { history = history * 10 + 1; }
    static void Will() { history = history * 10 + 2; }
    public static void Register() {
        Canvas.willRenderCanvases += Will;
#if HAS_PRE
        Canvas.preWillRenderCanvases += Pre;
#endif
    }
    public static int Take() { int h = history; history = 0; return h; }
}"#)?;
    let mut compile = Command::new("mcs");
    compile.current_dir(&scratch)
        .args(["-target:library", "-r:Facades/netstandard", "-out:Events.dll", "Events.cs"])
        .arg(format!("-r:{}", dir.join("UnityEngine.CoreModule.dll").display()))
        .arg(format!("-r:{}", dir.join("UnityEngine.UIModule.dll").display()));
    for dependency in ["Unity.Scripting.dll", "UnityEngine.ManagedKernelModule.dll"] {
        let path = dir.join(dependency);
        if path.is_file() {
            compile.arg(format!("-r:{}", path.display()));
        }
    }
    if pre {
        compile.arg("-define:HAS_PRE");
    }
    let built = compile.output()?;
    let bytes = fs::read(scratch.join("Events.dll"));
    fs::remove_dir_all(&scratch)?;
    anyhow::ensure!(built.status.success(), "{} {}", String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr));
    let asm = vm.load_assembly(&bytes?)?;
    let e = session::empty_engine(&version, [320, 180]);
    bind::install(&mut vm, &e);
    let register = vm.find_method(asm, "Events", "Register", 0)?;
    let take = vm.find_method(asm, "Events", "Take", 0)?;
    let force = vm.find_method(ui, "UnityEngine.Canvas", "ForceUpdateCanvases", 0)?;
    vm.invoke(register, &[])?;
    vm.invoke(force, &[])?;
    let manual = vm.invoke(take.clone(), &[])?.unwrap().as_i32()?;
    assert_eq!(manual, if pre { 12 } else { 2 });
    crate::native::lifecycle::will_render_canvases(&e, &mut vm)?;
    assert_eq!(vm.invoke(take, &[])?.unwrap().as_i32()?, manual);
    Ok(())
}
