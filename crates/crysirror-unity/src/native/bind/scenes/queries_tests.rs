// SPDX-License-Identifier: MPL-2.0
use super::*;
#[path = "merge_tests.rs"]
mod merge;
use crate::native::{
    Shared,
    bind::{
        core::create_game_object,
        scenes::{self, handle::SCENE},
    },
    session,
};

fn framework() -> anyhow::Result<(Runtime, usize, Shared)> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let core = dir.join("UnityEngine.CoreModule.dll");
    let file = if core.is_file() {
        core
    } else {
        dir.join("UnityEngine.dll")
    };
    let a = vm.load_assembly(&std::fs::read(file)?)?;
    let e = session::empty_engine(&version, [320, 180]);
    crate::native::bind::install(&mut vm, &e);
    Ok((vm, a, e))
}

#[test]
fn root_count_tracks_the_scene_vector_and_persistent_roots_separately() -> anyhow::Result<()> {
    let e = session::empty_engine("", [320, 180]);
    let id = {
        let mut w = e.world()?;
        let id = w.new_scene("Runtime", "", -1);
        w.roots_mut(id).unwrap().extend([3, 1]);
        w.persistent_roots.push(5);
        id
    };
    assert_eq!(root_count(&e, id)?, 2);
    assert_eq!(root_count(&e, PERSISTENT_SCENE)?, 1);
    assert_eq!(scenes::scene_loading_state(&e, PERSISTENT_SCENE)?, 2);
    assert_eq!(root_count(&e, 0)?, 0);
    e.world()?.scenes.clear();
    assert_eq!(root_count(&e, id)?, 0);
    assert_eq!(root_count(&e, PERSISTENT_SCENE)?, 1);
    Ok(())
}

#[test]
#[ignore = "requires original Mono framework with Scene.GetRootGameObjects overloads"]
fn original_scene_root_overloads_preserve_order_visibility_and_list_identity() -> anyhow::Result<()>
{
    let (mut vm, a, e) = framework()?;
    let id = {
        let mut w = e.world()?;
        let scene = w.new_scene("Runtime", "", -1);
        w.active_scene = scene;
        w.scene_mut(scene).unwrap().loaded = true;
        scene
    };
    let parent = create_game_object(&e, &mut vm, None, "Parent", false)?;
    let child = create_game_object(&e, &mut vm, None, "Child", false)?;
    let other = create_game_object(&e, &mut vm, None, "Inactive", false)?;
    let (p, c, o, t) = {
        let mut w = e.world()?;
        let pt = w.transform_of(parent)?;
        let ct = w.transform_of(child)?;
        w.set_parent(ct, Some(pt), false)?;
        w.go_mut(other)?.active_self = false;
        (
            w.wrapper(parent)?,
            w.wrapper(child)?,
            w.wrapper(other)?,
            w.wrapper(w.transform_of(other)?)?,
        )
    };
    let scene = scenes::scene_value(&e, &mut vm, id)?;
    let array = vm.find_method(a, SCENE, "GetRootGameObjects", 0)?;
    let list = vm.find_method(a, SCENE, "GetRootGameObjects", 1)?;
    let first = vm.find_method(a, "UnityEngine.Transform", "SetAsFirstSibling", 0)?;
    let result = vm
        .invoke(array.clone(), std::slice::from_ref(&scene))?
        .unwrap();
    assert_eq!(vm.array_values(&result)?, vec![p.clone(), o.clone()]);
    vm.invoke(first, &[t])?;
    let mut ty = vm.builtin("System.Collections.Generic.List`1");
    ty.generic_args = vec![vm.find_type(a, "UnityEngine.GameObject")?].into();
    let out = vm.new_list(&ty, vec![c.clone(), c.clone(), c.clone()])?;
    let _root = vm.root(out)?;
    let backing = vm.list_backing(out)?.0;
    vm.invoke(list.clone(), &[scene.clone(), Value::Object(out)])?;
    assert_eq!(vm.list_backing(out)?, (backing, 2));
    let expected = vec![o.clone(), p.clone()];
    assert_eq!(vm.list_values(out)?, expected);
    assert_eq!(vm.array_values(&Value::Object(backing))?[2], Value::Null);

    // Reject a duplicate or wrong output element before publishing anything.
    e.world()?.roots_mut(id).unwrap().push(parent);
    assert!(fill_roots(&e, &mut vm, id, &Value::Object(out)).is_err());
    assert_eq!(vm.list_values(out)?, expected);
    e.world()?.roots_mut(id).unwrap().pop();
    ty.generic_args = vec![vm.builtin("System.Object")].into();
    let wrong = vm.new_list(&ty, vec![c.clone()])?;
    assert!(fill_roots(&e, &mut vm, id, &Value::Object(wrong)).is_err());
    assert_eq!(vm.list_values(wrong)?, vec![c]);

    let persist = vm.find_method(a, "UnityEngine.Object", "DontDestroyOnLoad", 1)?;
    vm.invoke(persist, std::slice::from_ref(&p))?;
    let permanent = scenes::scene_value(&e, &mut vm, PERSISTENT_SCENE)?;
    let kept = vm.invoke(array.clone(), &[permanent])?.unwrap();
    assert_eq!(vm.array_values(&kept)?, vec![p]);
    let rest = vm.invoke(array, &[scene.clone()])?.unwrap();
    assert_eq!(vm.array_values(&rest)?, vec![o]);
    e.world()?.scenes.clear();
    assert!(vm.invoke(list, &[scene, Value::Object(out)]).is_err());
    assert!(vm.list_values(out)?.is_empty());
    Ok(())
}

