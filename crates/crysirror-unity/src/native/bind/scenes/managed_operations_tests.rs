// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{
    bind::{
        core::create_game_object,
        scenes::{self, SceneAction, SceneSource},
    },
    session,
};
use crysirror_dotnet::clr::value::ManagedByRef;
use std::sync::Arc;

#[test]
fn unload_validates_the_output_and_options_before_scheduling() -> anyhow::Result<()> {
    let e = session::empty_engine("", [320, 180]);
    let mut vm = Runtime::with_game_config(Default::default());
    scenes::install(&mut vm, &e, None);
    let unload = vm.named_callback(MANAGER, UNLOAD, 5, true).unwrap();
    let target = {
        let mut w = e.world()?;
        let first = w.new_scene("Root", "", -1);
        let second = w.new_scene("Layer", "Assets/Layer.unity", 2);
        w.scene_mut(first).unwrap().loaded = true;
        w.scene_mut(second).unwrap().loaded = true;
        w.active_scene = first;
        second
    };
    let boolean = vm.builtin("System.Boolean");
    let array = vm.new_array(boolean, vec![Value::I32(1)])?;
    let _root = vm.root(array)?;
    let success = ManagedByRef::ArrayElement { array, index: 0 };
    let mut args = [
        Value::Object(vm.string("")?),
        Value::I32(2),
        Value::I32(0),
        Value::I32(1),
        Value::ByRef(success.clone()),
    ];
    assert!(unload(&mut vm, &args).is_err());
    args[3] = Value::I32(0);
    args[4] = Value::ByRef(ManagedByRef::ArrayElement { array, index: 1 });
    assert!(unload(&mut vm, &args).is_err());
    args[4] = Value::ByRef(success.clone());
    args[1] = Value::I32(-1);
    assert_eq!(unload(&mut vm, &args)?, Some(Value::Null));
    assert_eq!(vm.read_byref(&success)?, Value::I32(0));
    assert_eq!(scenes::scene_loading_state(&e, target)?, 2);
    assert!(e.scene_requests.lock().unwrap().is_empty());
    assert!(e.ops.lock().unwrap().0.is_empty());
    Ok(())
}

fn framework() -> anyhow::Result<(Runtime, usize, Shared)> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let a = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let mut e = session::empty_engine(&version, [320, 180]);
    Arc::get_mut(&mut e).unwrap().build_scenes =
        vec!["Assets/Root.unity".into(), "Assets/Layer.unity".into()];
    crate::native::bind::install(&mut vm, &e);
    Ok((vm, a, e))
}

