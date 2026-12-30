// SPDX-License-Identifier: MPL-2.0
use super::{Binding, Runtime, apply};
use crate::native::{bind, session};
use anyhow::Context;
use glam::{Quat, Vec3};

#[test]
#[ignore = "UNITY_MODULES_2019 with original 2019.4.9f1 CoreModule"]
fn installed_pose_rotation_complete_lanes_preserve_transform_and_inverse() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_MODULES_2019")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("mscorlib.dll"))?)?;
    let core = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine("2019.4.9f1", [320, 180]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Pose", "Pose.unity", 0);
    e.world()?.active_scene = scene;
    let root = bind::core::create_game_object(&e, &mut vm, None, "pivot", false)?;
    let child = bind::core::create_game_object(&e, &mut vm, None, "tip", false)?;
    let pivot = e.world()?.transform_of(root)?;
    let tip = e.world()?.transform_of(child)?;
    let origin = Vec3::new(3., 4., -2.);
    let receiver = {
        let mut w = e.world()?;
        w.set_parent(tip, Some(pivot), false)?;
        w.set_local_position(tip, Vec3::X)?;
        w.set_local_position(pivot, origin)?;
        w.wrapper(pivot)?
    };
    let point = |vm: &mut Runtime, method, input| -> anyhow::Result<Vec3> {
        let handle = vm.find_method(core, "UnityEngine.Transform", method, 1)?;
        let arg = e.layouts.new_vec3(vm, input)?;
        let output = vm.invoke(handle, &[receiver.clone(), arg])?.context("Transform point")?;
        Ok(e.layouts.vec3(vm, &output)?)
    };
    let lane = |k, v| (Binding {
        path: 0, attribute: 2, class_id: 4, script: Default::default(),
        pptr: false, custom: 0, curves: 4,
    }, k, v);

    // Scalar midpoint of identity and a half turn about Z. Both lane
    // orders must produce the same unit quarter turn, even on a warm cache.
    let expected = origin + Vec3::Y;
    for order in [[0, 1, 2, 3], [3, 0, 2, 1]] {
        let lanes = order.map(|k| lane(k, [0., 0., 0.5, 0.5][k]));
        apply(&e, &mut vm, root, &[], &lanes)?;
        let tip_world = e.world()?.world_position(tip)?;
        assert!(tip_world.abs_diff_eq(expected, 1e-5), "{order:?} {tip_world:?}");
        assert!((tip_world.distance(origin) - 1.).abs() < 1e-5);
        assert!(point(&mut vm, "TransformPoint", Vec3::X)?.abs_diff_eq(expected, 1e-5));
        assert!(point(&mut vm, "InverseTransformPoint", expected)?.abs_diff_eq(Vec3::X, 1e-5));
    }

    // A complete zero sample follows the Transform setter's identity rule.
    let zero = [0, 1, 2, 3].map(|k| lane(k, 0.));
    apply(&e, &mut vm, root, &[], &zero)?;
    assert_eq!(point(&mut vm, "TransformPoint", Vec3::X)?, origin + Vec3::X);

    // Four writes, but only two distinct lanes. Do not normalize the result,
    // fill missing lanes from another group, or discard the last writer.
    apply(&e, &mut vm, root, &[], &[
        lane(2, 0.125), lane(3, 0.75), lane(2, 0.25), lane(3, 0.5),
    ])?;
    assert_eq!(e.world()?.tr(pivot)?.rotation, Quat::from_xyzw(0., 0., 0.25, 0.5));
    apply(&e, &mut vm, root, &[], &[lane(0, 0.125), lane(1, -0.25)])?;
    assert_eq!(e.world()?.tr(pivot)?.rotation, Quat::from_xyzw(0.125, -0.25, 0.25, 0.5));
    Ok(())
}