#[test]
fn live_queries_use_scene_order_not_build_settings_order() -> anyhow::Result<()> {
    let mut e = session::empty_engine("", [320, 180]);
    let paths = [
        "Assets/Alpha/Room.unity",
        "Assets/Beta/Room.unity",
        "Assets/Area/Room.unity",
    ];
    std::sync::Arc::get_mut(&mut e).unwrap().build_scenes = paths.map(str::to_owned).into();
    let (first, second, duplicate, dynamic) = {
        let mut w = e.world()?;
        let first = w.new_scene("Room", paths[1], 1);
        let second = w.new_scene("Room", paths[0], 0);
        let duplicate = w.new_scene("Room", paths[1], 1);
        let dynamic = w.new_scene("Temporary", "", -1);
        for scene in &mut w.scenes {
            scene.loaded = true;
        }
        (first, second, duplicate, dynamic)
    };
    assert_eq!(find(&e, "room", -1)?, Some(first));
    assert_eq!(find(&e, "assets/alpha/room", -1)?, Some(second));
    assert_eq!(find(&e, "Alpha/Room", -1)?, Some(second));
    assert_eq!(find(&e, "Temporary", 0)?, Some(dynamic));
    assert_eq!(find(&e, "", -1)?, None);
    assert_eq!(find(&e, "", 1)?, Some(first));
    assert_eq!(find(&e, "", 2)?, None);
    assert_eq!(find(&e, "Area/Room", 0)?, None);
    assert_eq!(
        scenes::SceneSource::named(&e, "Area/Room")?,
        Some(scenes::SceneSource::Build(2))
    );
    e.world()?.scenes.retain(|s| s.handle != first);
    assert_eq!(find(&e, "Room", -1)?, Some(second));
    assert_eq!(find(&e, "", 1)?, Some(duplicate));
    assert_eq!(find(&e, "Beta/Room", -1)?, Some(duplicate));
    Ok(())
}