#[test]
#[ignore = "requires the original Mono CoreModule with managed SceneManagerAPIInternal operations"]
fn managed_scene_api_selects_queues_and_completes_through_original_il() -> anyhow::Result<()> {
    let (mut vm, a, e) = framework()?;
    let manager = vm.find_type(a, MANAGER)?;
    let params = vm.find_type(a, PARAMETERS)?;
    let string = vm.builtin("System.String");
    let int = vm.builtin("System.Int32");
    let unload = vm.find_method_by_signature(&manager, "UnloadSceneAsync", &[string])?;
    let unload_now = vm.find_method_by_signature(&manager, "UnloadScene", &[int.clone()])?;
    let load = vm.find_method_by_signature(&manager, "LoadSceneAsync", &[int, params.clone()])?;
    let (first, next) = {
        let mut w = e.world()?;
        let first = w.new_scene("Root", "Assets/Root.unity", 0);
        let next = w.new_scene("Layer", "Assets/Layer.unity", 1);
        w.scene_mut(first).unwrap().loaded = true;
        w.scene_mut(next).unwrap().loaded = true;
        w.active_scene = next;
        (first, next)
    };
    let removed = create_game_object(&e, &mut vm, None, "Child", false)?;
    let name = Value::Object(vm.string("layer")?);
    let op = vm
        .invoke(unload.clone(), std::slice::from_ref(&name))?
        .unwrap();
    let _root = vm.root(op.as_object()?)?;
    let id = scenes::op_id(&e, &mut vm, &op)?;
    assert_eq!(scenes::scene_loading_state(&e, next)?, 3);
    assert!(e.world()?.obj(removed).is_ok());
    assert!(e.with_op(id, |o| !o.done && o.wrapper.is_some())?);
    assert_eq!(vm.invoke(unload, &[name])?, Some(Value::Null));
    scenes::process_requests(&e, &mut vm)?;
    assert!(e.with_op(id, |o| o.done && o.wrapper.is_none())?);
    let done = vm.find_method(a, "UnityEngine.AsyncOperation", "get_isDone", 0)?;
    assert_eq!(
        vm.invoke(done.clone(), std::slice::from_ref(&op))?,
        Some(Value::I32(1))
    );
    let operation = vm.find_type(a, "UnityEngine.AsyncOperation")?;
    let unrelated = vm.new_object(&operation)?;
    let _keep = vm.root(unrelated)?;
    vm.set_field(unrelated, "m_Ptr", Value::NativeInt(id))?;
    assert!(vm.invoke(done, &[Value::Object(unrelated)]).is_err());
    vm.set_field(unrelated, "m_Ptr", Value::NativeInt(0))?;
    assert_eq!(e.world()?.active_scene, first);
    assert!(e.world()?.scene(next).is_none());
    assert!(e.world()?.obj(removed).is_err());
    assert_eq!(
        vm.invoke(unload_now.clone(), &[Value::I32(0)])?,
        Some(Value::I32(0))
    );
    let replacement = {
        let mut w = e.world()?;
        let scene = w.new_scene("Layer", "Assets/Layer.unity", 1);
        w.scene_mut(scene).unwrap().loaded = true;
        scene
    };
    assert_eq!(
        vm.invoke(unload_now, &[Value::I32(1)])?,
        Some(Value::I32(1))
    );
    assert!(e.world()?.scene(replacement).is_none());
    assert!(e.scene_requests.lock().unwrap().is_empty());

    let flags = vm.default_value(&params)?;
    let array = vm.new_array(params, vec![flags])?;
    let _array = vm.root(array)?;
    let slot = ManagedByRef::ArrayElement { array, index: 0 };
    for (mode, physics) in [(2, 0), (1, 1), (1, 0)] {
        crate::native::bind::extras::put_fields(
            &mut vm,
            &Value::ByRef(slot.clone()),
            &[
                ("m_LoadSceneMode", Value::I32(mode)),
                ("m_LocalPhysicsMode", Value::I32(physics)),
            ],
        )?;
        let value = vm.read_byref(&slot)?;
        let result = vm.invoke(load.clone(), &[Value::I32(1), value]);
        if mode != 1 || physics != 0 {
            assert!(result.is_err());
            assert!(e.scene_requests.lock().unwrap().is_empty());
            assert_eq!(e.world()?.scenes.len(), 1);
            continue;
        }
        let op = result?.unwrap();
        let id = scenes::op_id(&e, &mut vm, &op)?;
        let request = e.scene_requests.lock().unwrap().front().cloned().unwrap();
        assert_eq!(request.op, Some(id));
        assert!(!request.must_complete_next_frame);
        let SceneAction::Load {
            source: SceneSource::Build(1),
            additive: true,
            handle,
        } = request.action
        else {
            panic!("wrong queued scene operation")
        };
        assert_eq!(scenes::scene_loading_state(&e, handle)?, 1);
        assert_eq!(e.world()?.active_scene, first);
        // The fixture has build settings but no scene files. A decode failure
        // must retire both the unpublished scene and its operation.
        assert!(scenes::process_requests(&e, &mut vm).is_err());
        assert!(e.scene_requests.lock().unwrap().is_empty());
        assert!(e.world()?.scene(handle).is_none());
        assert!(e.with_op(id, |_| ()).is_err());
        assert_eq!(e.world()?.active_scene, first);
    }
    Ok(())
}

#[test]
fn sub_scene_flag_belongs_to_one_world_and_one_live_handle() -> anyhow::Result<()> {
    let make_world = || -> anyhow::Result<_> {
        let e = session::empty_engine("", [320, 180]);
        let mut vm = Runtime::with_game_config(Default::default());
        scenes::install(&mut vm, &e, None);
        let id = e.world()?.new_scene("Root", "", -1);
        let get = vm
            .named_callback(scenes::handle::SCENE, "IsSubScene", 1, true)
            .unwrap();
        let set = vm
            .named_callback(scenes::handle::SCENE, "SetIsSubScene", 2, true)
            .unwrap();
        Ok((vm, e, id, get, set))
    };
    let (mut vm, e, id, get, set) = make_world()?;
    let (mut other, _other_e, other_id, other_get, _) = make_world()?;
    assert_eq!(id, other_id);
    let arg = Value::I32(id);
    set(&mut vm, &[arg.clone(), Value::I32(1)])?;
    assert_eq!(
        get(&mut vm, std::slice::from_ref(&arg))?,
        Some(Value::I32(1))
    );
    assert_eq!(
        other_get(&mut other, std::slice::from_ref(&arg))?,
        Some(Value::I32(0))
    );
    e.world()?.scenes.clear();
    assert_eq!(
        get(&mut vm, std::slice::from_ref(&arg))?,
        Some(Value::I32(0))
    );
    assert!(set(&mut vm, &[arg, Value::I32(1)]).is_err());
    Ok(())
}

