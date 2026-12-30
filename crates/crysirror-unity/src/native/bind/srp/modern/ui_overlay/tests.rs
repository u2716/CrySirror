// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{
    bind::{
        self,
        physics::named,
        srp::{self, context::Queued2019, targets::Output},
    },
    gfx::{MeshData, SubMesh},
    session,
};
use crysirror_dotnet::clr::value::ManagedByRef;
use glam::Vec3;
use std::{fs, path::PathBuf, sync::Arc};

#[test]
fn overlay_waits_for_submit_and_rejects_texture_output() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [320, 180]);
    let snapshot = Arc::new(vec![render::Group {
        camera: None,
        key: (1, 0, 0, 0),
        parts: Vec::new(),
    }]);
    let replay =
        |vm: &mut Runtime| context::replay(&e, vm, Queued2019::UiOverlay(snapshot.clone()));
    e.gfx()?.srp.output = Output::Texture(42);
    assert!(replay(&mut vm).is_err());
    assert!(e.gfx()?.srp.draws.overlays.is_empty());
    e.gfx()?.srp.output = Output::Scene;
    replay(&mut vm)?;
    let g = e.gfx()?;
    assert!(g.srp.submitted.overlays.is_empty());
    assert!(Arc::ptr_eq(&g.srp.draws.overlays[0], &snapshot));
    Ok(())
}

#[test]
#[ignore = "requires original Core and UI modules with the one-camera overlay list"]
fn original_overlay_list_snapshots_visible_geometry_and_expires() -> anyhow::Result<()> {
    original_overlay(true)
}

#[test]
#[ignore = "requires original Core and UI modules with DrawUIOverlay"]
fn original_direct_draw_records_geometry_before_submit() -> anyhow::Result<()> {
    original_overlay(false)
}

fn original_overlay(use_list: bool) -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "mscorlib",
        "netstandard",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule",
        "UnityEngine.UIModule",
    ] {
        let file = dir.join(format!("{name}.dll"));
        if file.is_file() {
            vm.load_assembly(&fs::read(file)?)?;
        }
    }
    assert!(if use_list {
        supported(&vm)
    } else {
        direct_draw(&vm)
    });
    let e =
        session::empty_engine_for_target(&version, [320, 180], Some(bind::x64_framework_target()?));
    bind::install(&mut vm, &e);
    let ty = e.managed_type(&vm, CTX)?;
    let ctx = named(&e, &mut vm, CTX, &[("m_Ptr", Value::NativeInt(17))])?;
    let boxed = vm.box_value(ctx, &ty)?.as_object()?;
    let _root = vm.root(boxed)?;
    let ctx = Value::ByRef(ManagedByRef::Boxed(boxed));
    let scene = e.world()?.new_scene("Overlay", "overlay.unity", 0);
    e.world()?.active_scene = scene;
    let camera = bind::core::create_game_object(&e, &mut vm, None, "camera", false)?;
    let panel = bind::core::create_game_object(&e, &mut vm, None, "panel", true)?;
    let add = |vm: &mut Runtime, go, name: &str| {
        let ty = e.managed_type(vm, name)?;
        bind::core::add_component(&e, vm, go, &ty)
    };
    let cam = add(&mut vm, camera, "UnityEngine.Camera")?;
    let camera = e.world()?.wrapper(cam)?;
    add(&mut vm, panel, "UnityEngine.Canvas")?;
    let renderer = add(&mut vm, panel, "UnityEngine.CanvasRenderer")?;
    {
        let mut g = e.gfx()?;
        g.srp.running = true;
        g.srp.epoch = 17;
    }
    let submit = vm.find_method(ty.assembly, CTX, "Submit", 0)?;
    let draw = |vm: &mut Runtime| -> R<()> {
        let m = vm.find_method(ty.assembly, CTX, "DrawUIOverlay", 1)?;
        vm.invoke(m, &[ctx.clone(), camera.clone()])?;
        Ok(())
    };
    let make = if use_list {
        Some(vm.find_method(ty.assembly, CTX, "CreateUIOverlayRendererList", 1)?)
    } else {
        None
    };
    let status = if use_list {
        Some(vm.find_method(ty.assembly, CTX, "QueryRendererListStatus", 1)?)
    } else {
        None
    };
    let create = |vm: &mut Runtime| {
        vm.invoke(make.clone().unwrap(), &[ctx.clone(), camera.clone()])
            .map(Option::unwrap)
    };
    let query = |vm: &mut Runtime, list: &Value| {
        vm.invoke(status.clone().unwrap(), &[ctx.clone(), list.clone()])?
            .unwrap()
            .as_i32()
    };
    if use_list {
        let empty = create(&mut vm)?;
        assert_eq!(query(&mut vm, &empty)?, 0);
    }
    e.gfx()?.renderers.entry(renderer).or_default().mesh = Some(Arc::new(MeshData {
        positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
        submeshes: vec![SubMesh {
            indices: vec![0, 1, 2],
            ..Default::default()
        }],
        ..Default::default()
    }));
    let visible = if use_list {
        Some(create(&mut vm)?)
    } else {
        draw(&mut vm)?;
        assert!(e.gfx()?.srp.submitted.overlays.is_empty());
        None
    };
    e.gfx()?.renderers.get_mut(&renderer).unwrap().cull = true;
    if let Some(list) = &visible {
        assert_eq!(query(&mut vm, list)?, 1);
        let hidden = create(&mut vm)?;
        assert_eq!(query(&mut vm, &hidden)?, 0);
        srp::draw_list(&e, &mut vm, list)?;
    }
    vm.invoke(submit, std::slice::from_ref(&ctx))?;
    {
        let mut g = e.gfx()?;
        assert_eq!(g.srp.submitted.overlays.len(), 1);
        assert_eq!(g.srp.submitted.overlays[0][0].parts.len(), 1);
        g.srp.epoch += 1;
    }
    // Re-enable the live renderer. The recorded overlay must replace the
    // automatic one for exactly one frame, never duplicate it.
    e.gfx()?.renderers.get_mut(&renderer).unwrap().cull = false;
    let screen = glam::Vec2::new(320., 180.);
    let displayed = render::frame_canvases(&e, &mut vm, screen)?;
    assert_eq!(displayed.len(), 1);
    assert_eq!(displayed[0].parts.len(), 1);
    assert!(e.gfx()?.srp.submitted.overlays.is_empty());
    e.gfx()?.renderers.get_mut(&renderer).unwrap().cull = true;
    assert!(
        render::frame_canvases(&e, &mut vm, screen)?
            .iter()
            .all(|g| g.parts.is_empty())
    );
    if let Some(list) = &visible {
        assert_eq!(query(&mut vm, list)?, -2);
        assert!(srp::draw_list(&e, &mut vm, list).is_err());
    } else {
        assert!(draw(&mut vm).is_err());
    }
    Ok(())
}
