// SPDX-License-Identifier: MPL-2.0
//! Polygon2D stores the path array itself. The managed GetPath overloads
//! validate against its count before entering the array or list icall.
use super::*;
use crate::managed::Value as M;
use crate::native::bind::props;

const PC: &str = "UnityEngine.PolygonCollider2D";
const CC: &str = "UnityEngine.CompositeCollider2D";
const POLYGON: &str = "m_Points.m_Paths";
pub(super) const COMPOSITE: &str = "m_CompositePaths.m_Paths";

fn range_error(value: i32) -> crysirror_dotnet::clr::Error {
    crysirror_dotnet::clr::Error::Managed {
        type_name: "System.ArgumentOutOfRangeException".into(),
        message: format!("Invalid polygon path index or count {value}"),
        stack_trace: Vec::new(),
    }
}

fn checked_count(value: i32) -> R<usize> {
    let n = usize::try_from(value).map_err(|_| range_error(value))?;
    if n > crate::MAX_OBJECTS {
        return Err(host(
            "PolygonCollider2D path count exceeds the Unity object limit",
        ));
    }
    Ok(n)
}

fn edit(f: &mut managed::Fields, value: i32, points: Option<M>) -> R<()> {
    let index = checked_count(value)?;
    if points.is_some() && index == crate::MAX_OBJECTS {
        return Err(range_error(value));
    }
    let mut paths = match props::field(f, POLYGON) {
        Some(M::Array(paths)) => paths.clone(),
        None => Vec::new(),
        _ => return Err(host("invalid PolygonCollider2D path array")),
    };
    match points {
        Some(path) => {
            if index >= paths.len() {
                paths.resize(index + 1, M::Array(Vec::new()));
            }
            paths[index] = path;
        }
        None => paths.resize(index, M::Array(Vec::new())),
    }
    props::set_field(f, POLYGON, M::Array(paths));
    Ok(())
}

fn write(e: &Engine, id: i32, value: i32, points: Option<M>) -> R<()> {
    // Publish only after validating both the storage and the requested size.
    let mut result = Ok(());
    props::update_fields(e, id, |f| result = edit(f, value, points))?;
    result
}

fn read(e: &Engine, id: i32, owner: &str) -> R<Vec<Vec<Vec2>>> {
    if owner == CC {
        return composited::paths(e, id, false);
    }
    stored(e, id, POLYGON)
}

pub(super) fn stored(e: &Engine, id: i32, field: &str) -> R<Vec<Vec<Vec2>>> {
    props::with_fields(e, id, |f, _| match props::field(f, field) {
        Some(M::Array(paths)) => Ok(paths.iter().map(|p| points(Some(p))).collect()),
        None => Ok(Vec::new()),
        _ => Err(host(format!("invalid Collider2D path field {field}"))),
    })?
}

