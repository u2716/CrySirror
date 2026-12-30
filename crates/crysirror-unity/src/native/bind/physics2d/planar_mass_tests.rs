// SPDX-License-Identifier: MPL-2.0
use super::*;
use std::f32::consts::PI;

#[test]
fn old_fixed_angle_and_compound_constraints_keep_translation_bits() {
    let mut old = managed::Fields(vec![("m_FixedAngle".into(), managed::Value::Bool(true))]);
    assert_eq!(constraints(&old), 4);
    freeze(&mut old, false);
    assert_eq!(old.bool("m_FixedAngle"), Some(false));
    assert_eq!(old.int("m_Constraints"), None);
    let mut modern = managed::Fields(vec![("m_Constraints".into(), managed::Value::Int(3))]);
    freeze(&mut modern, true);
    assert_eq!(constraints(&modern), 7);
    freeze(&mut modern, false);
    assert_eq!(constraints(&modern), 3);
}

#[test]
fn two_disks_feed_planar_area_and_moment_to_the_solver() -> anyhow::Result<()> {
    let mut mass = Distribution::default();
    let mut shapes = vec![];
    for (x, r, density) in [(-3., 1., 4.), (3., 2., 1.)] {
        let center = Vec2::new(x, 0.);
        let (m, c, i) =
            geometry::classic_mass(&Prim::Capsule(center, center, r), density, |p| p).unwrap();
        mass.add(m, c, i)?;
        shapes.push(ColliderDesc {
            shape: Shape::Ball { radius: r },
            local_pose: Pose {
                translation: center.extend(0.),
                ..Default::default()
            },
            ..Default::default()
        });
    }
    let base = BodyDesc {
        kind: BodyKind::Dynamic,
        locked_translation: [false, false, true],
        locked_rotation: [true, true, false],
        ..Default::default()
    };
    let mut world = PhysicsWorld::new(2, WorldConfig::default())?;
    let h = world.upsert(key(7), &mass.effective(&base)?, &shapes)?;
    let actual = world.local_mass(h)?;
    assert!((actual.mass - 8. * PI).abs() < 1e-4);
    assert!(actual.center.length() < 1e-5);
    assert!((actual.inertia.z - 82. * PI).abs() < 1e-3);
    world.torque(h, Vec3::Z * (82. * PI), true)?;
    assert!((world.state(h)?.angular_velocity.z - 1.).abs() < 1e-5);
    let manual = BodyDesc {
        mass: Some(4.),
        ..base
    };
    let desc = mass.effective(&manual)?;
    assert_eq!(desc.mass, Some(4.));
    assert!((desc.mass_override.unwrap().inertia.unwrap().0.z - 41.).abs() < 1e-4);
    Ok(())
}

#[test]
fn triangulating_a_rotated_box_keeps_its_body_frame_moments() -> anyhow::Result<()> {
    let origin = Vec2::new(1024., -2048.);
    let center = Vec2::new(3., -2.);
    let world = |p: Vec2| origin + Vec2::Y.rotate(center + p);
    let local = |p: Vec2| Vec2::NEG_Y.rotate(p - origin);
    let corners = [
        Vec2::new(-2., -1.),
        Vec2::new(2., -1.),
        Vec2::new(2., 1.),
        Vec2::new(-2., 1.),
    ]
    .map(world);
    let mut split = Distribution::default();
    for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
        let face = Prim::Poly(vec![corners[a], corners[b], corners[c]]);
        let (mass, at, polar) = geometry::classic_mass(&face, 3., local).unwrap();
        split.add(mass, at, polar)?;
    }
    let (mass, at, polar) =
        geometry::classic_mass(&Prim::Poly(corners.to_vec()), 3., local).unwrap();
    assert_eq!(mass, 24.);
    assert!(at.distance(center) < 1e-5);
    assert!((polar - 40.).abs() < 1e-4);
    assert_eq!(split.mass, mass);
    assert!(split.center.distance(at) < 1e-5);
    assert!((split.polar - polar).abs() < 1e-4);
    Ok(())
}

