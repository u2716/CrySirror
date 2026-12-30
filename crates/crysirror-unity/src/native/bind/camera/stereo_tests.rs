// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use anyhow::Context;
use glam::Vec3;
use std::{env, fs, path::PathBuf};

#[test]
fn stereo_fields_keep_the_other_eye_live_and_reject_incomplete_matrices() -> anyhow::Result<()> {
    let mut f = Fields::default();
    let [left, right] = keys(true);
    let matrix = Mat4::perspective_rh_gl(0.8, 1.3, 0.2, 70.);
    store(&mut f, left, matrix);
    assert_eq!(read(&f, left)?, Some(matrix));
    assert_eq!(read(&f, right)?, None);
    assert_eq!(read(&f, keys(false)[0])?, None);
    props::set_field(&mut f, right, Field::Floats(vec![1.; 15]));
    assert!(read(&f, right).is_err());
    reset_override(&mut f, left);
    assert_eq!(read(&f, left)?, None);
    assert!(eye_index(&Value::I32(2)).is_err());
    Ok(())
}

#[test]
#[ignore = "requires original desktop Camera stereo wrappers in UnityEngine or CoreModule"]
fn original_stereo_matrix_calls_keep_eye_camera_and_reset_independent() -> anyhow::Result<()> {
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["mscorlib.dll", "netstandard.dll"] {
        if dir.join(name).is_file() {
            vm.load_assembly(&fs::read(dir.join(name))?)?;
        }
    }
    let core = ["UnityEngine.CoreModule.dll", "UnityEngine.dll"]
        .into_iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())
        .context("original Camera assembly")?;
    let core = vm.load_assembly(&fs::read(core)?)?;
    let e =
        session::empty_engine_for_target(&version, [640, 480], Some(bind::x64_framework_target()?));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Stereo", "Stereo.unity", 0);
    e.world()?.active_scene = scene;
    let camera = vm.find_type(core, C)?;
    let add = |vm: &mut Runtime| -> anyhow::Result<_> {
        let go = bind::core::create_game_object(&e, vm, None, "Camera", false)?;
        let id = bind::core::add_component(&e, vm, go, &camera)?;
        Ok((id, e.world()?.wrapper(id)?))
    };
    let (id, cam) = add(&mut vm)?;
    let (other, _) = add(&mut vm)?;
    let call = |vm: &mut Runtime, method: &str, args: &[Value]| -> anyhow::Result<Option<Value>> {
        let m = vm.find_method(core, C, method, args.len())?;
        let a = std::iter::once(cam.clone())
            .chain(args.iter().cloned())
            .collect::<Vec<_>>();
        Ok(vm.invoke(m, &a)?)
    };
    let get = |vm: &mut Runtime, kind: &str, eye: i32| -> anyhow::Result<Mat4> {
        let v = call(vm, &format!("GetStereo{kind}Matrix"), &[Value::I32(eye)])?
            .context("eye matrix")?;
        Ok(e.layouts.mat4(vm, &v)?)
    };
    let initial = stereo_get(&e, &mut vm, id, true)?;
    let views = [
        Mat4::from_translation(Vec3::X),
        Mat4::from_translation(-Vec3::X),
    ];
    let projections = [
        Mat4::perspective_rh_gl(0.7, 1.2, 0.3, 70.),
        Mat4::orthographic_rh_gl(-1., 2., -2., 3., 0.25, 40.),
    ];
    for (kind, projection, pair) in [("View", false, views), ("Projection", true, projections)] {
        let set_pair = format!("SetStereo{kind}Matrices");
        let get_pair = format!("GetStereo{kind}Matrices");
        let has_eye = vm
            .find_method(core, C, &format!("GetStereo{kind}Matrix"), 1)
            .is_ok();
        let left = e.layouts.new_mat4(&mut vm, pair[0])?;
        let right = e.layouts.new_mat4(&mut vm, pair[1])?;
        if vm.find_method(core, C, &set_pair, 2).is_ok() {
            call(&mut vm, &set_pair, &[left, right])?;
        } else {
            for (eye, m) in [left, right].into_iter().enumerate() {
                call(
                    &mut vm,
                    &format!("SetStereo{kind}Matrix"),
                    &[Value::I32(eye as i32), m],
                )?;
            }
        }
        assert_eq!(stereo_get(&e, &mut vm, id, projection)?, pair);
        if has_eye {
            assert_eq!(get(&mut vm, kind, 0)?, pair[0]);
            assert_eq!(get(&mut vm, kind, 1)?, pair[1]);
        }
        if vm.find_method(core, C, &get_pair, 0).is_ok() {
            let result = call(&mut vm, &get_pair, &[])?.context("matrix array")?;
            let values = vm.array_values(&result)?;
            assert_eq!(values.len(), 2);
            assert_eq!(e.layouts.mat4(&mut vm, &values[0])?, pair[0]);
            assert_eq!(e.layouts.mat4(&mut vm, &values[1])?, pair[1]);
        }
    }
    if vm
        .find_method(core, C, "CalculateFrustumCorners", 4)
        .is_ok()
    {
        let viewport = e.layouts.new_rect(&mut vm, [0.25, 0.25, 0.5, 0.5])?;
        let ty = vm.find_type(core, "UnityEngine.Vector3")?;
        let sentinel = e.layouts.new_vec3(&mut vm, Vec3::splat(99.))?;
        let output = Value::Object(vm.new_array(ty, vec![sentinel.clone(); 5])?);
        for (eye, projection) in [projections[0], projections[1], initial[0]]
            .into_iter()
            .enumerate()
        {
            call(
                &mut vm,
                "CalculateFrustumCorners",
                &[
                    viewport.clone(),
                    Value::F32(3.),
                    Value::I32(eye as i32),
                    output.clone(),
                ],
            )?;
            let values = vm.array_values(&output)?;
            assert_eq!(values[4], sentinel);
            for (i, (x, y)) in [(-0.5, -0.5), (-0.5, 0.5), (0.5, 0.5), (0.5, -0.5)]
                .into_iter()
                .enumerate()
            {
                let p = e.layouts.vec3(&mut vm, &values[i])?;
                assert_eq!(p.z, 3.);
                let ndc = projection.project_point3(Vec3::new(p.x, p.y, -p.z));
                assert!((ndc.x - x).abs() < 2e-6 && (ndc.y - y).abs() < 2e-6);
            }
        }
    }
    assert_eq!(stereo_get(&e, &mut vm, other, true)?, initial);
    call(&mut vm, "ResetStereoProjectionMatrices", &[])?;
    assert_eq!(stereo_get(&e, &mut vm, id, true)?, initial);
    assert_eq!(stereo_get(&e, &mut vm, id, false)?, views);
    if vm
        .find_method(core, C, "SetStereoProjectionMatrix", 2)
        .is_ok()
    {
        let left = e.layouts.new_mat4(&mut vm, projections[0])?;
        call(&mut vm, "SetStereoProjectionMatrix", &[Value::I32(0), left])?;
        let mono = e.layouts.new_mat4(&mut vm, projections[1])?;
        call(&mut vm, "set_projectionMatrix", &[mono])?;
        assert_eq!(get(&mut vm, "Projection", 0)?, projections[0]);
        assert_eq!(get(&mut vm, "Projection", 1)?, projections[1]);
        call(&mut vm, "ResetStereoProjectionMatrices", &[])?;
        assert_eq!(get(&mut vm, "Projection", 0)?, projections[1]);
    }
    call(&mut vm, "ResetStereoViewMatrices", &[])?;
    assert_eq!(
        stereo_get(&e, &mut vm, id, false)?,
        stereo_get(&e, &mut vm, other, false)?
    );
    Ok(())
}
