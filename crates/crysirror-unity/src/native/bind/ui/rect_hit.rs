// SPDX-License-Identifier: MPL-2.0
//! RectTransformUtility has two PointInRectangle ABIs even within one
//! release line. The fourth argument is local padding, not screen pixels.
use super::{Engine, R, Runtime, Shared, Value, boolean, on};
use crate::native::bind::{camera, native_entry};
use crysirror_dotnet::clr::metadata::TypeSig;
use glam::{Mat4, Vec3};

const OWNER: &str = "UnityEngine.RectTransformUtility";
const POINT: &str = "PointInRectangle_Injected";

fn padded_call(vm: &Runtime) -> bool {
    vm.assemblies().any(|(index, asm)| {
        if !matches!(asm.name.as_str(), "UnityEngine.UIModule" | "UnityEngine") {
            return false;
        }
        let Some(sig) = native_entry(vm, index, OWNER, POINT, 4) else {
            return false;
        };
        let vector = |ty: &TypeSig, name: &str| {
            matches!(ty, TypeSig::ByRef(t) if matches!(t.as_ref(), TypeSig::ValueType(token)
                if asm.type_name(*token).ok().as_deref() == Some(name)))
        };
        let [point, rect, cam, offset] = sig.params.as_slice() else {
            return false;
        };
        !sig.has_this
            && sig.return_type == TypeSig::Bool
            && vector(point, "UnityEngine.Vector2")
            && vector(offset, "UnityEngine.Vector4")
            && match (rect, cam) {
                (TypeSig::Class(r), TypeSig::Class(c)) => {
                    asm.type_name(*r).ok().as_deref() == Some("UnityEngine.RectTransform")
                        && asm.type_name(*c).ok().as_deref() == Some("UnityEngine.Camera")
                }
                // The generated wrapper presents managed objects to the handler.
                (TypeSig::I, TypeSig::I) => true,
                _ => false,
            }
    })
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        OWNER,
        &["INTERNAL_CALL_RectangleContainsScreenPoint"],
        3,
        true,
        |e, vm, a| Ok(boolean(contains(e, vm, &a[0], &a[1], &a[2], [0.0; 4])?)),
    );
    on(vm, e, OWNER, &[POINT], 3, true, |e, vm, a| {
        Ok(boolean(contains(e, vm, &a[1], &a[0], &a[2], [0.0; 4])?))
    });
    if padded_call(vm) {
        on(vm, e, OWNER, &[POINT], 4, true, |e, vm, a| {
            let pad = e.layouts.vec4(vm, &a[3])?;
            Ok(boolean(contains(
                e,
                vm,
                &a[1],
                &a[0],
                &a[2],
                pad.to_array(),
            )?))
        });
    }
}

fn contains(
    e: &Engine,
    vm: &mut Runtime,
    rect: &Value,
    point: &Value,
    cam: &Value,
    pad: [f32; 4],
) -> R<bool> {
    let p = e.layouts.vec2(vm, point)?;
    let (world, bounds, camera_id) = {
        let w = e.world()?;
        let tr = w.id(rect)?;
        if w.tr(tr)?.rect.is_none() {
            return Err(super::host("PointInRectangle requires a RectTransform"));
        }
        let camera = if cam.is_null() {
            None
        } else {
            Some(w.id(cam)?)
        };
        (w.world_matrix(tr)?, w.rect(tr), camera)
    };
    let (origin, direction) = if let Some(c) = camera_id {
        camera::screen_ray(e, c, &camera::view(e, c)?, p)?
    } else {
        // The managed ScreenPointToRay overlay branch starts 100 units
        // behind the screen, looking along world +Z.
        (p.extend(-100.), Vec3::Z)
    };
    Ok(ray_hits(world, bounds, origin, direction, pad))
}

fn ray_hits(world: Mat4, rect: [f32; 4], origin: Vec3, direction: Vec3, pad: [f32; 4]) -> bool {
    // Solve world.x * u + world.y * v - direction * t = origin - pivot.
    // A collapsed Z axis need not collapse the two-dimensional rectangle.
    let axes = glam::Mat3::from_cols(world.x_axis.truncate(), world.y_axis.truncate(), -direction);
    if axes.determinant() == 0. {
        return false;
    }
    let p = axes.inverse() * (origin - world.w_axis.truncate());
    if !p.is_finite() || p.z < 0. {
        return false;
    }
    let [x, y, width, height] = rect;
    let [left, bottom, right, top] = pad;
    p.x >= x + left && p.y >= y + bottom && p.x <= x + width - right && p.y <= y + height - top
}

#[cfg(test)]
mod tests;