#[test]
fn unloading_repeated_instances_skips_pending_and_already_queued_handles() -> anyhow::Result<()> {
    let e = session::empty_engine("", [320, 180]);
    let path = "Assets/Area/Field.unity";
    let (pending, first, second, last) = {
        let mut w = e.world()?;
        let pending = w.new_scene("Field", path, 2);
        let first = w.new_scene("Field", path, 2);
        let second = w.new_scene("Field", path, 2);
        let last = w.new_scene("Field", path, 2);
        for id in [first, second, last] {
            w.scene_mut(id).unwrap().loaded = true;
        }
        w.active_scene = last;
        (pending, first, second, last)
    };
    assert_eq!(unload_target(&e, "Field", -1)?, Some(first));
    scenes::enqueue_unload(&e, first, 1)?;
    assert_eq!(find(&e, "", 2)?, Some(pending));
    assert!(!scenes::unload_ready(&e, first)?);
    assert!(!scenes::unload_ready(&e, pending)?);
    for name in ["Field", path, "Area/Field", "Assets/Area/Field"] {
        assert_eq!(unload_target(&e, name, -1)?, Some(second));
    }
    assert_eq!(unload_target(&e, "", 2)?, Some(second));
    scenes::during_immediate_unload(&e, second, || {
        assert_eq!(unload_target(&e, "", 2)?, Some(last));
        assert!(!scenes::unload_ready(&e, last)?);
        Ok(())
    })?;
    assert_eq!(unload_target(&e, "Field", -1)?, Some(second));
    assert!(scenes::unload_ready(&e, second)?);
    Ok(())
}

#[test]
fn failed_single_load_replaces_only_a_removed_active_handle() -> anyhow::Result<()> {
    let e = session::empty_engine("", [320, 180]);
    let (pending, queued, first, selected) = {
        let mut w = e.world()?;
        let old = w.new_scene("Old", "", -1);
        let queued = w.new_scene("Queued", "", -1);
        let first = w.new_scene("First", "", -1);
        let selected = w.new_scene("Selected", "", -1);
        let pending = w.new_scene("Load", "", -1);
        for id in [queued, first, selected] {
            w.scene_mut(id).unwrap().loaded = true;
        }
        w.active_scene = old;
        w.scenes.retain(|s| s.handle != old);
        (pending, queued, first, selected)
    };
    scenes::enqueue_unload(&e, queued, 1)?;
    scenes::activation::failed_load(&e, pending)?;
    assert_eq!(e.world()?.active_scene, first);
    assert!(e.world()?.scene(pending).is_none());
    e.world()?.active_scene = selected;
    scenes::activation::failed_load(&e, first)?;
    assert_eq!(e.world()?.active_scene, selected);
    assert!(e.world()?.scene(first).is_some());
    Ok(())
}

#[test]
fn single_replacement_blocks_recursive_unload_without_changing_public_loaded_state()
-> anyhow::Result<()> {
    let e = session::empty_engine("", [320, 180]);
    let (first, second, third) = {
        let mut w = e.world()?;
        let first = w.new_scene("Field", "Assets/Field.unity", 1);
        let second = w.new_scene("Field", "Assets/Field.unity", 1);
        let third = w.new_scene("Base", "Assets/Base.unity", 0);
        for scene in &mut w.scenes {
            scene.loaded = true;
        }
        w.active_scene = first;
        (first, second, third)
    };
    let result = scenes::retirement::during(&e, first, || {
        assert_eq!(scenes::scene_loading_state(&e, first)?, 2);
        assert!(!scenes::unload_ready(&e, first)?);
        assert_eq!(unload_target(&e, "Field", -1)?, Some(second));
        assert!(scenes::modern_mono_move::merge(&e, second, first).is_err());
        assert!(scenes::modern_mono_move::merge(&e, first, third).is_err());
        scenes::retirement::during(&e, first, || panic!("recursive destruction"))?;
        e.world()?.scene_mut(first).unwrap().loaded = false;
        Err(host("callback failed"))
    });
    assert!(result.is_err());
    assert!(scenes::unload_ready(&e, first)?);
    assert_eq!(unload_target(&e, "", 1)?, Some(first));
    assert_eq!(e.world()?.scenes.len(), 3);
    assert!(e.scene_requests.lock().unwrap().is_empty());
    e.world()?.scenes.retain(|s| s.handle != second);
    scenes::retirement::during(&e, second, || panic!("removed scene notified twice"))?;
    Ok(())
}

