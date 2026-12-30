// SPDX-License-Identifier: MPL-2.0
//! Script-visible hierarchy changes. Loading and cloning use World directly
//! while their component tables are still incomplete.
use super::*;
use crate::native::bind::ui;

fn message(e: &Engine, vm: &mut Runtime, go: i32, name: &str) -> R<()> {
    for id in lifecycle::scripts_of(e, &[go])? {
        // A previous callback can destroy, disable or move an object.
        let ready = {
            let w = e.world()?;
            w.objects.get(&id).is_some_and(|o| {
                matches!(&o.kind,Kind::Script(s)
                if s.awoken && !s.destroying && s.go == Some(go))
            }) && w.active_in_hierarchy(go)
        };
        if ready {
            lifecycle::send(e, vm, id, name)?;
        }
    }
    Ok(())
}

pub(super) fn children_changed(e: &Engine, vm: &mut Runtime, parent: i32) -> R<()> {
    let go = { e.world()?.tr(parent).ok().map(|t| t.go) };
    if let Some(go) = go {
        message(e, vm, go, "OnTransformChildrenChanged")?;
    }
    Ok(())
}

pub(super) fn reparent(
    e: &Engine,
    vm: &mut Runtime,
    tr: i32,
    parent: Option<i32>,
    keep: bool,
) -> R<()> {
    let (go, old, was_active, canvases) = {
        let w = e.world()?;
        let t = w.tr(tr)?;
        if t.parent == parent {
            return Ok(());
        }
        // Reject a cycle before Graphic.OnBeforeTransformParentChanged
        // can remove the graphic from its old raycaster.
        let mut ancestor = parent;
        while let Some(p) = ancestor {
            if p == tr {
                return Err(host("cannot parent a transform to its descendant"));
            }
            ancestor = w.tr(p)?.parent;
        }
        (
            t.go,
            t.parent,
            w.active_in_hierarchy(t.go),
            ui::canvases_above(&w, t.go),
        )
    };
    if was_active {
        message(e, vm, go, "OnBeforeTransformParentChanged")?;
    }
    let (active, canvas_changed, subtree, activation_changed) = {
        let mut w = e.world()?;
        if w.tr(tr)?.parent != old {
            return Ok(());
        }
        // OnBeforeTransformParentChanged can itself toggle activation.
        let before = w.active_in_hierarchy(go);
        w.set_parent(tr, parent, keep)?;
        let active = w.active_in_hierarchy(go);
        let changed = canvases != ui::canvases_above(&w, go);
        let subtree = if changed || active != before {
            w.hierarchy(go)
        } else {
            vec![]
        };
        (active, changed, subtree, before != active)
    };
    // SetActive during OnBeforeTransformParentChanged already delivered
    // its own callbacks. Compare against that state for every subsystem.
    if activation_changed {
        if !active {
            super::super::physics2d::clear_inactive_pairs(e)?;
        }
        super::super::nav_settings::hierarchy_activation(e, &subtree, active)?;
    }
    super::super::physics2d::low_level::watchers::reparented(e, vm, tr)?;
    if activation_changed {
        super::super::camera::sorting_2017::refresh_objects(e, &subtree)?;
        lifecycle::refresh(e, vm, &lifecycle::scripts_of(e, &subtree)?)?;
    }
    if active {
        message(e, vm, go, "OnTransformParentChanged")?;
        if canvas_changed {
            // Every Graphic in the cloned subtree caches its nearest Canvas.
            // Only the root receives the transform parent notification.
            for child in subtree {
                message(e, vm, child, "OnCanvasHierarchyChanged")?;
            }
        }
    }
    for p in [old, parent].into_iter().flatten() {
        children_changed(e, vm, p)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{bind, session};
    use anyhow::{Context, Result};

    #[test]
    #[ignore = "requires installed CoreModule"]
    fn installed_reparent_and_clone_preserve_rotated_world_scale() -> Result<()> {
        use glam::{Quat, Vec3};
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let mut vm = Runtime::with_game_config(Default::default());
        let a = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Assembly", "Assembly.unity", 0);
        e.world()?.active_scene = scene;
        let root = create_game_object(&e, &mut vm, None, "Parent", false)?;
        let source = create_game_object(&e, &mut vm, None, "Child", false)?;
        let set = vm.find_method(a, "UnityEngine.Transform", "SetParent", 2)?;
        let copy = vm.find_method(a, "UnityEngine.Object", "Internal_CloneSingleWithParent", 3)?;
        let (p, t, original, child, parent) = {
            let w = e.world()?;
            let (p, t) = (w.transform_of(root)?, w.transform_of(source)?);
            (p, t, w.wrapper(source)?, w.wrapper(t)?, w.wrapper(p)?)
        };
        let position = Vec3::new(2., 3., 4.);
        let scale = Vec3::new(1., 2., 3.);
        // Measured at the original SetParent restoration call sites on
        // 2020.3 Win64 and 6000.7 Linux. Ratios include the mirrored signs.
        for (x, y, z) in [(2., 3., 4.), (-2., 3., 4.), (2., -3., 4.),
                          (-2., -3., 4.), (0., 3., -4.)] {
            let axes = Vec3::new(x, y, z);
            e.world()?.tr_mut(p)?.scale = axes;
            for (angle, regular, collapsed) in [
                (0f32, [0.5, 2./3.], [0., 2./3.]),
                (30., [4./9., 8./11.], [4./3., 8./9.]),
                (45., [0.4, 0.8], [2./3., 4./3.]),
                (90., [1./3., 1.], [1./3., 0.]),
            ] {
                let rotation = Quat::from_rotation_z(angle.to_radians());
                {
                    let mut w = e.world()?;
                    w.set_local_position(t, position)?;
                    w.set_local_rotation(t, rotation)?;
                    w.tr_mut(t)?.scale = scale;
                }
                let [sx, sy] = if x == 0. { collapsed } else { regular };
                let expected = Vec3::new(sx, sy, 0.75) * axes.signum();
                let cloned = vm.invoke(copy.clone(), &[original.clone(), parent.clone(), Value::I32(1)])?
                    .context("parented clone")?;
                vm.invoke(set.clone(), &[child.clone(), parent.clone(), Value::I32(1)])?;
                {
                    let w = e.world()?;
                    for tr in [t, w.transform_of(w.id(&cloned)?)?] {
                        let actual = w.tr(tr)?.scale;
                        assert!(actual.abs_diff_eq(expected, 5e-6),
                            "{axes:?} at {angle}: {actual:?} expected {expected:?}");
                        assert!(w.world_rotation(tr)?.abs_diff_eq(rotation, 2e-6));
                        assert!(w.world_matrix(tr)?.is_finite());
                        if x != 0. {
                            assert!(w.world_position(tr)?.abs_diff_eq(position, 4e-6));
                            assert!(w.lossy_scale(tr)?.abs_diff_eq(scale, 6e-6));
                        }
                    }
                }
                vm.invoke(set.clone(), &[child.clone(), Value::Null, Value::I32(1)])?;
                if x != 0. {
                    assert!(e.world()?.tr(t)?.scale.abs_diff_eq(scale, 6e-6));
                }
            }
        }
        let before = e.world()?.local_matrix(t)?;
        vm.invoke(set.clone(), &[child.clone(), parent.clone(), Value::I32(0)])?;
        assert_eq!(e.world()?.tr(t)?.parent, Some(p));
        assert_eq!(e.world()?.local_matrix(t)?, before);
        // Tiny axes use the same cutoff as the world-to-local transform.
        vm.invoke(set.clone(), &[child.clone(), Value::Null, Value::I32(0)])?;
        {
            let mut w = e.world()?;
            w.tr_mut(p)?.scale = Vec3::new(5e-10, 1e-8, -4.);
            w.tr_mut(t)?.scale = scale;
            w.set_local_rotation(t, Quat::IDENTITY)?;
        }
        vm.invoke(set, &[child, parent, Value::I32(1)])?;
        assert_eq!(e.world()?.tr(t)?.scale, Vec3::new(0., 2e8, -0.75));
        Ok(())
    }

    #[test]
    #[ignore = "requires Unity 2018.2 modules, built-in resources and UNITY_CANVAS_HARNESS"]
    fn reparented_graphics_join_and_leave_the_managed_raycast_list() -> Result<()> {
        let modules = std::path::PathBuf::from(
            std::env::var_os("UNITY_MODULES_2018").context("UNITY_MODULES_2018")?,
        );
        let mut vm = Runtime::with_game_config(Default::default());
        for name in ["mscorlib", "System", "System.Core", "UnityEngine"] {
            vm.load_assembly(&std::fs::read(modules.join(format!("{name}.dll")))?)?;
        }
        let harness = vm.load_assembly(&std::fs::read(
            std::env::var_os("UNITY_CANVAS_HARNESS").context("UNITY_CANVAS_HARNESS")?,
        )?)?;
        for name in [
            "CoreModule",
            "SharedInternalsModule",
            "UIModule",
            "TextRenderingModule",
            "IMGUIModule",
            "PhysicsModule",
            "Physics2DModule",
            "AnimationModule",
            "AudioModule",
            "InputModule",
            "UI",
        ] {
            vm.load_assembly(&std::fs::read(
                modules.join(format!("UnityEngine.{name}.dll")),
            )?)?;
        }
        let e = session::empty_engine("2018.2.21f1", [640, 480]);
        bind::install(&mut vm, &e);
        session::mount_test_assets(&e, &modules, "canvas-reparent")?;
        let scene = e.world()?.new_scene("UI", "UI.unity", 0);
        e.world()?.active_scene = scene;
        let canvas = e.managed_type(&vm, "UnityEngine.Canvas")?;
        let image = e.managed_type(&vm, "UnityEngine.UI.Image")?;
        let transform = e.managed_type(&vm, "UnityEngine.Transform")?;
        let parent = vm.find_method(transform.assembly, "UnityEngine.Transform", "SetParent", 2)?;
        let graphics = vm.find_method(
            image.assembly,
            "UnityEngine.UI.GraphicRegistry",
            "GetGraphicsForCanvas",
            1,
        )?;
        let make = |vm: &mut Runtime, name: &str| -> Result<(i32, Value)> {
            let go = create_game_object(&e, vm, None, name, true)?;
            let w = e.world()?;
            Ok((go, w.wrapper(w.transform_of(go)?)?))
        };
        let (root, a) = make(&mut vm, "Canvas A")?;
        let (other, b) = make(&mut vm, "Canvas B")?;
        let ca = add_component(&e, &mut vm, root, &canvas)?;
        let cb = add_component(&e, &mut vm, other, &canvas)?;
        let (row, item) = make(&mut vm, "row")?;
        let (button, child) = make(&mut vm, "button")?;
        vm.invoke(parent.clone(), &[child, item.clone(), Value::I32(0)])?;
        let face = add_component(&e, &mut vm, button, &image)?;
        let graphic = e.world()?.wrapper(face)?;
        let members = |vm: &mut Runtime, c: i32| -> Result<Vec<Value>> {
            let canvas = e.world()?.wrapper(c)?;
            let set = vm
                .invoke(graphics.clone(), &[canvas])?
                .context("registry")?
                .as_object()?;
            let list = vm
                .get_field(set, "m_List")
                .ok()
                .and_then(|l| l.as_object().ok())
                .unwrap_or(set);
            Ok(vm.list_values(list)?.to_vec())
        };
        // The previous implementation only linked the native hierarchy.
        // The child exists but the managed raycaster cannot see it.
        {
            let mut w = e.world()?;
            let tr = w.transform_of(row)?;
            let target = w.transform_of(root)?;
            w.set_parent(tr, Some(target), false)?;
        }
        assert!(members(&mut vm, ca)?.is_empty());
        {
            let mut w = e.world()?;
            let tr = w.transform_of(row)?;
            w.set_parent(tr, None, false)?;
        }
        let (dialog, _) = make(&mut vm, "confirm")?;
        let args = {
            let w = e.world()?;
            [w.wrapper(root)?, w.wrapper(button)?, w.wrapper(dialog)?]
        };
        vm.invoke_static(harness, "CanvasReparent", "Setup", &args)?;
        vm.invoke(parent.clone(), &[item.clone(), a.clone(), Value::I32(0)])?;
        assert_eq!(
            members(&mut vm, ca)?,
            [graphic.clone()],
            "{:?}",
            e.log.lock().unwrap()
        );
        vm.invoke(parent.clone(), &[item.clone(), a, Value::I32(0)])?;
        assert_eq!(members(&mut vm, ca)?, [graphic.clone()]);
        lifecycle::will_render_canvases(&e, &mut vm)?;
        let click = |vm: &mut Runtime, x: i32| -> Result<i32> {
            Ok(vm
                .invoke_static(
                    harness,
                    "CanvasReparent",
                    "Click",
                    &[Value::I32(x), Value::I32(240)],
                )?
                .context("click result")?
                .as_i32()?)
        };
        assert_eq!(click(&mut vm, 12)?, 0);
        assert_eq!(click(&mut vm, 320)?, 1, "{:?}", e.log.lock().unwrap());
        assert!(e.world()?.active_in_hierarchy(dialog));
        vm.invoke(parent.clone(), &[item.clone(), b, Value::I32(0)])?;
        assert!(members(&mut vm, ca)?.is_empty());
        assert_eq!(members(&mut vm, cb)?, [graphic]);
        set_active(&e, &mut vm, other, false)?;
        assert!(members(&mut vm, cb)?.is_empty());
        vm.invoke(parent, &[item, Value::Null, Value::I32(0)])?;
        assert!(e.world()?.active_in_hierarchy(row));
        assert!(members(&mut vm, cb)?.is_empty());
        Ok(())
    }
}