#[test]
#[ignore = "requires the original Mono CoreModule with GameObject and Scene move parameters"]
fn managed_move_preserves_hierarchy_and_rejects_invalid_targets_before_mutation()
-> anyhow::Result<()> {
    let (mut vm, a, e) = framework()?;
    let call = vm.find_method(a, MANAGER, "MoveGameObjectToScene", 2)?;
    let (src, dst, pending) = {
        let mut w = e.world()?;
        let src = w.new_scene("Source", "", -1);
        let dst = w.new_scene("Destination", "", -1);
        let pending = w.new_scene("Pending", "", -1);
        w.scene_mut(src).unwrap().loaded = true;
        w.scene_mut(dst).unwrap().loaded = true;
        w.active_scene = src;
        (src, dst, pending)
    };
    let parent = create_game_object(&e, &mut vm, None, "Parent", false)?;
    let child = create_game_object(&e, &mut vm, None, "Child", false)?;
    let other = create_game_object(&e, &mut vm, None, "Sibling", false)?;
    let (pt, ct) = {
        let mut w = e.world()?;
        let pt = w.transform_of(parent)?;
        let ct = w.transform_of(child)?;
        w.set_parent(ct, Some(pt), false)?;
        (pt, ct)
    };
    let mut transfer = |go, handle| {
        let wrapper = e.world()?.wrapper(go)?;
        let scene = scenes::scene_value(&e, &mut vm, handle)?;
        vm.invoke(call.clone(), &[wrapper, scene])
    };
    assert!(transfer(child, dst).is_err());
    assert!(transfer(parent, pending).is_err());
    assert!(transfer(parent, 0).is_err());
    transfer(parent, src)?;
    assert_eq!(e.world()?.roots(src), vec![parent, other]);
    assert!(e.world()?.roots(dst).is_empty());
    transfer(parent, dst)?;
    let w = e.world()?;
    assert_eq!(w.roots(src), vec![other]);
    assert_eq!(w.roots(dst), vec![parent]);
    assert_eq!(w.go(parent)?.scene, dst);
    assert_eq!(w.go(child)?.scene, dst);
    assert_eq!(w.tr(ct)?.parent, Some(pt));
    assert_eq!(w.active_scene, src);
    drop(w);

    let merge = vm.find_method(a, MANAGER, "MergeScenes", 2)?;
    let args = [
        scenes::scene_value(&e, &mut vm, src)?,
        scenes::scene_value(&e, &mut vm, dst)?,
    ];
    // A corrupt second root must not move the valid first one.
    e.world()?.roots_mut(src).unwrap().push(child);
    assert!(vm.invoke(merge.clone(), &args).is_err());
    assert_eq!(e.world()?.go(other)?.scene, src);
    assert_eq!(e.world()?.roots(dst), vec![parent]);
    assert_eq!(e.world()?.roots_mut(src).unwrap().pop(), Some(child));
    vm.invoke(merge, &args)?;
    let w = e.world()?;
    assert!(w.scene(src).is_none());
    assert_eq!(w.roots(dst), vec![parent, other]);
    assert_eq!(w.active_scene, dst);
    assert_eq!(w.go(other)?.scene, dst);
    assert_eq!(w.tr(ct)?.parent, Some(pt));
    Ok(())
}

#[test]
fn active_scene_replacement_respects_callback_selection_and_queued_unloads() -> anyhow::Result<()> {
    let e = session::empty_engine("", [320, 180]);
    let (removed, pending, available, selected) = {
        let mut w = e.world()?;
        let removed = w.new_scene("Removed", "", -1);
        let pending = w.new_scene("Pending", "", -1);
        let available = w.new_scene("Available", "", -1);
        let selected = w.new_scene("Selected", "", -1);
        w.scenes.retain(|s| s.handle != removed);
        for s in &mut w.scenes {
            s.loaded = true;
        }
        w.active_scene = selected;
        (removed, pending, available, selected)
    };
    scenes::enqueue_unload(&e, pending, 1)?;
    assert_eq!(scenes::activate_after_unload(&e, removed)?, None);
    assert_eq!(e.world()?.active_scene, selected);
    e.world()?.active_scene = removed;
    assert_eq!(scenes::activate_after_unload(&e, removed)?, Some(available));
    assert_eq!(e.world()?.active_scene, available);
    Ok(())
}

