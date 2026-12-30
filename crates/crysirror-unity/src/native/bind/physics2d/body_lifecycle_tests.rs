// SPDX-License-Identifier: MPL-2.0
use super::*;

#[test]
fn locks_project_both_existing_motion_and_queued_writes() -> anyhow::Result<()> {
    let mut world = PhysicsWorld::new(2, WorldConfig::default())?;
    let base = BodyDesc {
        kind: BodyKind::Dynamic,
        mass: Some(3.),
        locked_translation: [false, false, true],
        locked_rotation: [true, true, false],
        ..Default::default()
    };
    let h = world.upsert(key(7), &base, &[])?;
    world.set_velocity(h, Vec3::new(3., -2., 0.), Vec3::Z, true)?;
    let locked = BodyDesc {
        locked_translation: [true, false, true],
        locked_rotation: [true; 3],
        ..base.clone()
    };
    world.upsert(key(7), &locked, &[])?;
    reconcile(&mut world, h, &base, &locked)?;
    let state = world.state(h)?;
    assert_eq!(state.linear_velocity, Vec3::NEG_Y * 2.);
    assert_eq!(state.angular_velocity, Vec3::ZERO);
    let mut p = Pending {
        velocity: Some(Vec2::new(-4., 1.)),
        angular: Some(90.),
        ..Default::default()
    };
    constrain_pending(&mut p, &locked);
    assert_eq!(p.velocity, Some(Vec2::Y));
    assert_eq!(p.angular, Some(0.));
    p.add_force(Vec2::X, Some(Vec2::Y), true);
    p.add_force(Vec2::Y, None, false);
    let kinematic = BodyDesc {
        kind: kind(1, false)?,
        ..base
    };
    constrain_pending(&mut p, &kinematic);
    assert!(p.at.is_empty());
    assert_eq!(p.force, Vec2::ZERO);
    assert_eq!(p.velocity, Some(Vec2::Y));
    Ok(())
}

