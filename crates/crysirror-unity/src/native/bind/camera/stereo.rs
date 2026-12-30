// SPDX-License-Identifier: MPL-2.0
//! The paired Camera calls take left and right matrix references. The
//! single-eye calls take StereoscopicEye and one matrix reference, also
//! when the managed wrapper supplies the camera as a static first argument.
use super::{
    C, Engine, Mat4, R, Runtime, Shared, Value, host, on, props, remaining::stereo_get,
    reset_override,
};
use crate::managed::{Fields, Value as Field};

fn eye_index(eye: &Value) -> R<usize> {
    match eye.as_i32()? {
        0 => Ok(0),
        1 => Ok(1),
        _ => Err(host("Camera.StereoscopicEye must be Left or Right")),
    }
}

// Per-camera fields also follow CopyFrom, Reset and component destruction.
// A single-eye write must leave the other eye following the live camera.
fn keys(projection: bool) -> [&'static str; 2] {
    if projection {
        [
            "crysirror.stereoProjectionLeft",
            "crysirror.stereoProjectionRight",
        ]
    } else {
        ["crysirror.stereoViewLeft", "crysirror.stereoViewRight"]
    }
}

fn store(fields: &mut Fields, key: &str, m: Mat4) {
    props::set_field(fields, key, Field::Floats(m.to_cols_array().to_vec()));
}

fn read(fields: &Fields, key: &str) -> R<Option<Mat4>> {
    match props::field(fields, key) {
        None => Ok(None),
        Some(Field::Floats(v)) if v.len() == 16 => Ok(Some(Mat4::from_cols_slice(v))),
        _ => Err(host("invalid stored Camera stereo matrix")),
    }
}

pub(super) fn overrides(e: &Engine, id: i32, projection: bool) -> R<[Option<Mat4>; 2]> {
    let [left, right] = keys(projection);
    props::with_fields(e, id, |f, _| Ok([read(f, left)?, read(f, right)?]))?
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (kind, projection) in [("View", false), ("Projection", true)] {
        let get = move |e: &Engine, vm: &mut Runtime, a: &[Value]| {
            let id = e.world()?.id(&a[0])?;
            let eye = eye_index(&a[1])?;
            let m = stereo_get(e, vm, id, projection)?[eye];
            e.layouts.put_mat4(vm, &a[2], m)?;
            Ok(None)
        };
        let set = move |e: &Engine, vm: &mut Runtime, a: &[Value]| {
            let id = e.world()?.id(&a[0])?;
            let key = keys(projection)[eye_index(&a[1])?];
            let m = e.layouts.mat4(vm, &a[2])?;
            props::update_fields(e, id, |f| store(f, key, m))?;
            Ok(None)
        };
        on(
            vm,
            e,
            C,
            &[&format!("GetStereo{kind}Matrix_Injected")],
            2,
            false,
            get,
        );
        on(
            vm,
            e,
            C,
            &[&format!("INTERNAL_CALL_GetStereo{kind}Matrix")],
            3,
            true,
            get,
        );
        if projection {
            on(
                vm,
                e,
                C,
                &["GetStereoNonJitteredProjectionMatrix_Injected"],
                2,
                false,
                get,
            );
        }
        on(
            vm,
            e,
            C,
            &[&format!("SetStereo{kind}Matrix_Injected")],
            2,
            false,
            set,
        );
        on(
            vm,
            e,
            C,
            &[&format!("INTERNAL_CALL_SetStereo{kind}Matrix")],
            3,
            true,
            set,
        );

        on(
            vm,
            e,
            C,
            &[&format!("GetStereo{kind}Matrices")],
            0,
            false,
            move |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                let [left, right] = stereo_get(e, vm, id, projection)?;
                let ty = e.managed_type(vm, "UnityEngine.Matrix4x4")?;
                let pair = vec![
                    e.layouts.new_mat4(vm, left)?,
                    e.layouts.new_mat4(vm, right)?,
                ];
                Ok(Some(Value::Object(vm.new_array(ty, pair)?)))
            },
        );
        on(
            vm,
            e,
            C,
            &[&format!("INTERNAL_CALL_SetStereo{kind}Matrices")],
            3,
            true,
            move |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                let left = e.layouts.mat4(vm, &a[1])?;
                let right = e.layouts.mat4(vm, &a[2])?;
                props::update_fields(e, id, |f| {
                    let [l, r] = keys(projection);
                    store(f, l, left);
                    store(f, r, right);
                })?;
                Ok(None)
            },
        );
        on(
            vm,
            e,
            C,
            &[&format!("ResetStereo{kind}Matrices")],
            0,
            false,
            move |e, _, a| {
                let id = e.world()?.id(&a[0])?;
                props::update_fields(e, id, |f| {
                    for key in keys(projection) {
                        reset_override(f, key);
                    }
                })?;
                Ok(None)
            },
        );
    }
}

#[cfg(test)]
#[path = "stereo_tests.rs"]
mod tests;