#[test]
#[ignore = "requires original Mono Rigidbody2D and Collider2D property wrappers"]
fn original_mass_and_constraints_follow_density_shape_and_property_changes() -> anyhow::Result<()> {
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
        .map_err(|_| anyhow::anyhow!("clock"))?
        .fixed_delta = 0.02;
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Mass", "Mass.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Body", false)?;
    let rb = vm.find_type(asm, RB)?;
    let body = bind::core::add_component(&e, &mut vm, go, &rb)?;
    let body_ref = e.world()?.wrapper(body)?;
    let circle = vm.find_type(asm, "UnityEngine.CircleCollider2D")?;
    let mut add = |x, r| -> anyhow::Result<Value> {
        let id = bind::core::add_component(&e, &mut vm, go, &circle)?;
        props::update_fields(&e, id, |f| {
            props::set_field(f, "m_Offset", managed::Value::Floats(vec![x, 0.]));
            props::set_field(f, "m_Radius", managed::Value::Float(r));
        })?;
        Ok(e.world()?.wrapper(id)?)
    };
    let a = add(-3., 1.)?;
    let b = add(3., 2.)?;
    let set = |vm: &mut Runtime, owner, name, obj: &Value, val: Value| -> anyhow::Result<()> {
        let m = vm.find_method(asm, owner, name, 1)?;
        vm.invoke(m, &[obj.clone(), val])?;
        Ok(())
    };
    let get = |vm: &mut Runtime, name| -> anyhow::Result<Value> {
        let m = vm.find_method(asm, RB, name, 0)?;
        Ok(vm.invoke(m, &[body_ref.clone()])?.unwrap())
    };
    let center = |vm: &mut Runtime| -> anyhow::Result<Vec2> {
        let p = get(vm, "get_centerOfMass")?;
        Ok(e.layouts.vec2(vm, &p)?)
    };
    const COL: &str = "UnityEngine.Collider2D";
    set(&mut vm, RB, "set_useAutoMass", &body_ref, Value::I32(1))?;
    set(&mut vm, COL, "set_density", &a, Value::F32(4.))?;
    set(&mut vm, COL, "set_density", &b, Value::F32(1.))?;
    assert!((f32_arg(&get(&mut vm, "get_mass")?)? - 8. * PI).abs() < 1e-4);
    assert!((f32_arg(&get(&mut vm, "get_inertia")?)? - 82. * PI).abs() < 1e-3);
    assert!(center(&mut vm)?.length() < 1e-5);
    set(&mut vm, COL, "set_density", &a, Value::F32(1.))?;
    assert!((f32_arg(&get(&mut vm, "get_mass")?)? - 5. * PI).abs() < 1e-4);
    assert!(center(&mut vm)?.distance(Vec2::new(1.8, 0.)) < 1e-5);
    set(&mut vm, RB, "set_useAutoMass", &body_ref, Value::I32(0))?;
    set(&mut vm, RB, "set_mass", &body_ref, Value::F32(9.))?;
    set(&mut vm, COL, "set_density", &a, Value::F32(4.))?;
    assert!((f32_arg(&get(&mut vm, "get_mass")?)? - 9.).abs() < 1e-4);
    assert!(center(&mut vm)?.distance(Vec2::new(1.8, 0.)) < 1e-5);
    set(&mut vm, RB, "set_constraints", &body_ref, Value::I32(1))?;
    set(&mut vm, RB, "set_fixedAngle", &body_ref, Value::I32(1))?;
    assert_eq!(get(&mut vm, "get_constraints")?, Value::I32(5));
    assert_eq!(get(&mut vm, "get_freezeRotation")?, Value::I32(1));
    with_body(&e, body, |s, _| {
        let desc = &s.bodies[&body].desc;
        assert_eq!(desc.locked_translation, [true, false, true]);
        assert_eq!(desc.locked_rotation, [true, true, true]);
        Ok(())
    })?;
    set(&mut vm, RB, "set_freezeRotation", &body_ref, Value::I32(0))?;
    assert_eq!(get(&mut vm, "get_constraints")?, Value::I32(1));
    set(&mut vm, RB, "set_inertia", &body_ref, Value::F32(3.))?;
    set(
        &mut vm,
        "UnityEngine.CircleCollider2D",
        "set_radius",
        &b,
        Value::F32(1.),
    )?;
    assert!((f32_arg(&get(&mut vm, "get_inertia")?)? - 3.).abs() < 1e-5);
    assert!(center(&mut vm)?.length() < 1e-5);
    Ok(())
}
