// SPDX-License-Identifier: MPL-2.0
use super::*;

pub(super) fn scene() -> anyhow::Result<(Shared, Runtime, usize)> {
    use crate::native::{bind, session};
    use std::{env, fs, path::PathBuf};

    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for module in [
        "Unity.Scripting",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.ManagedKernelModule",
        "UnityEngine.ScriptingModule",
        "UnityEngine.CoreModule",
    ] {
        let path = dir.join(format!("{module}.dll"));
        if path.is_file() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let ph = vm.load_assembly(&fs::read(dir.join("UnityEngine.PhysicsModule.dll"))?)?;
    let e = session::empty_engine(&version, [64, 64]);
    e.clock.lock().unwrap().fixed_delta = 0.02;
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Queries", "Queries.unity", 0);
    e.world()?.active_scene = scene;
    Ok((e, vm, ph))
}

fn byref(vm: &mut Runtime, value: Value) -> anyhow::Result<Value> {
    let ty = match &value {
        Value::Struct(v) => v.ty.clone(),
        Value::F32(_) => vm.builtin("System.Single"),
        _ => anyhow::bail!("expected a struct or float"),
    };
    let boxed = vm.box_value(value, &ty)?.as_object()?;
    Ok(Value::ByRef(ManagedByRef::Boxed(boxed)))
}

#[test]
#[ignore = "original Mono PhysicsModule with ComputePenetration"]
fn collider_queries_apply_explicit_world_pose_without_moving_the_shape() -> anyhow::Result<()> {
    use crate::managed::Value as Field;
    use crate::native::bind::{
        core::{add_component, create_game_object},
        props,
    };
    use crysirror_dotnet::clr::MethodHandle;
    use glam::Quat;

    let (e, mut vm, ph) = scene()?;
    let cube = vm.find_type(ph, "UnityEngine.BoxCollider")?;
    let sphere = vm.find_type(ph, "UnityEngine.SphereCollider")?;
    let go = create_game_object(&e, &mut vm, None, "scaled box", false)?;
    let tr = e.world()?.transform_of(go)?;
    let box_id = add_component(&e, &mut vm, go, &cube)?;
    let instance = e.world()?.wrapper(box_id)?;
    props::update_fields(&e, box_id, |f| {
        props::set_field(f, "m_Center", Field::Floats(vec![1., 0., 0.]));
        props::set_field(f, "m_Size", Field::Floats(vec![2., 2., 2.]));
    })?;
    {
        let mut w = e.world()?;
        w.tr_mut(tr)?.scale = Vec3::new(-2., 1., 1.);
        w.set_local_position(tr, Vec3::X * 10.)?;
    }
    let other = create_game_object(&e, &mut vm, None, "sphere", false)?;
    let ball = add_component(&e, &mut vm, other, &sphere)?;
    props::update_fields(&e, ball, |f| {
        props::set_field(f, "m_Radius", Field::Float(0.5))
    })?;
    let other = e.world()?.wrapper(ball)?;

    // Override pose leaves scale and the local center intact. The live
    // center is at (8,0,0), the projected one at (5,2,0).
    let position = e.layouts.new_vec3(&mut vm, Vec3::new(5., 4., 0.))?;
    let rotation = e
        .layouts
        .new_quat(&mut vm, Quat::from_rotation_z(std::f32::consts::FRAC_PI_2))?;
    let sample = e.layouts.new_vec3(&mut vm, Vec3::new(9., 8., 0.))?;
    let nearest = vm
        .invoke_static(
            ph,
            PHYS,
            "ClosestPoint",
            &[
                sample.clone(),
                instance.clone(),
                position.clone(),
                rotation.clone(),
            ],
        )?
        .unwrap();
    assert!(
        e.layouts
            .vec3(&mut vm, &nearest)?
            .abs_diff_eq(Vec3::new(6., 4., 0.), 1e-4)
    );

    let identity = e.layouts.new_quat(&mut vm, Quat::IDENTITY)?;
    let seed = e.layouts.new_vec3(&mut vm, Vec3::Y)?;
    let normal = byref(&mut vm, seed)?;
    let depth = byref(&mut vm, Value::F32(-1.))?;
    for (x, swapped, overlap) in [(6.25, false, true), (6.25, true, true), (7., true, false)] {
        let center = e.layouts.new_vec3(&mut vm, Vec3::new(x, 2., 0.))?;
        let mut args = [
            instance.clone(),
            position.clone(),
            rotation.clone(),
            other.clone(),
            center,
            identity.clone(),
            normal.clone(),
            depth.clone(),
        ];
        if swapped {
            args[..6].rotate_left(3);
        }
        let result = vm
            .invoke_static(ph, PHYS, "ComputePenetration", &args)?
            .unwrap();
        assert_eq!(result.as_i32()? != 0, overlap);
        if overlap {
            let expected = if swapped { Vec3::X } else { Vec3::NEG_X };
            assert!(
                e.layouts
                    .vec3(&mut vm, &normal)?
                    .abs_diff_eq(expected, 1e-4)
            );
            assert!((deref(&vm, &depth)?.as_f32()? - 0.25).abs() < 1e-4);
        }
    }
    assert_eq!(e.world()?.world_position(tr)?, Vec3::X * 10.);
    let closest = vm.find_method(ph, COL, "ClosestPoint", 1)?;
    let nearest = vm
        .invoke(closest.clone(), &[instance.clone(), sample.clone()])?
        .unwrap();
    assert!(
        e.layouts
            .vec3(&mut vm, &nearest)?
            .abs_diff_eq(Vec3::new(9., 1., 0.), 1e-4)
    );

    // Both the public and private Raycast methods can have arity three.
    let collider = vm.find_type(ph, COL)?;
    let assembly = vm.assembly(ph)?;
    let public = assembly
        .type_def(collider.token)?
        .methods
        .iter()
        .copied()
        .find(|&t| {
            assembly.method(t).is_ok_and(|m| {
                m.name == "Raycast"
                    && m.signature.params.len() == 3
                    && m.signature.return_type == TypeSig::Bool
            })
        })
        .ok_or_else(|| host("missing Collider.Raycast"))?;
    let raycast = MethodHandle::new(ph, public);
    let hit_ty = vm.find_type(ph, HIT)?;
    let blank = vm.default_value(&hit_ty)?;
    let hit = byref(&mut vm, blank.clone())?;
    let cast = |vm: &mut Runtime, origin, limit| -> anyhow::Result<bool> {
        let from = e.layouts.new_vec3(vm, origin)?;
        let dir = e.layouts.new_vec3(vm, Vec3::X)?;
        let ray = named(
            &e,
            vm,
            "UnityEngine.Ray",
            &[("m_Origin", from), ("m_Direction", dir)],
        )?;
        let result = vm
            .invoke(
                raycast.clone(),
                &[instance.clone(), ray, hit.clone(), Value::F32(limit)],
            )?
            .unwrap();
        Ok(result.as_i32()? != 0)
    };
    assert!(cast(&mut vm, Vec3::ZERO, 8.)?);
    assert!((member(&vm, &hit, "m_Distance")?.as_f32()? - 6.).abs() < 1e-4);
    assert!(!cast(&mut vm, Vec3::ZERO, 5.)?);
    assert_eq!(deref(&vm, &hit)?, blank);
    assert!(!cast(&mut vm, Vec3::X * 8., 10.)?);
    props::update_fields(&e, box_id, |f| {
        props::set_field(f, "m_Enabled", Field::Bool(false))
    })?;
    assert!(!cast(&mut vm, Vec3::ZERO, 10.)?);
    assert_eq!(
        vm.invoke(closest, &[instance, sample.clone()])?,
        Some(sample)
    );
    Ok(())
}
