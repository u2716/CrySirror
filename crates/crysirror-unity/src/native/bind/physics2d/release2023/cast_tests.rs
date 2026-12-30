// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::bind::physics::named;
use crate::native::{bind, session};

#[test]
#[ignore = "requires original desktop Mono modules with short list casts"]
fn original_short_list_casts() -> anyhow::Result<()> {
    let d = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for file in [
        "mscorlib.dll",
        "netstandard.dll",
        "UnityEngine.CoreModule.dll",
    ] {
        vm.load_assembly(&std::fs::read(d.join(file))?)?;
    }
    let asm = vm.load_assembly(&std::fs::read(d.join("UnityEngine.Physics2DModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [80, 60],
        Some(match std::env::var("UNITY_FRAMEWORK_TARGET").as_deref() {
            Ok("win64") => 19,
            Ok("linux64") | Err(std::env::VarError::NotPresent) => 24,
            _ => anyhow::bail!("expected win64 or linux64 Physics2D modules"),
        }),
    );
    e.clock
        .lock()
        .map_err(|_| anyhow::anyhow!("clock"))?
        .fixed_delta = 0.02;
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Casts", "Casts.unity", 0);
    e.world()?.active_scene = scene;
    let attach = |vm: &mut Runtime, go, name: &str| -> anyhow::Result<Value> {
        let ty = vm.find_type(asm, name)?;
        let id = bind::core::add_component(&e, vm, go, &ty)?;
        Ok(e.world()?.wrapper(id)?)
    };
    let src = bind::core::create_game_object(&e, &mut vm, None, "source", false)?;
    let dst = bind::core::create_game_object(&e, &mut vm, None, "target", false)?;
    let body = attach(&mut vm, src, RB)?;
    let caster = attach(&mut vm, src, "UnityEngine.CircleCollider2D")?;
    let other = attach(&mut vm, dst, "UnityEngine.CircleCollider2D")?;
    for collider in [&caster, &other] {
        let m = vm.find_method(asm, "UnityEngine.CircleCollider2D", "set_radius", 1)?;
        vm.invoke(m, &[collider.clone(), Value::F32(0.5)])?;
    }
    let tr = e.world()?.transform_of(dst)?;
    e.world()?.set_world_position(tr, Vec3::new(5., 0., 0.))?;
    let tr = e.world()?.transform_of(src)?;
    let mut lt = vm.builtin("System.Collections.Generic.List`1");
    lt.generic_args = vec![vm.find_type(asm, HIT)?].into();
    let list = vm.new_list(&lt, vec![])?;
    let _list = vm.root(list)?;
    for (owner, receiver, base, from) in [
        (C2, &caster, "CastList", false),
        (RB, &body, "CastList", false),
        (C2, &caster, "CastFrom", true),
        (RB, &body, "CastFrom", true),
    ] {
        for (filtered, mask, expected) in [(false, 1, 1), (true, 0, 0), (true, 1, 1)] {
            let name = if owner == RB && !from && filtered {
                "CastFilteredList_Internal".to_owned()
            } else {
                format!("{base}{}_Internal", if filtered { "Filtered" } else { "" })
            };
            let mut args = vec![receiver.clone()];
            if from {
                args.push(e.layouts.new_vec2(&mut vm, Vec2::X)?);
                args.push(Value::F32(90.));
            }
            args.push(e.layouts.new_vec2(&mut vm, Vec2::X)?);
            args.push(Value::F32(8.));
            if filtered {
                let layers = named(
                    &e,
                    &mut vm,
                    "UnityEngine.LayerMask",
                    &[("m_Mask", Value::I32(mask))],
                )?;
                args.push(named(
                    &e,
                    &mut vm,
                    "UnityEngine.ContactFilter2D",
                    &[("useLayerMask", Value::I32(1)), ("layerMask", layers)],
                )?);
            }
            if owner == C2 {
                args.push(Value::I32(1));
            }
            args.push(Value::Object(list));
            let method = vm.find_method(asm, owner, &name, args.len() - 1)?;
            assert!(vm.assembly(asm)?.method(method.token)?.body.is_some());
            assert_eq!(
                vm.invoke(method, &args)?,
                Some(Value::I32(expected)),
                "{owner}.{name}"
            );
            let values = vm.list_values(list)?;
            assert_eq!(values.len(), expected as usize);
            if expected == 1 {
                assert_eq!(
                    member(&vm, &values[0], "m_Collider")?.as_i32()?,
                    e.world()?.id(&other)?
                );
                let distance = member(&vm, &values[0], "m_Distance")?.as_f32()?;
                let want = if from { 3.0 } else { 4.0 };
                assert!(
                    (distance - want).abs() < 0.001,
                    "{owner}.{name} distance {distance}"
                );
            }
            assert_eq!(e.world()?.world_position(tr)?, Vec3::ZERO);
        }
    }
    let ignore = vm.find_method(asm, P2, "IgnoreLayerCollision_Internal", 3)?;
    let plain = vm.find_method(asm, C2, "CastList_Internal", 4)?;
    let args = [
        caster.clone(),
        e.layouts.new_vec2(&mut vm, Vec2::X)?,
        Value::F32(8.),
        Value::I32(1),
        Value::Object(list),
    ];
    for disabled in [1, 0] {
        vm.invoke(
            ignore.clone(),
            &[Value::I32(0), Value::I32(0), Value::I32(disabled)],
        )?;
        assert_eq!(
            vm.invoke(plain.clone(), &args)?,
            Some(Value::I32(1 - disabled))
        );
        assert_eq!(vm.list_values(list)?.len(), (1 - disabled) as usize);
    }
    let trigger = vm.find_method(asm, C2, "set_isTrigger", 1)?;
    vm.invoke(trigger, &[other.clone(), Value::I32(1)])?;
    let filtered = vm.find_method(asm, RB, "CastFromFiltered_Internal", 6)?;
    for (triggers, outside_depth, outside_normal, count) in
        [(0, 0, 0, 0), (1, 0, 0, 1), (1, 1, 0, 0), (1, 0, 1, 0)]
    {
        let filter = named(
            &e,
            &mut vm,
            "UnityEngine.ContactFilter2D",
            &[
                ("useTriggers", Value::I32(triggers)),
                ("useDepth", Value::I32(1)),
                ("minDepth", Value::F32(1.)),
                ("maxDepth", Value::F32(-1.)),
                ("useOutsideDepth", Value::I32(outside_depth)),
                ("useNormalAngle", Value::I32(1)),
                ("minNormalAngle", Value::F32(170.)),
                ("maxNormalAngle", Value::F32(190.)),
                ("useOutsideNormalAngle", Value::I32(outside_normal)),
            ],
        )?;
        let args = [
            body.clone(),
            e.layouts.new_vec2(&mut vm, Vec2::X)?,
            Value::F32(0.),
            e.layouts.new_vec2(&mut vm, Vec2::X)?,
            Value::F32(8.),
            filter,
            Value::Object(list),
        ];
        assert_eq!(vm.invoke(filtered.clone(), &args)?, Some(Value::I32(count)));
        assert_eq!(vm.list_values(list)?.len(), count as usize);
    }
    Ok(())
}

#[test]
fn list_cast_replaces_results_and_rejects_a_null_destination() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let mut ty = vm.builtin("System.Collections.Generic.List`1");
    ty.generic_args = vec![vm.builtin("System.Int32")].into();
    let output = vm.new_list(&ty, vec![Value::I32(-1)])?;
    let _root = vm.root(output)?;
    let target = Value::Object(output);
    let values = vec![Value::I32(5), Value::I32(9)];
    assert_eq!(list(&mut vm, &target, values.clone())?, Some(Value::I32(2)));
    assert_eq!(vm.list_values(output)?, values);
    assert_eq!(list(&mut vm, &target, vec![])?, Some(Value::I32(0)));
    assert!(vm.list_values(output)?.is_empty());
    assert!(matches!(
        list(&mut vm, &Value::Null, vec![]),
        Err(crysirror_dotnet::clr::Error::Managed { type_name, .. })
            if type_name == "System.ArgumentNullException"
    ));
    Ok(())
}

fn circle(id: i32, body: Option<i32>, at: Vec2) -> Collider2 {
    Collider2 {
        id,
        body,
        layer: 1,
        trigger: false,
        z: 0.,
        prims: vec![Prim::Capsule(at, at, 0.5)],
    }
}

#[test]
fn posed_cast_rotates_offsets_masks_siblings_and_orders_hits() {
    let from = Vec2::new(8., 4.);
    let to = Vec2::new(-1., 0.);
    let cols = posed(
        vec![
            circle(1, Some(10), from + Vec2::X),
            circle(2, Some(10), Vec2::new(1., 1.)),
            circle(3, None, Vec2::new(5., 1.)),
            circle(4, None, Vec2::new(3., 1.)),
        ],
        &[1],
        (from, 0.),
        (to, std::f32::consts::FRAC_PI_2),
    );
    let f = Filter {
        triggers: false,
        mask: Some(1 << 1),
        depth: Some((-1., 1., false)),
        normal: Some((179., 181., false)),
    };
    let hits = self_cast(&cols, &[1], &f, 2. * Vec2::X, 6., true);
    assert_eq!(hits.iter().map(|h| h.collider).collect::<Vec<_>>(), [4, 3]);
    for (hit, dist) in hits.iter().zip([3., 5.]) {
        assert!((hit.distance - dist).abs() < EPSILON);
        assert!((hit.fraction - dist / 6.).abs() < EPSILON);
        assert!((hit.normal + Vec2::X).length() < EPSILON);
        assert!((hit.centroid - Vec2::new(dist - 1., 1.)).length() < EPSILON);
    }
    let hits = self_cast(&cols, &[1], &f, Vec2::X, 2., false);
    assert_eq!(hits.iter().map(|h| h.collider).collect::<Vec<_>>(), [2]);
    let outside = Filter {
        normal: Some((179., 181., true)),
        ..f
    };
    assert!(self_cast(&cols, &[1], &outside, Vec2::X, 6., false).is_empty());
}

#[test]
fn normal_rejection_does_not_hide_another_fixture_or_change_overlap() {
    let source = circle(1, None, Vec2::ZERO);
    let mut target = circle(2, None, Vec2::new(2., 0.6));
    let far = Vec2::new(4., 0.);
    target.prims.push(Prim::Capsule(far, far, 0.5));
    let mut f = Filter {
        triggers: false,
        mask: None,
        depth: None,
        normal: Some((179., 181., false)),
    };
    let cols = [source, target];
    let hits = self_cast(&cols, &[1], &f, Vec2::X, 5., false);
    assert_eq!(hits.len(), 1);
    assert!((hits[0].distance - 3.).abs() < EPSILON);
    f.normal = Some((179., 181., true));
    let hits = self_cast(&cols, &[1], &f, Vec2::X, 5., false);
    assert_eq!(hits.len(), 1);
    assert!((hits[0].distance - 1.2).abs() < 2. * EPSILON);
    let right = circle(3, None, Vec2::new(0.95, 0.));
    assert!(touching(&cols[0], &right));
    assert_eq!(overlap(&[right], &f, &cols[0].prims[0], None), [3]);
}

#[test]
fn ignore_collision_disqualifies_only_the_matching_source_pair() {
    let cols = [
        circle(1, Some(9), 2. * Vec2::X),
        circle(2, Some(9), Vec2::ZERO),
        circle(3, None, 5. * Vec2::X),
    ];
    let f = Filter {
        triggers: false,
        mask: None,
        depth: None,
        normal: None,
    };
    let sweep = |pairs: Option<&std::collections::BTreeSet<(i32, i32)>>| {
        self_cast_with_pairs(&cols, &[1, 2], &f, Vec2::X, 6., true, pairs)
    };
    let mut pairs = std::collections::BTreeSet::from([(1, 3)]);
    let hits = sweep(None);
    assert_eq!(hits.len(), 1);
    assert!((hits[0].distance - 2.).abs() < EPSILON);
    let hits = sweep(Some(&pairs));
    assert_eq!(hits.len(), 1);
    assert!((hits[0].distance - 4.).abs() < EPSILON);
    pairs.insert((2, 3));
    assert!(sweep(Some(&pairs)).is_empty());
}

#[test]
fn scene_ray_respects_live_start_inside_setting_and_surface_normals() -> anyhow::Result<()> {
    let e = session::empty_engine("", [80, 60]);
    let mut wall = circle(2, None, Vec2::ZERO);
    wall.prims = vec![rotated_box(4. * Vec2::X, Vec2::splat(2.), 0.)];
    let cols = [circle(1, None, Vec2::ZERO), wall];
    let f = Filter {
        triggers: false,
        mask: None,
        depth: None,
        normal: Some((179., 181., false)),
    };
    for (field, inside) in [
        ("m_RaycastsStartInColliders", false),
        ("m_QueriesStartInColliders", true),
        ("m_QueriesStartInColliders", false),
    ] {
        auto::store(&e, P2, None, field, managed::Value::Bool(inside))?;
        let hits = scene_ray(&e, &cols, &f, Vec2::ZERO, Vec2::X, 6.)?;
        assert_eq!(hits.len(), if inside { 2 } else { 1 });
        let wall = hits.last().unwrap();
        assert_eq!(wall.collider, 2);
        assert_eq!(wall.normal, -Vec2::X);
        assert_eq!(wall.distance, 3.);
        assert_eq!(wall.fraction, 0.5);
    }
    Ok(())
}

#[test]
#[ignore = "requires original Mono modules with ContactFilter2D"]
fn negative_lower_angle_matches_the_framework_scalar_overload() -> anyhow::Result<()> {
    use crysirror_dotnet::clr::MethodHandle;
    let d = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for file in [
        "mscorlib.dll",
        "netstandard.dll",
        "UnityEngine.CoreModule.dll",
    ] {
        if d.join(file).is_file() {
            vm.load_assembly(&std::fs::read(d.join(file))?)?;
        }
    }
    let file = if d.join("UnityEngine.Physics2DModule.dll").is_file() {
        "UnityEngine.Physics2DModule.dll"
    } else {
        "UnityEngine.dll"
    };
    let module = vm.load_assembly(&std::fs::read(d.join(file))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [80, 60]);
    bind::install(&mut vm, &e);
    let owner = "UnityEngine.ContactFilter2D";
    let ty = vm.find_type(module, owner)?;
    let asm = vm.assembly(module)?;
    let scalar = asm
        .type_def(ty.token)?
        .methods
        .iter()
        .filter_map(|t| asm.method(*t).ok())
        .find(|m| m.name == "IsFilteringNormalAngle" && m.signature.params == [TypeSig::R4])
        .ok_or_else(|| anyhow::anyhow!("missing scalar angle method"))?;
    let method = MethodHandle::new(module, scalar.token);
    let value = named(
        &e,
        &mut vm,
        owner,
        &[
            ("useNormalAngle", Value::I32(1)),
            ("minNormalAngle", Value::F32(-90.)),
            ("maxNormalAngle", Value::F32(30.)),
        ],
    )?;
    let f = filter(&e, &mut vm, &value)?;
    let object = vm.box_value(value, &ty)?.as_object()?;
    let _root = vm.root(object)?;
    for n in [Vec2::X, -Vec2::X, Vec2::new(1., -1.)] {
        let receiver = Value::ByRef(ManagedByRef::Boxed(object));
        let angle = Value::F32(contact_normal::angle(n));
        assert_eq!(
            vm.invoke(method.clone(), &[receiver, angle])?,
            boolean(!f.accepts_normal(n))
        );
    }
    Ok(())
}