#[test]
#[ignore = "requires the original Mono CoreModule with managed CreateSceneParameters"]
fn create_scene_checks_physics_and_publishes_only_to_scene_storage() -> anyhow::Result<()> {
    let (mut vm, a, e) = framework()?;
    let create = vm.find_method(a, MANAGER, "CreateScene_Injected", 3)?;
    let ty = vm.find_type(a, "UnityEngine.SceneManagement.CreateSceneParameters")?;
    let params = vm.default_value(&ty)?;
    let array = vm.new_array(ty, vec![params])?;
    let _root = vm.root(array)?;
    let input = Value::ByRef(ManagedByRef::ArrayElement { array, index: 0 });
    let scene = vm.find_type(a, scenes::handle::SCENE)?;
    let blank = vm.default_value(&scene)?;
    let array = vm.new_array(scene.clone(), vec![blank])?;
    let _scene_root = vm.root(array)?;
    let out = ManagedByRef::ArrayElement { array, index: 0 };
    let name = Value::Object(vm.string("Runtime")?);
    let _name = vm.root(name.as_object()?)?;
    let mut args = [name.clone(), input.clone(), input.clone()];
    assert!(vm.invoke(create.clone(), &args).is_err());
    args[2] = Value::ByRef(out.clone());
    let set_physics = |vm: &mut Runtime, mode| {
        crate::native::bind::extras::put_fields(
            vm,
            &input,
            &[("m_LocalPhysicsMode", Value::I32(mode))],
        )
    };
    set_physics(&mut vm, 1)?;
    assert!(vm.invoke(create.clone(), &args).is_err());
    assert!(e.world()?.scenes.is_empty());
    set_physics(&mut vm, 0)?;
    vm.invoke(create.clone(), &args)?;
    let created = vm.read_byref(&out)?;
    let handle = scenes::handle::scene_id(&vm, &scene, &created)?;
    assert!(
        e.world()?
            .scene(handle)
            .is_some_and(|s| s.loaded && s.path.is_empty())
    );
    assert!(vm.invoke(create, &args).is_err());
    assert_eq!(vm.read_byref(&out)?, created);
    assert_eq!(e.world()?.scenes.len(), 1);
    for (method, arg, expected) in [
        ("GetSceneAt", Value::I32(-1), 0),
        ("GetSceneAt", Value::I32(0), handle),
        ("GetSceneByPath", name.clone(), 0),
        ("GetSceneByName", name, handle),
    ] {
        let method = vm.find_method(a, MANAGER, method, 1)?;
        let result = vm.invoke(method, &[arg])?.unwrap();
        assert_eq!(scenes::handle::scene_id(&vm, &scene, &result)?, expected);
    }
    let saved = e.world()?.new_scene("Saved", "Assets/Saved.unity", 0);
    let rename = vm.find_method(a, scenes::handle::SCENE, "SetNameInternal", 2)?;
    let proposed = Value::Object(vm.string("Renamed")?);
    assert!(
        vm.invoke(rename.clone(), &[Value::I32(saved), proposed.clone()])
            .is_err()
    );
    vm.invoke(rename, &[Value::I32(handle), proposed])?;
    assert_eq!(e.world()?.scene(saved).unwrap().name, "Saved");
    assert_eq!(e.world()?.scene(handle).unwrap().name, "Renamed");
    Ok(())
}

#[test]
fn immediate_unload_guard_survives_nested_requests_and_cleans_up_on_error() -> anyhow::Result<()> {
    let e = session::empty_engine("", [320, 180]);
    let (first, second, third) = {
        let mut w = e.world()?;
        let first = w.new_scene("First", "", -1);
        let second = w.new_scene("Second", "", -1);
        let third = w.new_scene("Third", "", -1);
        for scene in &mut w.scenes {
            scene.loaded = true;
        }
        (first, second, third)
    };
    let result = scenes::during_immediate_unload(&e, first, || {
        assert!(!scenes::unload_ready(&e, first)?);
        assert!(scenes::unload_ready(&e, second)?);
        scenes::enqueue_unload(&e, second, 1)?;
        assert!(!scenes::unload_ready(&e, third)?);
        Err(host("unload callback failed"))
    });
    assert!(result.is_err());
    assert_eq!(scenes::scene_loading_state(&e, first)?, 2);
    assert_eq!(scenes::scene_loading_state(&e, second)?, 3);
    assert_eq!(e.scene_requests.lock().unwrap().len(), 1);
    Ok(())
}

