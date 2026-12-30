// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::bind::physics::named;
use crate::native::{bind, session};
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "requires original Mono framework with ContactFilter2D and GetColliderContacts"]
fn original_filtered_touch_and_contact_wrappers_share_last_step() -> anyhow::Result<()> {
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
    let scene = e.world()?.new_scene("Contacts", "Contacts.unity", 0);
    e.world()?.active_scene = scene;
    let rb = vm.find_type(asm, RB)?;
    let c = vm.find_type(asm, COLLIDER)?;
    let circle = vm.find_type(asm, "UnityEngine.CircleCollider2D")?;
    let filter_ty = vm.find_type(asm, FILTER)?;
    let mut add = |x, layer, sensor| -> anyhow::Result<(i32, i32)> {
        let go = bind::core::create_game_object(&e, &mut vm, None, "Disk", false)?;
        let mut w = e.world()?;
        w.go_mut(go)?.layer = layer;
        let tr = w.transform_of(go)?;
        w.set_world_position(tr, Vec3::new(x, 0., 0.))?;
        drop(w);
        let id = bind::core::add_component(&e, &mut vm, go, &circle)?;
        bind::props::update_fields(&e, id, |f| {
            bind::props::set_field(f, "m_Radius", managed::Value::Float(0.5));
            bind::props::set_field(f, "m_IsTrigger", managed::Value::Bool(sensor));
        })?;
        Ok((go, id))
    };
    let (go, me) = add(0., 2, false)?;
    let (_, wall) = add(0.99, 4, false)?;
    let (_, sensor) = add(-0.9, 7, true)?;
    let body = bind::core::add_component(&e, &mut vm, go, &rb)?;
    bind::props::update_fields(&e, body, |f| {
        bind::props::set_field(f, "m_GravityScale", managed::Value::Float(0.));
    })?;
    let body_ref = e.world()?.wrapper(body)?;
    let me_ref = e.world()?.wrapper(me)?;
    let wall_ref = e.world()?.wrapper(wall)?;
    let sensor_ref = e.world()?.wrapper(sensor)?;
    // A geometric penetration exists before the first solver step.
    // Distance and point queries can see it, while IsTouching cannot.
    for (owner, receiver) in [(COLLIDER, &me_ref), (RB, &body_ref)] {
        let get_distance = vm.find_method(asm, owner, "Distance", 1)?;
        let result = vm
            .invoke(get_distance, &[receiver.clone(), wall_ref.clone()])?
            .expect("ColliderDistance2D");
        assert_eq!(member(&vm, &result, "m_IsValid")?.as_i32()?, 1);
        assert!((f32_arg(&member(&vm, &result, "m_Distance")?)? + 0.01).abs() < 1e-5);
        for (field, expected) in [("m_PointA", 0.5), ("m_PointB", 0.49)] {
            let value = member(&vm, &result, field)?;
            assert!(
                e.layouts
                    .vec2(&mut vm, &value)?
                    .distance(expected * Vec2::X)
                    < 1e-5
            );
        }
        let contains = vm.find_method(asm, owner, "OverlapPoint", 1)?;
        for (x, expected) in [(0.25_f32, 1), (0.5, 1), (0.75, 0)] {
            let p = e.layouts.new_vec2(&mut vm, x * Vec2::X)?;
            assert_eq!(
                vm.invoke(contains.clone(), &[receiver.clone(), p.clone()])?,
                Some(Value::I32(expected))
            );
            if let Ok(get_closest) = vm.find_method(asm, owner, "ClosestPoint", 1) {
                let nearest = vm
                    .invoke(get_closest, &[receiver.clone(), p])?
                    .expect("closest point");
                assert_eq!(e.layouts.vec2(&mut vm, &nearest)?, x.min(0.5) * Vec2::X);
            }
        }
    }
    let mut make_filter = |layer, triggers| -> anyhow::Result<Value> {
        let mask = named(
            &e,
            &mut vm,
            "UnityEngine.LayerMask",
            &[("m_Mask", Value::I32(1 << layer))],
        )?;
        Ok(named(
            &e,
            &mut vm,
            FILTER,
            &[
                ("useLayerMask", Value::I32(1)),
                ("layerMask", mask),
                ("useTriggers", Value::I32(triggers)),
            ],
        )?)
    };
    let solid = make_filter(4, 0)?;
    let no_trigger = make_filter(7, 0)?;
    let trigger = make_filter(7, 1)?;
    let p2 = vm.find_type(asm, P2)?;
    let any = [
        (
            vm.find_method_by_signature(&p2, "IsTouching", &[c.clone(), filter_ty.clone()])?,
            me_ref.clone(),
        ),
        (
            vm.find_method_by_signature(&c, "IsTouching", std::slice::from_ref(&filter_ty))?,
            me_ref.clone(),
        ),
        (
            vm.find_method_by_signature(&rb, "IsTouching", std::slice::from_ref(&filter_ty))?,
            body_ref.clone(),
        ),
    ];
    let pair = vm.find_method_by_signature(&p2, "IsTouching", &[c.clone(), c.clone()])?;
    assert_eq!(
        vm.invoke(pair.clone(), &[me_ref.clone(), wall_ref.clone()])?,
        Some(Value::I32(0))
    );
    for (method, receiver) in &any {
        assert_eq!(
            vm.invoke(method.clone(), &[receiver.clone(), solid.clone()])?,
            Some(Value::I32(0))
        );
    }
    let velocity = e.layouts.new_vec2(&mut vm, Vec2::X)?;
    let setter = vm.find_method(asm, RB, "set_velocity", 1)?;
    vm.invoke(setter, &[body_ref.clone(), velocity])?;
    simulate(&e, &mut vm, 0.02)?;
    assert_eq!(
        vm.invoke(pair.clone(), &[me_ref.clone(), wall_ref.clone()])?,
        Some(Value::I32(1))
    );
    for (method, receiver) in &any {
        for (f, expected) in [(&solid, 1), (&no_trigger, 0), (&trigger, 1)] {
            assert_eq!(
                vm.invoke(method.clone(), &[receiver.clone(), f.clone()])?,
                Some(Value::I32(expected))
            );
        }
    }
    let pt = vm.find_type(asm, CONTACT)?;
    let empty = vm.default_value(&pt)?;
    let points = Value::Object(vm.new_array(pt.clone(), vec![empty.clone(); 2])?);
    let _points = vm.root(points.as_object()?)?;
    let split = vm
        .find_method(asm, P2, "GetColliderContactsArray", 3)
        .is_ok();
    let array_name = |name: &str| {
        if split {
            format!("{name}Array")
        } else {
            name.to_owned()
        }
    };
    for (name, receiver) in [
        ("GetColliderContacts", me_ref.clone()),
        ("GetRigidbodyContacts", body_ref.clone()),
    ] {
        let get = vm.find_method(asm, P2, &array_name(name), 3)?;
        assert_eq!(
            vm.invoke(
                get.clone(),
                &[receiver.clone(), solid.clone(), points.clone()]
            )?,
            Some(Value::I32(1))
        );
        let values = vm.array_values(&points)?;
        let point = values[0].clone();
        assert_eq!(values[1], empty);
        assert!(f32_arg(&member(&vm, &point, "m_NormalImpulse")?)? > 0.);
        assert_eq!(member(&vm, &point, "m_Collider")?.as_i32()?, wall);
        assert_eq!(member(&vm, &point, "m_OtherCollider")?.as_i32()?, me);
        assert_eq!(member(&vm, &point, "m_OtherRigidbody")?.as_i32()?, body);
        let n = member(&vm, &point, "m_Normal")?;
        let v = member(&vm, &point, "m_RelativeVelocity")?;
        assert!(e.layouts.vec2(&mut vm, &n)?.x < -0.99);
        assert!(e.layouts.vec2(&mut vm, &v)?.distance(-Vec2::X) < 1e-4);
        if split {
            let mut lt = vm.builtin("System.Collections.Generic.List`1");
            lt.generic_args = vec![pt.clone()].into();
            let output = vm.new_list(&lt, vec![empty.clone(); 2])?;
            let _list = vm.root(output)?;
            let list = vm.find_method(asm, P2, &format!("{name}List"), 3)?;
            for (f, count) in [(&solid, 1), (&trigger, 0)] {
                assert_eq!(
                    vm.invoke(
                        list.clone(),
                        &[receiver.clone(), f.clone(), Value::Object(output)]
                    )?,
                    Some(Value::I32(count))
                );
                let items = vm.list_values(output)?;
                assert_eq!(items.len(), count as usize);
                if count != 0 {
                    assert_eq!(items[0], point);
                }
            }
            let injected = format!("{name}Array_Injected");
            for sequence in [1, 3] {
                assert!(
                    matches!(validate_argument(&vm,&e,P2,&injected,3,sequence,&Value::Null),
                    Err(crysirror_dotnet::clr::Error::Managed {type_name,..}) if type_name == "System.ArgumentNullException")
                );
            }
        }
        assert_eq!(
            vm.invoke(get, &[receiver, trigger.clone(), points.clone()])?,
            Some(Value::I32(0))
        );
        assert_eq!(vm.array_values(&points)?[0], point);
    }
    let results = Value::Object(vm.new_array(c, vec![Value::Null; 2])?);
    let _colliders = vm.root(results.as_object()?)?;
    let get = vm.find_method(asm, P2, &array_name("GetRigidbodyContactsCollidersOnly"), 3)?;
    assert_eq!(
        vm.invoke(get, &[body_ref.clone(), trigger, results.clone()])?,
        Some(Value::I32(1))
    );
    assert_eq!(vm.array_values(&results)?[0], sensor_ref);
    let f = Filter {
        triggers: false,
        mask: None,
        depth: None,
        normal: Some((175., 185., false)),
    };
    assert!(touch_any(&e, &[me], Some(wall), Some(&f), None)?);
    assert!(!touch_any(&e, &[wall], Some(me), Some(&f), None)?);
    for (owner, receiver, arity) in [(P2, &me_ref, 2), (COLLIDER, &me_ref, 1), (RB, &body_ref, 1)] {
        let layers = vm.find_method(asm, owner, "IsTouchingLayers", arity)?;
        for (mask, expected) in [(1 << 4, 1), (1 << 7, 1), (1 << 2, 0), (0, 0)] {
            assert_eq!(
                vm.invoke(layers.clone(), &[receiver.clone(), Value::I32(mask)])?,
                Some(Value::I32(expected))
            );
        }
    }
    let tr = e.world()?.transform_of(go)?;
    e.world()?.set_world_position(tr, Vec3::new(10., 0., 0.))?;
    assert!(touch_any(&e, &[me], Some(wall), None, None)?);
    e.world()?.set_world_position(tr, Vec3::ZERO)?;
    // Toggling before another step must not resurrect the old sensor pair.
    for enabled in [false, true] {
        bind::core::set_behaviour_enabled(&e, &mut vm, sensor, enabled, true)?;
        assert!(!touch_any(&e, &[me], Some(sensor), None, None)?);
        assert!(touch_any(&e, &[me], Some(wall), None, None)?);
    }
    simulate(&e, &mut vm, 0.02)?;
    assert!(touch_any(&e, &[me], Some(sensor), None, None)?);
    let set = vm.find_method(asm, RB, "set_simulated", 1)?;
    for enabled in [0, 1] {
        vm.invoke(set.clone(), &[body_ref.clone(), Value::I32(enabled)])?;
        assert!(!touch_any(&e, &[me], None, None, None)?);
        assert_eq!(collider_shape(&colliders(&e)?, me).is_some(), enabled == 1);
    }
    simulate(&e, &mut vm, 0.02)?;
    assert!(touch_any(&e, &[me], Some(sensor), None, None)?);
    crate::native::lifecycle::destroy_now(&e, &mut vm, sensor)?;
    assert!(!touch_any(&e, &[me], Some(sensor), None, None)?);
    assert!(
        sim(&e)?
            .as_ref()
            .unwrap()
            .last_contacts
            .iter()
            .all(|pair| pair.collider(0) != sensor && pair.collider(1) != sensor)
    );
    e.world()?.set_world_position(tr, Vec3::new(10., 0., 0.))?;
    simulate(&e, &mut vm, 0.02)?;
    assert_eq!(vm.invoke(pair, &[me_ref, wall_ref])?, Some(Value::I32(0)));
    Ok(())
}