#[test]
#[ignore = "requires original Mono framework with GameObject and DontDestroyOnLoad"]
fn destruction_rechecks_live_roots_after_persistent_and_additive_transfers() -> anyhow::Result<()> {
    let (mut vm, module, e) = framework()?;
    let persist = vm.find_method(module, "UnityEngine.Object", "DontDestroyOnLoad", 1)?;
    let (source, destination) = {
        let mut w = e.world()?;
        let source = w.new_scene("Field", "Assets/Field.unity", 1);
        let destination = w.new_scene("Field", "Assets/Field.unity", 1);
        w.scene_mut(source).unwrap().loaded = true;
        w.scene_mut(destination).unwrap().loaded = true;
        w.active_scene = source;
        (source, destination)
    };
    let first = create_game_object(&e, &mut vm, None, "First", false)?;
    let kept = create_game_object(&e, &mut vm, None, "Persistent", false)?;
    let child = create_game_object(&e, &mut vm, None, "Child", false)?;
    let moved = create_game_object(&e, &mut vm, None, "Moved", false)?;
    let tail = create_game_object(&e, &mut vm, None, "Tail", false)?;
    let kept_wrapper = {
        let mut w = e.world()?;
        let pt = w.transform_of(kept)?;
        let ct = w.transform_of(child)?;
        w.set_parent(ct, Some(pt), false)?;
        w.wrapper(kept)?
    };
    let mut visited = Vec::new();
    let mut created = None;
    scenes::retirement::during(&e, source, || {
        scenes::retirement::destroy_roots(&e, source, |id| {
            visited.push(id);
            if id == first {
                vm.invoke(persist.clone(), std::slice::from_ref(&kept_wrapper))?;
                scenes::modern_mono_move::transfer(&e, moved, destination)?;
                assert!(scenes::modern_mono_move::transfer(&e, moved, source).is_err());
                created = Some(create_game_object(&e, &mut vm, None, "Late", false)?);
            }
            scenes::lifecycle::destroy_now(&e, &mut vm, id)
        })
    })?;
    assert_eq!(visited, [first, tail, created.unwrap()]);
    let w = e.world()?;
    assert!(w.roots(source).is_empty());
    assert_eq!(w.roots(destination), vec![moved]);
    assert_eq!(w.persistent_roots, vec![kept]);
    assert_eq!(w.go(child)?.scene, PERSISTENT_SCENE);
    assert_eq!(w.hierarchy(kept), vec![kept, child]);
    assert_eq!(w.id(&kept_wrapper)?, kept);
    drop(w);
    scenes::lifecycle::destroy_now(&e, &mut vm, kept)?;
    let w = e.world()?;
    assert!(w.persistent_roots.is_empty());
    assert!(w.obj(child).is_err());
    assert!(w.try_id(&kept_wrapper).is_none());
    assert_eq!(w.roots(destination), vec![moved]);
    Ok(())
}

