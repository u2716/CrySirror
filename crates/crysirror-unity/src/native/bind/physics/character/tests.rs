// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::managed::Value as Field;
use crate::native::{
    bind::{
        core::{add_component, create_game_object},
        props,
    },
    lifecycle,
};
use anyhow::Result;

fn setup() -> Result<(Shared, Runtime, usize, i32, i32)> {
    let (e, mut vm, ph) = fixtures::scene()?;
    let cc = vm.find_type(ph, CC)?;
    let go = create_game_object(&e, &mut vm, None, "controller", false)?;
    let controller = add_component(&e, &mut vm, go, &cc)?;
    let tr = e.world()?.transform_of(go)?;
    e.world()?.go_mut(go)?.layer = 3;
    props::update_fields(&e, controller, |f| {
        props::set_field(f, "m_Height", Field::Float(2.));
        props::set_field(f, "m_Radius", Field::Float(0.5));
        props::set_field(f, "m_SkinWidth", Field::Float(0.05));
        props::set_field(f, "m_MinMoveDistance", Field::Float(0.01));
    })?;
    {
        let mut clock = e.clock.lock().unwrap();
        clock.delta = 0.1;
        clock.fixed_delta = 0.02;
    }
    Ok((e, vm, ph, controller, tr))
}

fn obstacle(e: &Engine, vm: &mut Runtime, ph: usize, position: Vec3, size: Vec3) -> Result<i32> {
    let ty = vm.find_type(ph, "UnityEngine.BoxCollider")?;
    let go = create_game_object(e, vm, None, "obstacle", false)?;
    {
        let mut w = e.world()?;
        let tr = w.transform_of(go)?;
        w.set_local_position(tr, position)?;
        w.go_mut(go)?.layer = 31;
    }
    let id = add_component(e, vm, go, &ty)?;
    props::update_fields(e, id, |f| {
        props::set_field(f, "m_Size", Field::Floats(size.to_array().to_vec()))
    })?;
    Ok(id)
}

#[test]
#[ignore = "original Mono PhysicsModule with CharacterController"]
fn move_obeys_component_state_layer_pairs_and_callback_identity() -> Result<()> {
    let (e, mut vm, ph, id, tr) = setup()?;
    let wall = obstacle(&e, &mut vm, ph, Vec3::X * 2., Vec3::new(1., 8., 8.))?;
    let receiver = e.world()?.wrapper(id)?;
    let method = vm.find_method(ph, CC, "Move", 1)?;
    let issue = |vm: &mut Runtime, x| -> Result<i32> {
        e.world()?.set_world_position(tr, Vec3::ZERO)?;
        let v = e.layouts.new_vec3(vm, Vec3::X * x)?;
        Ok(vm
            .invoke(method.clone(), &[receiver.clone(), v])?
            .unwrap()
            .as_i32()?)
    };
    assert_eq!(issue(&mut vm, 0.005)?, 0);
    assert_eq!(e.world()?.world_position(tr)?, Vec3::ZERO);
    props::update_fields(&e, id, |f| {
        props::set_field(f, "m_Enabled", Field::Bool(false))
    })?;
    assert_eq!(issue(&mut vm, 4.)?, 0);
    assert_eq!(e.world()?.world_position(tr)?, Vec3::ZERO);
    props::update_fields(&e, id, |f| {
        props::set_field(f, "m_Enabled", Field::Bool(true))
    })?;
    for (ignore, expected) in [(1, 0), (0, SIDES)] {
        vm.invoke_static(
            ph,
            PHYS,
            "IgnoreLayerCollision",
            &[Value::I32(31), Value::I32(3), Value::I32(ignore)],
        )?;
        assert_eq!(issue(&mut vm, 4.)?, expected);
    }
    assert!((e.world()?.world_position(tr)?.x - 0.95).abs() < 1e-4);
    let wall_wrapper = e.world()?.wrapper(wall)?;
    for ignore in [1, 0] {
        vm.invoke_static(
            ph,
            PHYS,
            "IgnoreCollision",
            &[wall_wrapper.clone(), receiver.clone(), Value::I32(ignore)],
        )?;
        if let Ok(get) = vm.find_method(ph, PHYS, "GetIgnoreCollision", 2) {
            assert_eq!(
                vm.invoke(get, &[receiver.clone(), wall_wrapper.clone()])?,
                Some(Value::I32(ignore))
            );
        }
        if ignore != 0 {
            assert_eq!(issue(&mut vm, 4.)?, 0);
            assert_eq!(e.world()?.world_position(tr)?, Vec3::X * 4.);
        }
    }

    e.world()?.set_world_position(tr, Vec3::ZERO)?;
    let own = e.world()?.owner(id)?;
    let (_, flags, hits) =
        movement::traverse(&e, &mut vm, id, own, tr, Vec3::ZERO, Vec3::X * 4., 0.)?;
    assert_eq!(flags, SIDES);
    assert_eq!(hits.len(), 1);
    let object = hit_object(&e, &mut vm, id, &hits[0])?.unwrap();
    let read = |vm: &mut Runtime, name| -> Result<Value> {
        let method = vm.find_method(ph, "UnityEngine.ControllerColliderHit", name, 0)?;
        Ok(vm
            .invoke(method, &[Value::Object(object.object())])?
            .unwrap())
    };
    let value = read(&mut vm, "get_controller")?;
    assert_eq!(e.world()?.id(&value)?, id);
    let value = read(&mut vm, "get_collider")?;
    assert_eq!(e.world()?.id(&value)?, wall);
    for (name, expected) in [("get_moveDirection", Vec3::X), ("get_normal", Vec3::NEG_X)] {
        let v = read(&mut vm, name)?;
        assert!(e.layouts.vec3(&mut vm, &v)?.abs_diff_eq(expected, 1e-4));
    }
    let point = read(&mut vm, "get_point")?;
    assert!((e.layouts.vec3(&mut vm, &point)?.x - 1.5).abs() < 1e-4);
    lifecycle::destroy_now(&e, &mut vm, wall)?;
    assert!(hit_object(&e, &mut vm, id, &hits[0])?.is_none());
    Ok(())
}