fn get(e: &Engine, id: i32, owner: &str, index: i32) -> R<Vec<Vec2>> {
    let mut paths = read(e, id, owner)?;
    let i = usize::try_from(index).map_err(|_| range_error(index))?;
    if i >= paths.len() {
        return Err(range_error(index));
    }
    Ok(paths.swap_remove(i))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let me = |e: &Engine, a: &[Value]| e.world()?.id(&a[0]);
    for (owner, count) in [(PC, "GetTotalPointCount"), (CC, "get_pointCount")] {
        on(
            vm,
            e,
            owner,
            &["get_pathCount"],
            0,
            false,
            move |e, _, a| {
                let paths = read(e, me(e, a)?, owner)?;
                Ok(Some(Value::I32(paths.len() as i32)))
            },
        );
        on(vm, e, owner, &[count], 0, false, move |e, _, a| {
            let paths = read(e, me(e, a)?, owner)?;
            let n = paths.iter().map(Vec::len).sum::<usize>();
            Ok(Some(Value::I32(i32::try_from(n).map_err(|_| {
                host("Collider2D point count exceeds Int32")
            })?)))
        });
        on(
            vm,
            e,
            owner,
            &["GetPathList_Internal"],
            2,
            false,
            move |e, vm, a| {
                let pts = get(e, me(e, a)?, owner, a[1].as_i32()?)?;
                if a[2].is_null() {
                    return Err(null_argument("points"));
                }
                let values = vec2_values(e, vm, &pts)?;
                list(vm, &a[2], values)
            },
        );
        on(
            vm,
            e,
            owner,
            &["GetPathPhysicsBuffer_Internal"],
            2,
            false,
            move |e, vm, a| {
                let pts = get(e, me(e, a)?, owner, a[1].as_i32()?)?;
                let values = vec2_values(e, vm, &pts)?;
                buffer(e, vm, &a[2], "UnityEngine.Vector2", values)
            },
        );
    }
    on(vm, e, PC, &["set_pathCount"], 1, false, move |e, _, a| {
        write(e, me(e, a)?, a[1].as_i32()?, None)?;
        Ok(None)
    });
    on(
        vm,
        e,
        PC,
        &["GetPath", "GetPath_Internal"],
        1,
        false,
        move |e, vm, a| {
            let pts = get(e, me(e, a)?, PC, a[1].as_i32()?)?;
            let values = vec2_values(e, vm, &pts)?;
            array(e, vm, "UnityEngine.Vector2", values)
        },
    );
    on(vm, e, PC, &["get_points"], 0, false, move |e, vm, a| {
        let paths = read(e, me(e, a)?, PC)?;
        let values = vec2_values(e, vm, paths.first().map(Vec::as_slice).unwrap_or(&[]))?;
        array(e, vm, "UnityEngine.Vector2", values)
    });
    on(vm, e, PC, &["set_points"], 1, false, move |e, vm, a| {
        let pts = vec2_array(e, vm, &a[1])?;
        auto::store(e, PC, Some(me(e, a)?), POLYGON, M::Array(vec![pts]))?;
        Ok(None)
    });
    on(
        vm,
        e,
        PC,
        &["SetPath", "SetPath_Internal"],
        2,
        false,
        move |e, vm, a| {
            let pts = vec2_array(e, vm, &a[2])?;
            write(e, me(e, a)?, a[1].as_i32()?, Some(pts))?;
            Ok(None)
        },
    );
    for (name, span) in [
        ("SetPathList_Internal", false),
        ("SetPathSpan_Internal", true),
    ] {
        on(vm, e, PC, &[name], 2, false, move |e, vm, a| {
            let items = if span {
                crate::native::bind::renamed6000::elements(vm, &a[2])?
            } else {
                if a[2].is_null() {
                    return Err(null_argument("points"));
                }
                vm.list_values(a[2].as_object()?)?
            };
            let mut pts = Vec::with_capacity(items.len());
            for v in items {
                pts.push(M::Floats(e.layouts.vec2(vm, &v)?.to_array().to_vec()));
            }
            write(e, me(e, a)?, a[1].as_i32()?, Some(M::Array(pts)))?;
            Ok(None)
        });
    }
    on(
        vm,
        e,
        CC,
        &["GenerateGeometry"],
        0,
        false,
        move |e, _, a| {
            composited::paths(e, me(e, a)?, true)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        CC,
        &["GetPathPointCount_Internal", "Internal_GetPathPointCount"],
        1,
        false,
        move |e, _, a| {
            let pts = get(e, me(e, a)?, CC, a[1].as_i32()?)?;
            Ok(Some(Value::I32(pts.len() as i32)))
        },
    );
    on(
        vm,
        e,
        CC,
        &[
            "GetPath_Internal",
            "GetPathArray_Internal",
            "Internal_GetPath",
        ],
        2,
        false,
        move |e, vm, a| {
            let pts = get(e, me(e, a)?, CC, a[1].as_i32()?)?;
            if a[2].is_null() {
                return Err(null_argument("points"));
            }
            fill_prefix(vm, &a[2], pts, |vm, p| e.layouts.new_vec2(vm, p))
        },
    );
}

#[test]
fn path_count_resize_and_index_rejection_preserve_other_paths() {
    let mut fields = managed::Fields::default();
    let a = M::Array(vec![M::Floats(vec![3., 5.])]);
    let b = M::Array(vec![M::Floats(vec![1., 2.])]);
    edit(&mut fields, 0, Some(a.clone())).unwrap();
    edit(&mut fields, 2, Some(b.clone())).unwrap();
    assert_eq!(
        props::field(&fields, POLYGON),
        Some(&M::Array(vec![a.clone(), M::Array(vec![]), b]))
    );
    let before = fields.clone();
    for i in [-1, i32::MAX] {
        assert!(edit(&mut fields, i, Some(M::Array(vec![]))).is_err());
        assert_eq!(fields, before);
    }
    edit(&mut fields, 1, None).unwrap();
    assert_eq!(props::field(&fields, POLYGON), Some(&M::Array(vec![a])));
    edit(&mut fields, 0, None).unwrap();
    assert_eq!(props::field(&fields, POLYGON), Some(&M::Array(vec![])));
}

#[test]
#[ignore = "requires original Mono PolygonCollider2D and CompositeCollider2D wrappers"]
fn original_polygon_and_composite_counts_follow_geometry_edits() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "mscorlib.dll",
        "netstandard.dll",
        "UnityEngine.CoreModule.dll",
    ] {
        if dir.join(name).is_file() {
            vm.load_assembly(&fs::read(dir.join(name))?)?;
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
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Paths", "Paths.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Root", false)?;
    let tr = e.world()?.transform_of(go)?;
    e.world()?.set_world_position(tr, Vec3::new(7., -4., 0.))?;
    let mut add = |owner| -> anyhow::Result<i32> {
        let ty = vm.find_type(asm, owner)?;
        Ok(bind::core::add_component(&e, &mut vm, go, &ty)?)
    };
    add(RB)?;
    let composite = add(CC)?;
    let polygon = add(PC)?;
    props::update_fields(&e, polygon, |f| {
        props::set_field(f, "m_UsedByComposite", M::Bool(true));
        props::set_field(f, "m_CompositeOperation", M::Int(1));
    })?;
    let pc = e.world()?.wrapper(polygon)?;
    let cc = e.world()?.wrapper(composite)?;
    let ty = e.managed_type(&vm, "UnityEngine.Vector2")?;
    let mut input = Vec::new();
    for p in [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y] {
        input.push(e.layouts.new_vec2(&mut vm, p)?);
    }
    let arr = Value::Object(vm.new_array(ty.clone(), input.clone())?);
    let _arr = vm.root(arr.as_object()?)?;
    let set = vm
        .find_method(asm, PC, "SetPath_Internal", 2)
        .or_else(|_| vm.find_method(asm, PC, "SetPath", 2))?;
    let resize = vm.find_method(asm, PC, "set_pathCount", 1)?;
    let count = vm.find_method(asm, PC, "get_pathCount", 0)?;
    let total = vm.find_method(asm, PC, "GetTotalPointCount", 0)?;
    vm.invoke(resize.clone(), &[pc.clone(), Value::I32(0)])?;
    vm.invoke(set.clone(), &[pc.clone(), Value::I32(2), arr.clone()])?;
    assert_eq!(
        vm.invoke(count.clone(), &[pc.clone()])?,
        Some(Value::I32(3))
    );
    assert_eq!(
        vm.invoke(total.clone(), &[pc.clone()])?,
        Some(Value::I32(4))
    );
    let get = vm.find_method(asm, PC, "GetPath", 1)?;
    let result = vm.invoke(get, &[pc.clone(), Value::I32(2)])?.unwrap();
    assert_eq!(vm.array_values(&result)?, input);
    vm.invoke(resize.clone(), &[pc.clone(), Value::I32(1)])?;
    assert_eq!(vm.invoke(total, &[pc.clone()])?, Some(Value::I32(0)));
    vm.invoke(set.clone(), &[pc.clone(), Value::I32(0), arr.clone()])?;
    let generation = vm.find_method(asm, CC, "set_generationType", 1)?;
    let generate = vm.find_method(asm, CC, "GenerateGeometry", 0)?;
    let paths = vm.find_method(asm, CC, "get_pathCount", 0)?;
    let vertices = vm.find_method(asm, CC, "get_pointCount", 0)?;
    vm.invoke(generation.clone(), &[cc.clone(), Value::I32(1)])?;
    vm.invoke(generate.clone(), &[cc.clone()])?;
    assert_eq!(
        vm.invoke(paths.clone(), &[cc.clone()])?,
        Some(Value::I32(1))
    );
    assert_eq!(
        vm.invoke(vertices.clone(), &[cc.clone()])?,
        Some(Value::I32(4))
    );
    let read = vm
        .find_method(asm, CC, "GetPathArray_Internal", 2)
        .or_else(|_| vm.find_method(asm, CC, "GetPath_Internal", 2))
        .or_else(|_| vm.find_method(asm, CC, "Internal_GetPath", 2))?;
    let sentinel = e.layouts.new_vec2(&mut vm, Vec2::splat(-19.))?;
    for cap in [0, 2, 6] {
        let out = Value::Object(vm.new_array(ty.clone(), vec![sentinel.clone(); cap])?);
        let _out = vm.root(out.as_object()?)?;
        let n = cap.min(4);
        assert_eq!(
            vm.invoke(read.clone(), &[cc.clone(), Value::I32(0), out.clone()])?,
            Some(Value::I32(n as i32))
        );
        let stored = vm.array_values(&out)?;
        assert!(stored[..n].iter().all(|v| input.contains(v)));
        assert!(stored[n..].iter().all(|v| *v == sentinel));
    }
    let geometry = vm.find_method(asm, CC, "set_geometryType", 1)?;
    vm.invoke(geometry.clone(), &[cc.clone(), Value::I32(0)])?;
    let check_owner = |filled: bool| -> anyhow::Result<()> {
        let cols = colliders(&e)?;
        assert!(collider_shape(&cols, polygon).is_none());
        let source = collider_shape(&cols, composite).expect("composite fixture owner");
        assert_eq!(contains_point(source, Vec2::new(7.5, -3.5)), filled);
        Ok(())
    };
    check_owner(false)?;
    vm.invoke(geometry, &[cc.clone(), Value::I32(1)])?;
    check_owner(true)?;
    vm.invoke(resize.clone(), &[pc.clone(), Value::I32(0)])?;
    check_owner(true)?;
    assert_eq!(
        vm.invoke(vertices.clone(), &[cc.clone()])?,
        Some(Value::I32(4))
    );
    vm.invoke(generate, &[cc.clone()])?;
    assert_eq!(
        vm.invoke(paths.clone(), &[cc.clone()])?,
        Some(Value::I32(0))
    );
    check_owner(false)?;
    vm.invoke(generation, &[cc.clone(), Value::I32(0)])?;
    vm.invoke(set, &[pc.clone(), Value::I32(0), arr])?;
    check_owner(true)?;
    vm.invoke(resize, &[pc, Value::I32(0)])?;
    assert_eq!(vm.invoke(paths, &[cc])?, Some(Value::I32(0)));
    check_owner(false)?;
    Ok(())
}