#[test]
#[ignore = "requires original Mono framework with managed SceneManager notifications"]
fn scene_loaded_switching_away_and_back_consumes_the_load_activation() -> anyhow::Result<()> {
    use crysirror_dotnet::clr::runtime::MethodKey;
    use std::sync::{Arc, Mutex};
    const OWNER: &str = "UnityEngine.SceneManagement.SceneManager";
    let (mut vm, module, e) = framework()?;
    let set_active = vm.find_method(module, OWNER, "SetActiveScene", 1)?;
    let (old, loaded, other) = {
        let mut w = e.world()?;
        let old = w.new_scene("Base", "", -1);
        let loaded = w.new_scene("Field", "Assets/Field.unity", 1);
        let other = w.new_scene("Field", "Assets/Field.unity", 1);
        w.scene_mut(old).unwrap().loaded = true;
        w.scene_mut(other).unwrap().loaded = true;
        w.active_scene = old;
        (old, loaded, other)
    };
    let events = Arc::new(Mutex::new(Vec::new()));
    let changes = events.clone();
    let engine = e.clone();
    vm.bind(
        MethodKey::new(OWNER, "Internal_ActiveSceneChanged", &[SCENE, SCENE], true),
        move |vm, args| {
            let old = scenes::handle_arg(&engine, vm, &args[0])?;
            let new = scenes::handle_arg(&engine, vm, &args[1])?;
            assert_eq!(engine.world()?.active_scene, new);
            changes.lock().unwrap().push((old, new));
            Ok(None)
        },
    );
    let engine = e.clone();
    vm.bind(
        MethodKey::new(
            OWNER,
            "Internal_SceneLoaded",
            &[SCENE, "UnityEngine.SceneManagement.LoadSceneMode"],
            true,
        ),
        move |vm, args| {
            let scene = scenes::scene_value(&engine, vm, other)?;
            vm.invoke(set_active.clone(), &[scene])?;
            vm.invoke(set_active.clone(), &args[..1])?;
            Ok(None)
        },
    );
    scenes::activation::begin(&e, loaded, true)?;
    e.world()?.scene_mut(loaded).unwrap().loaded = true;
    let scene = scenes::scene_value(&e, &mut vm, loaded)?;
    scenes::invoke_scene_event(
        &e,
        &mut vm,
        "Internal_SceneLoaded",
        vec![scene, Value::I32(0)],
    )?;
    scenes::activation::notify(&e, &mut vm, loaded)?;
    assert_eq!(*events.lock().unwrap(), [(loaded, other), (other, loaded)]);
    scenes::activation::begin(&e, old, true)?;
    scenes::activation::notify(&e, &mut vm, old)?;
    scenes::activation::notify(&e, &mut vm, old)?;
    assert_eq!(
        *events.lock().unwrap(),
        [(loaded, other), (other, loaded), (loaded, old)]
    );
    scenes::activation::begin(&e, loaded, true)?;
    scenes::modern_mono_move::merge(&e, loaded, other)?;
    assert!(!scenes::activation::live(&e, loaded)?);
    scenes::activation::notify(&e, &mut vm, loaded)?;
    assert_eq!(events.lock().unwrap().len(), 3);
    Ok(())
}