#[test]
#[ignore = "requires the original Mono CoreModule with managed AsyncOperation"]
fn deferred_snapshot_rechecks_operations_finished_or_released_by_callbacks() -> anyhow::Result<()> {
    let (mut vm, _, e) = framework()?;
    let mut deferred = || -> R<_> {
        let (wrapper, id) =
            e.new_operation(&mut vm, "UnityEngine.AsyncOperation", Operation::default())?;
        e.defer_op(id)?;
        Ok((wrapper, id))
    };
    let (first, a) = deferred()?;
    let (_, b) = deferred()?;
    let (_, c) = deferred()?;
    let (_, d) = deferred()?;
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = calls.clone();
    let engine = e.clone();
    vm.bind(
        MethodKey::new(
            "UnityEngine.AsyncOperation",
            "InvokeCompletionEvent",
            &[],
            false,
        ),
        move |vm, args| {
            let id = scenes::op_id(&engine, vm, &args[0])?;
            log.lock().unwrap().push(id);
            assert!(engine.with_op(id, |op| op.done && op.wrapper.is_some())?);
            if id == a {
                engine.complete_op(vm, b)?;
                scenes::release_operation_handle(&engine, c)?;
            }
            Ok(None)
        },
    );
    let mut foreign = Runtime::with_game_config(Default::default());
    assert!(e.complete_op(&mut foreign, a).is_err());
    e.complete_deferred(&mut foreign)?;
    assert!(calls.lock().unwrap().is_empty());
    e.complete_deferred(&mut vm)?;
    e.complete_op(&mut vm, b)?;
    assert_eq!(*calls.lock().unwrap(), vec![a, b, d]);
    assert!(e.with_op(c, |_| ()).is_err());
    for id in [a, b, d] {
        assert!(e.with_op(id, |op| op.done
            && !op.deferred
            && op.wrapper.is_some()
            && op.native_owner.is_none())?);
    }
    vm.set_field(first, "m_Ptr", Value::NativeInt(b))?;
    assert!(scenes::op_id(&e, &mut vm, &Value::Object(first)).is_err());
    vm.set_field(first, "m_Ptr", Value::NativeInt(a))?;
    Ok(())
}

#[test]
#[ignore = "requires the original Mono CoreModule with managed scene notifications"]
fn failed_unload_callback_retires_only_its_own_operation_and_preserves_the_queue()
-> anyhow::Result<()> {
    let (mut vm, _, e) = framework()?;
    let (first, second, survivor) = {
        let mut w = e.world()?;
        let first = w.new_scene("First", "", -1);
        let second = w.new_scene("Second", "", -1);
        let survivor = w.new_scene("Survivor", "", -1);
        for scene in &mut w.scenes {
            scene.loaded = true;
        }
        w.active_scene = first;
        (first, second, survivor)
    };
    let first_op = scenes::request_unload(&e, &mut vm, first, false)?.unwrap();
    let second_op = scenes::request_unload(&e, &mut vm, second, false)?.unwrap();
    let a = scenes::op_id(&e, &mut vm, &first_op)?;
    let b = scenes::op_id(&e, &mut vm, &second_op)?;
    assert!(scenes::release_operation_handle(&e, a).is_err());
    let engine = e.clone();
    vm.bind(
        MethodKey::new(
            MANAGER,
            "Internal_SceneUnloaded",
            &[scenes::handle::SCENE],
            true,
        ),
        move |vm, args| {
            if scenes::handle_arg(&engine, vm, &args[0])? == first {
                return Err(host("scene notification failed"));
            }
            Ok(None)
        },
    );
    assert!(scenes::process_requests(&e, &mut vm).is_err());
    assert!(e.world()?.scene(first).is_none());
    assert_eq!(e.world()?.active_scene, survivor);
    assert!(e.with_op(a, |_| ()).is_err());
    assert!(e.with_op(b, |op| !op.done && op.wrapper.is_some())?);
    assert_eq!(e.scene_requests.lock().unwrap().len(), 1);
    scenes::process_requests(&e, &mut vm)?;
    assert!(e.with_op(b, |op| op.done && op.wrapper.is_none())?);
    assert!(e.scene_requests.lock().unwrap().is_empty());
    Ok(())
}