#[test]
fn solver_pairs_distinguish_sensors_and_receiver_normals() -> anyhow::Result<()> {
    let mut world = PhysicsWorld::new(
        2,
        WorldConfig {
            gravity: Vec3::ZERO,
            ..Default::default()
        },
    )?;
    let disk = |id, layer, trigger| Collider2 {
        id,
        body: None,
        layer,
        trigger,
        z: 0.,
        prims: Vec::new(),
    };
    let cols = [disk(-1, 1, false), disk(2, 4, false), disk(3, 7, true)];
    for (c, x, kind) in [
        (&cols[0], 0., BodyKind::Dynamic),
        (&cols[1], 0.99, BodyKind::Fixed),
        (&cols[2], -0.9, BodyKind::Fixed),
    ] {
        let desc = BodyDesc {
            kind,
            pose: Pose {
                translation: x * Vec3::X,
                ..Default::default()
            },
            linear_velocity: if kind == BodyKind::Dynamic {
                Vec3::X
            } else {
                Vec3::ZERO
            },
            ..Default::default()
        };
        let shape = ColliderDesc {
            tag: c.id as u32,
            sensor: c.trigger,
            shape: crysirror_physics::Shape::Ball { radius: 0.5 },
            ..Default::default()
        };
        world.upsert(key(c.id), &desc, &[shape])?;
    }
    let mut tracker = crysirror_physics::ContactTracker::default();
    assert!(tracker.advance(&world).is_empty());
    world.step_fixed(0.02)?;
    let motion = events::Motion::new();
    let pairs = tracker
        .advance(&world)
        .iter()
        .map(|t| events::Event::from_transition(&world, t, &motion))
        .collect::<Vec<_>>();
    let solid = pairs.iter().find(|p| !p.sensor).expect("solid contact");
    let sensor = pairs.iter().find(|p| p.sensor).expect("sensor overlap");
    assert!(sensor.points.is_empty());
    assert!(solid.points.iter().any(|p| p.normal_impulse > 0.));
    let filter = Filter {
        triggers: false,
        mask: None,
        depth: None,
        normal: Some((175., 185., false)),
    };
    let mut q = ContactQuery {
        mine: &[-1],
        other: None,
        filter: Some(&filter),
        mask: Some(1 << 4),
    };
    let me = q.side(solid, &cols).expect("left facing contact");
    assert_eq!(solid.collider(me), -1);
    assert_eq!(q.side(sensor, &cols), None);
    q.mask = None;
    assert_eq!(q.side(sensor, &cols), None);
    q.mine = &[2];
    assert_eq!(q.side(solid, &cols), None);
    q.filter = None;
    assert_eq!(q.side(solid, &cols), Some(1 - me));
    q.mine = &[-1];
    assert!(q.side(sensor, &cols).is_some());
    q.other = Some(2);
    assert_eq!(q.side(sensor, &cols), None);
    q.mine = &[2, -1];
    assert_eq!(q.side(solid, &cols), None);
    Ok(())
}
