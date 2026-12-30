// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};

#[test]
fn bounded_array_marshals_only_the_written_prefix() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let ty = vm.builtin("System.Int32");
    let empty = Value::Object(vm.new_array(ty.clone(), Vec::new())?);
    let _empty = vm.root(empty.as_object()?)?;
    let out = Value::Object(vm.new_array(ty, vec![Value::I32(-1); 2])?);
    let _out = vm.root(out.as_object()?)?;
    let mut converted = Vec::new();
    for (buffer, input, expected, count) in [
        (&empty, vec![42], vec![], 0),
        (&out, vec![5, 7, 9], vec![5, 7], 2),
        (&out, vec![4], vec![4, 7], 1),
        (&out, vec![], vec![4, 7], 0),
    ] {
        let result = fill_prefix(&mut vm, buffer, input, |_, n| {
            converted.push(n);
            Ok(Value::I32(n))
        })?;
        assert_eq!(result, Some(Value::I32(count)));
        assert_eq!(
            vm.array_values(buffer)?,
            expected.into_iter().map(Value::I32).collect::<Vec<_>>()
        );
    }
    assert_eq!(converted, [5, 7, 4]);
    Ok(())
}

#[test]
fn overlaps_filter_then_order_by_world_depth_across_all_shapes() {
    let circle = |id, x, z, layer, trigger| {
        let at = Vec2::new(x, 0.);
        Collider2 {
            id,
            body: None,
            layer,
            trigger,
            z,
            prims: vec![Prim::Capsule(at, at, 0.5)],
        }
    };
    let cols = [
        circle(1, 0., 0., 1, false),
        circle(2, 1., 0., 1, false),
        circle(3, 0., 2., 31, false),
        circle(4, 0., -3., 8, false),
        circle(5, 1., -2., 31, false),
        circle(6, 0.5, -1., 31, false),
        circle(7, 0., -3., 31, true),
        circle(8, 0.5, -1., 31, false),
        circle(9, 0., -5., 31, false),
    ];
    let mut f = Filter {
        triggers: false,
        mask: Some(1 << 31),
        depth: Some((-3., 2., false)),
        normal: None,
    };
    let shape = Prim::Capsule(Vec2::ZERO, Vec2::X, 0.5);
    assert_eq!(overlap(&cols, &f, &shape, None), [5, 6, 8, 3]);
    assert_eq!(overlap_of(&cols, &[1, 2], &f), [5, 6, 8, 3]);
    f.triggers = true;
    assert_eq!(overlap_of(&cols, &[1, 2], &f), [7, 5, 6, 8, 3]);
    f.depth = Some((-3., 2., true));
    assert_eq!(overlap(&cols, &f, &shape, None), [9]);
    f.mask = Some(0);
    assert!(overlap(&cols, &f, &shape, None).is_empty());
}

