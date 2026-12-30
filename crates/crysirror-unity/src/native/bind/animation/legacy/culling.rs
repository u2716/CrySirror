// SPDX-License-Identifier: MPL-2.0
//! Legacy Animation visibility follows the renderers on the owner's hierarchy.
use super::*;
use crate::managed::Fields;
use crate::native::bind::{camera, renderer};
use glam::{Mat4, Vec3};

fn canonical(mode: i32) -> i32 {
    // All three players map the deprecated bounds modes to BasedOnRenderers:
    // EC RVA 0x7a2590, AI 0x7eaaa0, KKS 0x0da8e0.
    match mode {
        2 | 3 => 1,
        value => value,
    }
}
pub(super) fn mode(f: &Fields) -> i32 {
    canonical(f.int("m_CullingType").unwrap_or(0) as i32)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (name, visible_flag) in [("cullingType", false), ("animateOnlyIfVisible", true)] {
        on(
            vm,
            e,
            "UnityEngine.Animation",
            &[&format!("get_{name}")],
            0,
            false,
            move |e, _, args| {
                let id = e.world()?.id(&args[0])?;
                let (fields, _) = props::component_fields(e, id)?;
                let mode = mode(&fields);
                Ok(Some(Value::I32(if visible_flag {
                    i32::from(mode == 1)
                } else {
                    mode
                })))
            },
        );
        on(
            vm,
            e,
            "UnityEngine.Animation",
            &[&format!("set_{name}")],
            1,
            false,
            move |e, _, args| {
                let id = e.world()?.id(&args[0])?;
                let value = args[1].as_i32()?;
                let mode = if visible_flag {
                    i32::from(value != 0)
                } else {
                    canonical(value)
                };
                if !matches!(mode, 0 | 1) {
                    return Err(host(format!("invalid Unity AnimationCullingType {value}")));
                }
                props::update_fields(e, id, |f| {
                    props::set_field(f, "m_CullingType", Field::Int(mode.into()))
                })?;
                Ok(None)
            },
        );
    }
}

pub(super) struct View {
    mask: u32,
    clip_from_world: Mat4,
}
pub(super) fn views(e: &Engine) -> R<Vec<View>> {
    let mut views = Vec::new();
    for id in camera::cameras(e)? {
        let (f, _) = props::component_fields(e, id)?;
        let mask = f
            .fields("m_CullingMask")
            .and_then(|f| f.int("m_Bits"))
            .or_else(|| f.int("m_CullingMask"))
            .unwrap_or(-1) as u32;
        if mask != 0 {
            let camera = camera::view(e, id)?;
            if camera.pixel[2] > 0. && camera.pixel[3] > 0. {
                views.push(View {
                    mask,
                    clip_from_world: camera.projection * camera.world_to_camera,
                });
            }
        }
    }
    Ok(views)
}
fn overlaps(matrix: Mat4, center: Vec3, extents: Vec3) -> bool {
    let rows = matrix.transpose();
    let w = rows.w_axis;
    // The Unity camera adapter publishes an OpenGL-style clip matrix (-w..w).
    [rows.x_axis, rows.y_axis, rows.z_axis]
        .into_iter()
        .all(|axis| {
            [w + axis, w - axis].into_iter().all(|plane| {
                plane.dot(center.extend(1.)) + plane.truncate().abs().dot(extents) >= 0.
            })
        })
}
pub(super) fn visible(e: &Engine, vm: &mut Runtime, go: i32, views: &[View]) -> R<bool> {
    if views.is_empty() {
        return Ok(false);
    }
    let candidates = {
        let w = e.world()?;
        let mut ids = Vec::new();
        for go in w.hierarchy(go) {
            let g = w.go(go)?;
            if !w.active_in_hierarchy(go) || !(0..32).contains(&g.layer) {
                continue;
            }
            let layer = 1u32 << g.layer;
            if !views.iter().any(|v| v.mask & layer != 0) {
                continue;
            }
            for &id in &g.components {
                let o = w.obj(id)?;
                let Kind::Component(comp) = &o.kind else {
                    continue;
                };
                if matches!(o.class, 23 | 26 | 96 | 120 | 137 | 199 | 212 | 227)
                    && comp.enabled
                    && comp.fields.bool("m_Enabled") != Some(false)
                    && comp.fields.bool("m_ForceRenderingOff") != Some(true)
                {
                    ids.push((id, o.class, layer));
                }
            }
        }
        ids
    };
    let mut unknown = None;
    for (id, class, layer) in candidates {
        if !matches!(class, 23 | 137) {
            unknown = Some(class);
            continue;
        }
        if renderer::renderer_mesh(e, vm, id)?.is_none() {
            continue;
        }
        let (center, extent) = renderer::world_bounds(e, vm, id)?;
        if views
            .iter()
            .any(|v| v.mask & layer != 0 && overlaps(v.clip_from_world, center, extent))
        {
            return Ok(true);
        }
    }
    if let Some(class) = unknown {
        return Err(host(format!(
            "legacy Animation needs renderer visibility for class {class}"
        )));
    }
    Ok(false)
}
#[test]
fn frustum_intersects_near_and_side_planes_without_camera_center_shortcut() {
    let m = Mat4::perspective_rh_gl(90f32.to_radians(), 1., 1., 10.);
    assert!(overlaps(m, Vec3::new(0., 0., -1.), Vec3::splat(0.1)));
    assert!(overlaps(m, Vec3::new(4.5, 0., -4.), Vec3::splat(0.4)));
    assert!(!overlaps(m, Vec3::new(-7., 0., -4.), Vec3::splat(0.2)));
    assert!(!overlaps(m, Vec3::new(0., 0., 1.), Vec3::splat(0.1)));
    assert!(!overlaps(m, Vec3::new(0., 0., -12.), Vec3::splat(0.1)));
}
