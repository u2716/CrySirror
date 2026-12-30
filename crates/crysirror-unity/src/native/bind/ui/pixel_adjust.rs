// SPDX-License-Identifier: MPL-2.0
//! Graphic.PixelAdjustPoint and GetPixelAdjustedRect select screen-space
//! pixel-perfect canvases in IL. The native calls take element-local points
//! and return local coordinates, even when the supplied canvas is nested.
use super::{Engine, R, Runtime, Shared, Value, canvases_above, host, on, scale_factor};
use crate::native::math::pixel_grid::align;
use glam::{Mat4, Vec2, Vec3};

const OWNER: &str = "UnityEngine.RectTransformUtility";

fn to_pixels(local_to_canvas: Mat4, rect: [f32; 4], scale: f32) -> Mat4 {
    let bottom_left = Vec3::new(rect[0], rect[1], 0.);
    Mat4::from_scale(Vec3::new(scale, scale, 1.))
        * Mat4::from_translation(-bottom_left)
        * local_to_canvas
}

fn grid(e: &Engine, element: &Value, canvas: &Value) -> R<Mat4> {
    let (root, local_to_canvas, bounds) = {
        let w = e.world()?;
        let canvas = w.id(canvas)?;
        if w.obj(canvas)?.class != super::CLASS_CANVAS {
            return Err(host("pixel alignment requires a Canvas"));
        }
        let go = w.owner(canvas)?;
        let root = canvases_above(&w, go).last().copied().unwrap_or(canvas);
        let tr = w.transform_of(w.owner(root)?)?;
        if w.tr(tr)?.rect.is_none() {
            return Err(host("Canvas requires a RectTransform for pixel alignment"));
        }
        let relative = w.world_to_local(tr)? * w.world_matrix(w.id(element)?)?;
        (root, relative, w.rect(tr))
    };
    Ok(to_pixels(local_to_canvas, bounds, scale_factor(e, root)?))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        OWNER,
        &[
            "PixelAdjustPoint_Injected",
            "INTERNAL_CALL_PixelAdjustPoint",
        ],
        4,
        true,
        |e, vm, a| {
            let point = e.layouts.vec2(vm, &a[0])?;
            let matrix = grid(e, &a[1], &a[2])?;
            let ([x, y, ..], _) = align([point.x, point.y, 0., 0.], matrix)?;
            e.layouts.put_vec2(vm, &a[3], Vec2::new(x, y))?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        OWNER,
        &["PixelAdjustRect_Injected", "INTERNAL_CALL_PixelAdjustRect"],
        3,
        true,
        |e, vm, a| {
            let matrix = grid(e, &a[0], &a[1])?;
            let bounds = {
                let w = e.world()?;
                w.rect(w.id(&a[0])?)
            };
            let (adjusted, _) = align(bounds, matrix)?;
            e.layouts.put_rect(vm, &a[2], adjusted)?;
            Ok(None)
        },
    );
}

#[test]
fn scaled_canvas_aligns_shared_edges_relative_to_its_pivot() -> R<()> {
    // An odd device width puts the centre pivot on a half pixel.
    let relative = Mat4::from_translation(Vec3::new(0.125, -0.125, 0.))
        * Mat4::from_scale(Vec3::new(2., 1., 1.));
    let m = to_pixels(relative, [-50.25, -25., 100.5, 50.], 2.);
    let (left, _) = align([0., 0., 1.2, 1.375], m)?;
    let (right, _) = align([1.2, 0., 2., 1.375], m)?;
    let (point, _) = align([1.2, 0., 0., 0.], m)?;
    assert_eq!(left, [0.0625, 0.125, 1.25, 1.5]);
    assert_eq!(left[0] + left[2], right[0]);
    assert_eq!(right[..2], point[..2]);
    Ok(())
}

#[test]
#[ignore = "requires original UIModule and CoreModule"]
fn nested_canvas_uses_root_scale_for_both_managed_adjustments() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::{fs, path::PathBuf};

    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let ui = vm.load_assembly(&fs::read(dir.join("UnityEngine.UIModule.dll"))?)?;
    let e =
        session::empty_engine_for_target(&version, [320, 180], Some(bind::x64_framework_target()?));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Layout", "layout.unity", 0);
    e.world()?.active_scene = scene;
    let ty = vm.find_type(ui, "UnityEngine.Canvas")?;
    let make = |vm: &mut Runtime| -> R<_> {
        let go = bind::core::create_game_object(&e, vm, None, "canvas", true)?;
        let id = bind::core::add_component(&e, vm, go, &ty)?;
        let w = e.world()?;
        Ok((w.transform_of(go)?, w.wrapper(id)?))
    };
    let (root, root_canvas) = make(&mut vm)?;
    let (child, child_canvas) = make(&mut vm)?;
    let set = vm.find_method(ui, "UnityEngine.Canvas", "set_scaleFactor", 1)?;
    vm.invoke(set, &[root_canvas, Value::F32(2.)])?;
    let tr = {
        let mut w = e.world()?;
        w.set_parent(child, Some(root), false)?;
        let r = w.tr_mut(child)?.rect.as_mut().unwrap();
        r.anchored_position = Vec2::new(0.125, -0.125);
        r.pivot = Vec2::ZERO;
        r.size_delta = Vec2::new(8.25, 4.5);
        w.wrapper(child)?
    };
    let zero = e.layouts.new_vec2(&mut vm, Vec2::ZERO)?;
    let origin = vm
        .invoke_static(
            ui,
            OWNER,
            "PixelAdjustPoint",
            &[zero, tr.clone(), child_canvas.clone()],
        )?
        .unwrap();
    let rect = vm
        .invoke_static(ui, OWNER, "PixelAdjustRect", &[tr, child_canvas])?
        .unwrap();
    assert_eq!(e.layouts.vec2(&mut vm, &origin)?, Vec2::new(-0.125, 0.125));
    assert_eq!(e.layouts.rect(&mut vm, &rect)?, [-0.125, 0.125, 8.5, 4.5]);
    Ok(())
}
