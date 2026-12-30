// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use anyhow::Context;
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "requires exact original Unity Win64 Mono 4.5–5.6 or 2017.4 assemblies"]
fn original_rigidbody2d_point_velocity_uses_live_center_of_mass() -> anyhow::Result<()> {
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let path = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let bcl = path.join("mscorlib.dll");
    if bcl.is_file() {
        vm.load_assembly(&fs::read(bcl)?)?;
    }
    let monolithic = !path.join("UnityEngine.Physics2DModule.dll").is_file();
    if !monolithic {
        vm.load_assembly(&fs::read(path.join("UnityEngine.CoreModule.dll"))?)?;
    }
    let asm = vm.load_assembly(&fs::read(path.join(if monolithic {
        "UnityEngine.dll"
    } else {
        "UnityEngine.Physics2DModule.dll"
    }))?)?;
    let e = session::empty_engine_for_target(&version, [320, 180], Some(19));
    e.clock.lock().map_err(|_| anyhow::anyhow!("fixture clock"))?.fixed_delta = 0.02;
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Point Velocity", "Pose.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Dynamic COM body", false)?;
    let rbt = vm.find_type(asm, RB)?;
    let circt = vm.find_type(asm, "UnityEngine.CircleCollider2D")?;
    let body = bind::core::add_component(&e, &mut vm, go, &rbt)?;
    let collider = bind::core::add_component(&e, &mut vm, go, &circt)?;
    let obj = e.world()?.wrapper(body)?;
    let tr = e.world()?.transform_of(go)?;
    bind::props::update_fields(&e, collider, |f| {
        // Matches the actual 5.6.2 Win64 oracle; automatic mass center is
        // computed from the non-centered CircleCollider2D, not a fake offset
        // supplied directly to the point-velocity routine.
        bind::props::set_field(f, "m_Offset", managed::Value::Floats(vec![0.75, -0.25]));
        bind::props::set_field(f, "m_Radius", managed::Value::Float(0.75));
    })?;
    let velocity = Vec2::new(1.5, -2.25);
    for (o, sign, com_offset, reference_origin, reference_world) in [
        (Vec2::new(12.0, -7.0), 1.0, Vec2::new(0.25, 0.75),
            Vec2::new(2.67810, -2.64270), Vec2::new(-0.46350, -1.07190)),
        (Vec2::new(-8.0, 4.0), -1.0, Vec2::new(-0.25, -0.75),
            Vec2::new(0.32190, -1.85730), Vec2::new(3.46350, -3.42810)),
    ] {
        let mut w = e.world()?;
        w.set_world_position(tr, o.extend(0.0))?;
        let angle = std::f32::consts::FRAC_PI_2;
        w.set_world_rotation(tr, Quat::from_rotation_z(sign * angle))?;
        drop(w);
        let recorded_com = with_body(&e, body, |s, h| {
            let h = h.ok_or_else(|| host("test body was not registered"))?;
            s.world.set_velocity(h, velocity.extend(0.0), Vec3::Z * angle, true).map_err(anyhow_err)?;
            s.world.center_of_mass(h).map(Vec3::truncate).map_err(anyhow_err)
        })?;
        assert!(recorded_com.distance(o + com_offset) < 1e-5, "{version} COM {recorded_com:?}");
        assert!(recorded_com.distance(o) > 0.5);
        let world = o + Vec2::new(sign, sign * 2.0);
        for (what, name, input, reference) in [
            ("mass center", "GetPointVelocity", o + com_offset, velocity),
            ("body origin", "GetPointVelocity", o, reference_origin),
            ("world point", "GetPointVelocity", world, reference_world),
            ("local point", "GetRelativePointVelocity", Vec2::new(2.0, -1.0), reference_world),
        ] {
            let method = vm.find_method(asm, RB, name, 1)?;
            assert!(vm.assembly(asm)?.method(method.token)?.body.is_some(), "original CIL");
            let arg = e.layouts.new_vec2(&mut vm, input)?;
            let ret = vm.invoke(method, &[obj.clone(), arg])?.context("Vector2 result")?;
            let ret = e.layouts.vec2(&mut vm, &ret)?;
            assert!(ret.distance(reference) < 2e-5, "{version} {what} {ret:?} != {reference:?}");
        }
    }
    // Read through the original property and point wrappers before a
    // simulation step. The final fixture rotation is -90 degrees.
    let linear = Vec2::new(-4., 3.);
    let v = e.layouts.new_vec2(&mut vm, linear)?;
    let setter = vm.find_method(asm, RB, "set_velocity", 1)?;
    vm.invoke(setter, &[obj.clone(), v])?;
    let getter = vm.find_method(asm, RB, "get_velocity", 0)?;
    let actual = vm.invoke(getter, &[obj.clone()])?.context("linear velocity")?;
    assert_eq!(e.layouts.vec2(&mut vm, &actual)?, linear);
    let center = with_body(&e, body, |s, h| {
        s.world.center_of_mass(h.ok_or_else(|| host("missing body"))?).map(Vec3::truncate).map_err(anyhow_err)
    })?;
    for (write, degrees) in [(false, 90.0_f32), (true, -180.), (true, 0.)] {
        if write {
            let setter = vm.find_method(asm, RB, "set_angularVelocity", 1)?;
            vm.invoke(setter, &[obj.clone(), Value::F32(degrees)])?;
        }
        let getter = vm.find_method(asm, RB, "get_angularVelocity", 0)?;
        let w = vm.invoke(getter, &[obj.clone()])?.context("angular velocity")?;
        assert!((f32_arg(&w)? - degrees).abs() < 1e-4);
        let sample = center + Vec2::X;
        for (name, point) in [
            ("GetPointVelocity", sample),
            ("GetRelativePointVelocity", Vec2::new(0.75, 0.75)),
        ] {
            let arg = e.layouts.new_vec2(&mut vm, point)?;
            let method = vm.find_method(asm, RB, name, 1)?;
            let result = vm.invoke(method, &[obj.clone(), arg])?.context("point velocity")?;
            let expected = linear + Vec2::Y * degrees.to_radians();
            assert!(e.layouts.vec2(&mut vm, &result)?.distance(expected) < 2e-5);
        }
    }
    // Property assignments change the physics pose immediately. Movement
    // targets stay pending until the fixed step and replace earlier targets.
    let set_vec = |vm: &mut Runtime, name, p| -> anyhow::Result<()> {
        let method = vm.find_method(asm, RB, name, 1)?;
        let arg = e.layouts.new_vec2(vm, p)?;
        vm.invoke(method, &[obj.clone(), arg])?;
        Ok(())
    };
    let read_vec = |vm: &mut Runtime, name, arg: Option<Vec2>| -> anyhow::Result<Vec2> {
        let method = vm.find_method(asm, RB, name, usize::from(arg.is_some()))?;
        let mut args = vec![obj.clone()];
        if let Some(point) = arg { args.push(e.layouts.new_vec2(vm, point)?); }
        let value = vm.invoke(method, &args)?.context("Rigidbody2D Vector2")?;
        Ok(e.layouts.vec2(vm, &value)?)
    };
    let origin = Vec2::new(2., 3.);
    let local_center = Vec2::new(-0.5, 0.25);
    let world_center = origin + Vec2::new(-0.25, -0.5);
    let published = e.world()?.world_position(tr)?;
    set_vec(&mut vm, "set_position", origin)?;
    let set_angle = vm.find_method(asm, RB, "set_rotation", 1)?;
    vm.invoke(set_angle, &[obj.clone(), Value::F32(90.)])?;
    set_vec(&mut vm, "set_centerOfMass", local_center)?;
    assert!(read_vec(&mut vm, "get_centerOfMass", None)?.distance(local_center) < 1e-5);
    assert!(read_vec(&mut vm, "get_worldCenterOfMass", None)?.distance(world_center) < 1e-5);
    assert!(read_vec(&mut vm, "GetRelativePoint", Some(local_center))?.distance(world_center) < 1e-5);
    assert!(read_vec(&mut vm, "GetRelativeVector", Some(Vec2::X))?.distance(Vec2::Y) < 1e-5);
    assert_eq!(e.world()?.world_position(tr)?, published);
    bind::props::update_fields(&e, body, |f| {
        bind::props::set_field(f, "m_BodyType", managed::Value::Int(1));
        bind::props::set_field(f, "m_IsKinematic", managed::Value::Bool(true));
    })?;
    set_vec(&mut vm, "MovePosition", origin + Vec2::Y)?;
    let target = origin + Vec2::X;
    set_vec(&mut vm, "MovePosition", target)?;
    let single = vm.builtin("System.Single");
    let move_angle = vm.find_method_by_signature(&rbt, "MoveRotation", &[single])?;
    vm.invoke(move_angle, &[obj.clone(), Value::F32(0.)])?;
    assert!(read_vec(&mut vm, "get_position", None)?.distance(origin) < 1e-5);
    assert!(read_vec(&mut vm, "get_worldCenterOfMass", None)?.distance(world_center) < 1e-5);
    simulate(&e, &mut vm, 0.02)?;
    assert!(read_vec(&mut vm, "get_position", None)?.distance(target) < 1e-5);
    assert!(read_vec(&mut vm, "get_worldCenterOfMass", None)?.distance(target + local_center) < 1e-5);
    assert!(e.world()?.world_position(tr)?.truncate().distance(target) < 1e-5);
    println!("{version}: eight original managed point-velocity comparisons match the native COM reference");
    Ok(())
}