#[test]
#[ignore = "requires original Mono framework with UnloadSceneAsync and managed scene events"]
fn repeated_unloads_keep_objects_distinct_and_respect_reentrant_activation() -> anyhow::Result<()> {
    use crysirror_dotnet::clr::runtime::MethodKey;
    use std::sync::{Arc, Mutex};
    const OWNER: &str = "UnityEngine.SceneManagement.SceneManager";
    let (mut vm, module, e) = framework()?;
    let manager = vm.find_type(module, OWNER)?;
    let string = vm.builtin("System.String");
    let int = vm.builtin("System.Int32");
    let name = vm.find_method_by_signature(&manager, "UnloadSceneAsync", &[string])?;
    let index = vm.find_method_by_signature(&manager, "UnloadSceneAsync", &[int])?;
    let activate = vm.find_method(module, OWNER, "SetActiveScene", 1)?;
    let path = "Assets/Area/Field.unity";
    let (first, second, spare, selected) = {
        let mut w = e.world()?;
        let first = w.new_scene("Field", path, 1);
        let second = w.new_scene("Field", path, 1);
        let spare = w.new_scene("Spare", "", -1);
        let selected = w.new_scene("Selected", "", -1);
        for scene in &mut w.scenes {
            scene.loaded = true;
        }
        w.active_scene = first;
        (first, second, spare, selected)
    };
    let a = create_game_object(&e, &mut vm, None, "Root", false)?;
    let b = create_game_object(&e, &mut vm, None, "Root", false)?;
    scenes::modern_mono_move::transfer(&e, b, second)?;
    let survivor = create_game_object(&e, &mut vm, None, "Root", false)?;
    scenes::modern_mono_move::transfer(&e, survivor, spare)?;
    let events = Arc::new(Mutex::new(Vec::new()));
    let engine = e.clone();
    let changes = events.clone();
    vm.bind(
        MethodKey::new(OWNER, "Internal_ActiveSceneChanged", &[SCENE, SCENE], true),
        move |vm, args| {
            let old = scenes::handle_arg(&engine, vm, &args[0])?;
            let new = scenes::handle_arg(&engine, vm, &args[1])?;
            assert_eq!(engine.world()?.active_scene, new);
            changes.lock().unwrap().push((old, Some(new)));
            Ok(None)
        },
    );
    let engine = e.clone();
    let unloads = events.clone();
    let late = Arc::new(Mutex::new(None));
    let created = late.clone();
    vm.bind(
        MethodKey::new(OWNER, "Internal_SceneUnloaded", &[SCENE], true),
        move |vm, args| {
            let handle = scenes::handle_arg(&engine, vm, &args[0])?;
            unloads.lock().unwrap().push((handle, None));
            assert_eq!(root_count(&engine, handle)?, 0);
            if handle == first {
                assert!(engine.world()?.obj(a).is_err());
                assert_eq!(engine.world()?.roots(second), vec![b]);
                let root = create_game_object(&engine, vm, None, "Late", false)?;
                *created.lock().unwrap() = Some(root);
                let scene = scenes::scene_value(&engine, vm, selected)?;
                assert_eq!(vm.invoke(activate.clone(), &[scene])?, Some(Value::I32(1)));
            }
            Ok(None)
        },
    );
    let query = Value::Object(vm.string(path)?);
    let op_a = vm.invoke(name, &[query])?.unwrap();
    let op_b = vm.invoke(index, &[Value::I32(1)])?.unwrap();
    let _root_a = vm.root(op_a.as_object()?)?;
    let _root_b = vm.root(op_b.as_object()?)?;
    let id_a = scenes::op_id(&e, &mut vm, &op_a)?;
    let id_b = scenes::op_id(&e, &mut vm, &op_b)?;
    assert_ne!(id_a, id_b);
    assert_eq!(scenes::scene_loading_state(&e, first)?, 3);
    assert_eq!(scenes::scene_loading_state(&e, second)?, 3);
    scenes::process_requests(&e, &mut vm)?;
    assert_eq!(
        *events.lock().unwrap(),
        [(first, None), (first, Some(selected)), (second, None)]
    );
    assert!(e.with_op(id_a, |op| op.done)? && e.with_op(id_b, |op| op.done)?);
    assert!(find(&e, path, -1)?.is_none());
    let w = e.world()?;
    assert!(w.obj(a).is_err() && w.obj(b).is_err());
    assert!(w.obj(late.lock().unwrap().unwrap()).is_err());
    assert_eq!(w.active_scene, selected);
    assert_eq!(w.roots(spare), vec![survivor]);
    Ok(())
}