#[test]
#[ignore = "requires original desktop Mono modules with PhysicsScene2D array and list wrappers"]
fn original_scene_queries_keep_array_tails_but_replace_list_contents() -> anyhow::Result<()> {
    use crate::native::bind::physics::named;
    const SCENE: &str = "UnityEngine.PhysicsScene2D";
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
    let asm = vm.load_assembly(&std::fs::read(d.join("UnityEngine.Physics2DModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [80, 60]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Queries", "Queries.unity", 0);
    e.world()?.active_scene = scene;
    let circle = vm.find_type(asm, "UnityEngine.CircleCollider2D")?;
    let mut add = |x, z, layer| -> anyhow::Result<Value> {
        let go = bind::core::create_game_object(&e, &mut vm, None, "circle", false)?;
        let mut w = e.world()?;
        w.go_mut(go)?.layer = layer;
        let tr = w.transform_of(go)?;
        w.set_world_position(tr, Vec3::new(x, 0., z))?;
        drop(w);
        let id = bind::core::add_component(&e, &mut vm, go, &circle)?;
        Ok(e.world()?.wrapper(id)?)
    };
    let high = add(3.2, 2., 4)?;
    let low = add(2.8, -2., 4)?;
    let _other = add(2.6, -4., 7)?;
    let scene_ty = vm.find_type(asm, SCENE)?;
    let scene_arg = vm.default_value(&scene_ty)?;
    for (name, element, mut prefix) in [
        (
            "OverlapPoint",
            "UnityEngine.Collider2D",
            vec![
                scene_arg.clone(),
                e.layouts.new_vec2(&mut vm, 3. * Vec2::X)?,
            ],
        ),
        (
            "Raycast",
            HIT,
            vec![
                scene_arg,
                e.layouts.new_vec2(&mut vm, Vec2::ZERO)?,
                e.layouts.new_vec2(&mut vm, Vec2::X)?,
                Value::F32(6.),
            ],
        ),
    ] {
        let arity = prefix.len() + 2;
        let array_name = format!("{name}Array_Internal");
        let array = vm.find_method(asm, SCENE, &array_name, arity)?;
        let list = vm.find_method(asm, SCENE, &format!("{name}List_Internal"), arity)?;
        let ty = vm.find_type(asm, element)?;
        let mut lt = vm.builtin("System.Collections.Generic.List`1");
        lt.generic_args = vec![ty.clone()].into();
        let output = vm.new_list(&lt, vec![])?;
        let _list = vm.root(output)?;
        let empty = Value::Object(vm.new_array(ty.clone(), vec![])?);
        let _empty = vm.root(empty.as_object()?)?;
        let blank = vm.default_value(&ty)?;
        let buffer = Value::Object(vm.new_array(ty, vec![blank; 2])?);
        let _buffer = vm.root(buffer.as_object()?)?;
        let mut previous = Vec::new();
        for (mask, min, expected) in [
            (1 << 4, -5., vec![low.clone(), high.clone()]),
            (1 << 4, 1., vec![high.clone()]),
            (0, -5., vec![]),
        ] {
            let mask = named(
                &e,
                &mut vm,
                "UnityEngine.LayerMask",
                &[("m_Mask", Value::I32(mask))],
            )?;
            let f = named(
                &e,
                &mut vm,
                "UnityEngine.ContactFilter2D",
                &[
                    ("useLayerMask", Value::I32(1)),
                    ("layerMask", mask),
                    ("useDepth", Value::I32(1)),
                    ("minDepth", Value::F32(min)),
                    ("maxDepth", Value::F32(5.)),
                ],
            )?;
            prefix.push(f);
            let count = Some(Value::I32(expected.len() as i32));
            prefix.push(Value::Object(output));
            assert_eq!(vm.invoke(list.clone(), &prefix)?, count);
            let values = vm.list_values(output)?;
            assert_eq!(values.len(), expected.len());
            for (v, owner) in values.iter().zip(&expected) {
                if element == HIT {
                    assert_eq!(
                        member(&vm, v, "m_Collider")?.as_i32()?,
                        e.world()?.id(owner)?
                    );
                } else {
                    assert_eq!(v, owner);
                }
            }
            *prefix.last_mut().unwrap() = empty.clone();
            assert_eq!(vm.invoke(array.clone(), &prefix)?, Some(Value::I32(0)));
            *prefix.last_mut().unwrap() = buffer.clone();
            assert_eq!(vm.invoke(array.clone(), &prefix)?, count);
            let stored = vm.array_values(&buffer)?;
            assert_eq!(&stored[..values.len()], values.as_slice());
            if !previous.is_empty() {
                assert_eq!(&stored[values.len()..], &previous[values.len()..]);
            }
            previous = stored;
            prefix.truncate(arity - 2);
        }
        assert!(matches!(
            validate_results(&vm, &e, SCENE, &format!("{array_name}_Injected"), arity, &Value::Null),
            Err(crysirror_dotnet::clr::Error::Managed { type_name, .. }) if type_name == "System.ArgumentNullException"
        ));
    }
    Ok(())
}