#[test]
#[ignore = "original Mono PhysicsModule with CharacterController"]
fn simple_move_uses_fixed_time_and_stays_on_a_touching_floor() -> Result<()> {
    let (e, mut vm, ph, id, tr) = setup()?;
    props::update_fields(&e, id, |f| {
        props::set_field(f, "m_MinMoveDistance", Field::Float(0.))
    })?;
    e.clock.lock().unwrap().in_fixed = true;
    auto::store(
        &e,
        PHYS,
        None,
        "m_Gravity",
        Field::Floats(vec![0., -10., 0.]),
    )?;
    let receiver = e.world()?.wrapper(id)?;
    let move_method = vm.find_method(ph, CC, "SimpleMove", 1)?;
    let speed = e.layouts.new_vec3(&mut vm, Vec3::new(3., 100., 0.))?;
    let issue = |vm: &mut Runtime| -> Result<bool> {
        Ok(vm
            .invoke(move_method.clone(), &[receiver.clone(), speed.clone()])?
            .unwrap()
            .as_i32()?
            != 0)
    };
    assert!(!issue(&mut vm)?);
    assert!(
        e.world()?
            .world_position(tr)?
            .abs_diff_eq(Vec3::new(0.06, -0.004, 0.), 1e-5)
    );
    assert!(
        motion(&e, id)?
            .velocity
            .abs_diff_eq(Vec3::new(3., -0.2, 0.), 1e-4)
    );
    assert!(!issue(&mut vm)?);
    assert!((motion(&e, id)?.velocity.y + 0.4).abs() < 1e-4);
    obstacle(&e, &mut vm, ph, Vec3::NEG_Y * 0.5, Vec3::new(20., 1., 20.))?;
    e.world()?.set_world_position(tr, Vec3::Y)?;
    assert!(issue(&mut vm)?);
    assert!(
        e.world()?
            .world_position(tr)?
            .abs_diff_eq(Vec3::new(0.06, 1., 0.), 1e-4)
    );
    let grounded = vm.find_method(ph, CC, "get_isGrounded", 0)?;
    assert_eq!(vm.invoke(grounded, &[receiver])?, Some(Value::I32(1)));
    Ok(())
}