#[test]
#[ignore = "requires original Mono framework with ManagedSpanWrapper scene lookup leaves"]
fn typed_scene_lookup_validates_utf16_storage_and_keeps_failed_outputs_unchanged()
-> anyhow::Result<()> {
    use crate::native::bind::{extras::put_fields, managed_utf16};
    use crysirror_dotnet::clr::value::ManagedByRef;
    let (mut vm, module, e) = framework()?;
    let manager = "UnityEngine.SceneManagement.SceneManager";
    let path = vm.find_method(module, manager, "GetSceneByPath_Injected", 2)?;
    let name = vm.find_method(module, manager, "GetSceneByName_Injected", 2)?;
    let scene = vm.find_type(module, SCENE)?;
    let span = vm.find_type(module, managed_utf16::SPAN)?;
    let key = "Assets/世界/Field.unity";
    let loaded = {
        let mut w = e.world()?;
        let id = w.new_scene("Field", key, 4);
        w.scene_mut(id).unwrap().loaded = true;
        id
    };
    let bytes: Vec<u8> = key.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let units = i32::try_from(bytes.len() / 2)?;
    let address = vm.allocate_domain_storage(bytes.len(), 2)?;
    vm.write_native(address, &bytes)?;
    let blank = vm.default_value(&span)?;
    let input = vm.new_array(span, vec![blank])?;
    let _input = vm.root(input)?;
    let blank = vm.default_value(&scene)?;
    let result = vm.new_array(scene.clone(), vec![blank])?;
    let _result = vm.root(result)?;
    let arg = Value::ByRef(ManagedByRef::ArrayElement {
        array: input,
        index: 0,
    });
    let out = ManagedByRef::ArrayElement {
        array: result,
        index: 0,
    };
    let args = [arg.clone(), Value::ByRef(out.clone())];
    let fill = |vm: &mut Runtime, begin: usize, length: i32| {
        put_fields(
            vm,
            &arg,
            &[
                ("begin", Value::NativeInt(begin as isize)),
                ("length", Value::I32(length)),
            ],
        )
    };
    let handle = |vm: &Runtime| scenes::handle::scene_id(vm, &scene, &vm.read_byref(&out)?);
    fill(&mut vm, address, units)?;
    vm.invoke(path.clone(), &args)?;
    assert_eq!(handle(&vm)?, loaded);
    for (begin, length) in [(address, -1), (address, units + 1), (1, 1), (address, 0)] {
        fill(&mut vm, begin, length)?;
        assert!(vm.invoke(path.clone(), &args).is_err());
        assert_eq!(handle(&vm)?, loaded);
    }
    fill(&mut vm, address + bytes.len() - "Field.unity".len() * 2, 5)?;
    vm.invoke(path.clone(), &args)?;
    assert_eq!(handle(&vm)?, 0);
    vm.invoke(name, &args)?;
    assert_eq!(handle(&vm)?, loaded);
    e.world()?.scenes.clear();
    fill(&mut vm, address, units)?;
    vm.invoke(path.clone(), &args)?;
    assert_eq!(handle(&vm)?, 0);
    for begin in [0, 1] {
        fill(&mut vm, begin, 0)?;
        vm.invoke(path.clone(), &args)?;
        assert_eq!(handle(&vm)?, 0);
    }
    Ok(())
}