#[test]
#[ignore = "requires the original Mono Rigidbody2D methods and Vector2 wrappers"]
fn original_sleep_wake_velocity_and_body_type_transitions() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for file in [
        "mscorlib.dll",
        "netstandard.dll",
        "UnityEngine.CoreModule.dll",
    ] {
        if dir.join(file).is_file() {
            vm.load_assembly(&fs::read(dir.join(file))?)?;
        }
    }
    let module = "UnityEngine.Physics2DModule.dll";
    let asm = vm.load_assembly(&fs::read(dir.join(if dir.join(module).is_file() {
        module
    } else {
        "UnityEngine.dll"
    }))?)?;
    let e =
        session::empty_engine_for_target(&env::var("UNITY_FRAMEWORK_VERSION")?, [80, 60], Some(19));
    e.clock
        .lock()
        .map_err(|_| anyhow::anyhow!("fixture clock"))?
        .fixed_delta = 0.02;
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("State", "State.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Body", false)?;
    let ty = vm.find_type(asm, RB)?;
    let body = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let circle = vm.find_type(asm, "UnityEngine.CircleCollider2D")?;
    bind::core::add_component(&e, &mut vm, go, &circle)?;
    let obj = e.world()?.wrapper(body)?;
    bind::props::update_fields(&e, body, |f| {
        bind::props::set_field(f, "m_SleepingMode", managed::Value::Int(2));
        bind::props::set_field(f, "m_GravityScale", managed::Value::Float(0.));
    })?;
    let invoke =
        |vm: &mut Runtime, name: &str, arg: Option<Value>| -> anyhow::Result<Option<Value>> {
            let m = vm.find_method(asm, RB, name, usize::from(arg.is_some()))?;
            let mut a = vec![obj.clone()];
            a.extend(arg);
            Ok(vm.invoke(m, &a)?)
        };
    let awake = |vm: &mut Runtime, want: bool| -> anyhow::Result<()> {
        assert_eq!(
            invoke(vm, "IsSleeping", None)?,
            Some(Value::I32(i32::from(!want)))
        );
        assert_eq!(
            invoke(vm, "IsAwake", None)?,
            Some(Value::I32(i32::from(want)))
        );
        Ok(())
    };
    let put = |vm: &mut Runtime, name: &str, v: Vec2| -> anyhow::Result<()> {
        let val = e.layouts.new_vec2(vm, v)?;
        invoke(vm, name, Some(val))?;
        Ok(())
    };
    let read = |vm: &mut Runtime, name: &str| -> anyhow::Result<Vec2> {
        let v = invoke(vm, name, None)?.unwrap();
        Ok(e.layouts.vec2(vm, &v)?)
    };
    awake(&mut vm, false)?;
    put(&mut vm, "set_velocity", Vec2::ZERO)?;
    awake(&mut vm, false)?;
    put(&mut vm, "set_velocity", Vec2::X)?;
    awake(&mut vm, true)?;
    invoke(&mut vm, "set_angularVelocity", Some(Value::F32(20.)))?;
    invoke(&mut vm, "Sleep", None)?;
    awake(&mut vm, false)?;
    assert_eq!(read(&mut vm, "get_velocity")?, Vec2::ZERO);
    assert_eq!(
        invoke(&mut vm, "get_angularVelocity", None)?,
        Some(Value::F32(0.))
    );
    invoke(&mut vm, "WakeUp", None)?;
    awake(&mut vm, true)?;
    simulate(&e, &mut vm, 0.02)?;
    assert_eq!(read(&mut vm, "get_position")?, Vec2::ZERO);
    invoke(&mut vm, "Sleep", None)?;
    invoke(&mut vm, "set_angularVelocity", Some(Value::F32(0.)))?;
    awake(&mut vm, false)?;
    invoke(&mut vm, "set_angularVelocity", Some(Value::F32(90.)))?;
    awake(&mut vm, true)?;
    invoke(&mut vm, "set_angularVelocity", Some(Value::F32(0.)))?;
    invoke(&mut vm, "set_isKinematic", Some(Value::I32(1)))?;
    put(&mut vm, "set_velocity", Vec2::X * 2.)?;
    for x in [0.04, 0.08] {
        simulate(&e, &mut vm, 0.02)?;
        assert!(read(&mut vm, "get_position")?.distance(Vec2::X * x) < 1e-5);
    }
    put(&mut vm, "MovePosition", Vec2::Y)?;
    simulate(&e, &mut vm, 0.02)?;
    simulate(&e, &mut vm, 0.02)?;
    assert!(read(&mut vm, "get_position")?.distance(Vec2::Y) < 1e-5);
    if vm.find_method(asm, RB, "set_simulated", 1).is_ok() {
        put(&mut vm, "MovePosition", Vec2::X)?;
        invoke(&mut vm, "set_simulated", Some(Value::I32(0)))?;
        invoke(&mut vm, "set_simulated", Some(Value::I32(1)))?;
        simulate(&e, &mut vm, 0.02)?;
        assert!(read(&mut vm, "get_position")?.distance(Vec2::Y) < 1e-5);
    }
    invoke(&mut vm, "set_isKinematic", Some(Value::I32(0)))?;
    if vm.find_method(asm, RB, "set_bodyType", 1).is_ok() {
        put(&mut vm, "set_velocity", Vec2::ONE)?;
        invoke(&mut vm, "set_bodyType", Some(Value::I32(2)))?;
        invoke(&mut vm, "set_bodyType", Some(Value::I32(0)))?;
        assert_eq!(read(&mut vm, "get_velocity")?, Vec2::ZERO);
    }
    if vm.find_method(asm, RB, "set_constraints", 1).is_ok() {
        put(&mut vm, "set_velocity", Vec2::ONE)?;
        invoke(&mut vm, "set_angularVelocity", Some(Value::F32(90.)))?;
        invoke(&mut vm, "set_constraints", Some(Value::I32(5)))?;
        invoke(&mut vm, "set_constraints", Some(Value::I32(0)))?;
        assert_eq!(read(&mut vm, "get_velocity")?, Vec2::Y);
        assert_eq!(
            invoke(&mut vm, "get_angularVelocity", None)?,
            Some(Value::F32(0.))
        );
    }
    invoke(&mut vm, "set_sleepMode", Some(Value::I32(0)))?;
    with_body(&e, body, |s, _| {
        assert_eq!(s.bodies[&body].desc.kind, BodyKind::Dynamic);
        assert!(!s.bodies[&body].desc.can_sleep);
        Ok(())
    })?;
    Ok(())
}