#[test]
#[ignore = "requires an original Mono framework declaring SceneUtility and GetSceneByBuildIndex"]
fn original_queries_distinguish_live_instances_from_the_build_list() -> anyhow::Result<()> {
    let (mut vm, a, e) = framework()?;
    let utility = "UnityEngine.SceneManagement.SceneUtility";
    let manager = "UnityEngine.SceneManagement.SceneManager";
    let paths = ["Assets/One/Area.unity", "Assets/Two/Area.unity"];
    crate::scene_utility::install(&mut vm, paths.map(str::to_owned).into());
    let scene_type = vm.find_type(a, SCENE)?;
    let loaded = {
        let mut w = e.world()?;
        let id = w.new_scene("Area", paths[1], 1);
        w.scene_mut(id).unwrap().loaded = true;
        id
    };
    let path = vm
        .invoke_static(a, utility, "GetScenePathByBuildIndex", &[Value::I32(1)])?
        .unwrap();
    let _path = vm.root(path.as_object()?)?;
    assert_eq!(
        vm.string_value(&path)?,
        paths[1].encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(
        vm.invoke_static(
            a,
            utility,
            "GetBuildIndexByScenePath",
            std::slice::from_ref(&path)
        )?,
        Some(Value::I32(1))
    );
    let stem = Value::Object(vm.string("Area")?);
    let _stem = vm.root(stem.as_object()?)?;
    assert_eq!(
        vm.invoke_static(
            a,
            utility,
            "GetBuildIndexByScenePath",
            std::slice::from_ref(&stem)
        )?,
        Some(Value::I32(0))
    );
    let relative = Value::Object(vm.string("Two/Area")?);
    let _relative = vm.root(relative.as_object()?)?;
    for (method, arg, expected) in [
        ("GetSceneByBuildIndex", Value::I32(-1), 0),
        ("GetSceneByBuildIndex", Value::I32(0), 0),
        ("GetSceneByBuildIndex", Value::I32(1), loaded),
        ("GetSceneByPath", stem.clone(), 0),
        ("GetSceneByPath", path, loaded),
        ("GetSceneByName", stem, loaded),
        ("GetSceneByName", relative, loaded),
    ] {
        let result = vm.invoke_static(a, manager, method, &[arg])?.unwrap();
        assert_eq!(
            scenes::handle::scene_id(&vm, &scene_type, &result)?,
            expected
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires original monolithic Mono framework with boolean UnloadLevel or UnloadSceneNameIndexInternal"]
fn original_boolean_unload_replaces_the_active_level_without_allocating_an_operation()
-> anyhow::Result<()> {
    let (mut vm, a, e) = framework()?;
    let (owner, method) = if vm
        .find_method(a, "UnityEngine.Application", "UnloadLevel", 2)
        .is_ok()
    {
        assert!(scenes::legacy_application::historical_level_messages(
            &e, &vm
        ));
        ("UnityEngine.Application", "UnloadLevel")
    } else {
        let manager = "UnityEngine.SceneManagement.SceneManager";
        vm.find_method(a, manager, "UnloadSceneNameIndexInternal", 2)?;
        assert!(!scenes::legacy_application::historical_level_messages(
            &e, &vm
        ));
        (manager, "UnloadScene")
    };
    let owner = vm.find_type(a, owner)?;
    let int = vm.builtin("System.Int32");
    let string = vm.builtin("System.String");
    let number = vm.find_method_by_signature(&owner, method, &[int])?;
    let named = vm.find_method_by_signature(&owner, method, &[string])?;
    let (first, second, third) = {
        let mut w = e.world()?;
        let first = w.new_scene("One", "Assets/One.unity", 0);
        let second = w.new_scene("Two", "Assets/Two.unity", 1);
        let third = w.new_scene("Three", "Assets/Three.unity", 2);
        for scene in &mut w.scenes {
            scene.loaded = true;
        }
        w.active_scene = first;
        (first, second, third)
    };
    assert_eq!(
        vm.invoke(number.clone(), &[Value::I32(0)])?,
        Some(Value::I32(1))
    );
    assert!(e.world()?.scene(first).is_none());
    assert_eq!(e.world()?.active_scene, second);
    let path = Value::Object(vm.string("Assets/Two.unity")?);
    assert_eq!(vm.invoke(named, &[path])?, Some(Value::I32(1)));
    assert_eq!(e.world()?.active_scene, third);
    assert_eq!(vm.invoke(number, &[Value::I32(2)])?, Some(Value::I32(0)));
    assert!(e.scene_requests.lock().unwrap().is_empty());
    assert_eq!(e.ops.lock().unwrap().1, 0);
    Ok(())
}

#[test]
#[ignore = "requires original Mono framework with synchronous UnloadScene(Scene)"]
fn original_scene_value_unload_returns_a_boolean_without_a_discarded_async_wrapper()
-> anyhow::Result<()> {
    let (mut vm, a, e) = framework()?;
    let manager = vm.find_type(a, "UnityEngine.SceneManagement.SceneManager")?;
    let ty = vm.find_type(a, SCENE)?;
    let call = vm.find_method_by_signature(&manager, "UnloadScene", &[ty])?;
    let (first, second) = {
        let mut w = e.world()?;
        let first = w.new_scene("One", "", -1);
        let second = w.new_scene("Two", "", -1);
        w.scene_mut(first).unwrap().loaded = true;
        w.scene_mut(second).unwrap().loaded = true;
        w.active_scene = first;
        (first, second)
    };
    let scene = scenes::scene_value(&e, &mut vm, second)?;
    assert_eq!(
        vm.invoke(call.clone(), std::slice::from_ref(&scene))?,
        Some(Value::I32(1))
    );
    assert_eq!(vm.invoke(call, &[scene])?, Some(Value::I32(0)));
    assert_eq!(e.world()?.active_scene, first);
    assert!(e.world()?.scene(second).is_none());
    assert_eq!(e.ops.lock().unwrap().1, 0);
    assert!(e.scene_requests.lock().unwrap().is_empty());
    Ok(())
}
