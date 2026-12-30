// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{
    bind::scenes::{self, SceneAction, SceneSource},
    session,
};
use std::sync::Arc;

fn engine(version: &str) -> R<Shared> {
    let mut e = session::empty_engine(version, [320, 180]);
    Arc::get_mut(&mut e).unwrap().build_scenes =
        vec!["Assets/Start.unity".into(), "Assets/Area/Room.unity".into()];
    {
        let mut w = e.world()?;
        let active = w.new_scene("Start", "Assets/Start.unity", 0);
        w.scene_mut(active).unwrap().loaded = true;
        w.active_scene = active;
    }
    Ok(e)
}

fn check_queue(e: &Engine, expected: &[(bool, bool, bool)]) -> anyhow::Result<()> {
    let w = e.world()?;
    let queue = e.scene_requests.lock().unwrap();
    assert_eq!(queue.len(), expected.len());
    assert_eq!(w.scenes.len(), expected.len() + 1);
    assert_eq!(w.active_scene, w.scenes[0].handle);
    for ((request, scene), &(add, force, has_op)) in queue.iter().zip(&w.scenes[1..]).zip(expected)
    {
        assert!(matches!(&request.action,
            SceneAction::Load { source:SceneSource::Build(1), additive, handle }
                if *additive == add && *handle == scene.handle));
        assert_eq!(request.must_complete_next_frame, force);
        assert_eq!(request.op.is_some(), has_op);
        assert_eq!(scene.name, "Room");
        assert!(!scene.loaded);
    }
    Ok(())
}

#[test]
fn native_void_loads_preserve_additive_mode_and_never_create_an_operation() -> anyhow::Result<()> {
    let e = engine("")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let name = Value::Object(vm.string("Room")?);
    assert_eq!(
        Call::Index(false).invoke(&e, &mut vm, &[Value::I32(1)])?,
        None
    );
    assert_eq!(
        Call::Name(true).invoke(&e, &mut vm, std::slice::from_ref(&name))?,
        None
    );
    assert_eq!(
        Call::NameAndMode.invoke(&e, &mut vm, &[name, Value::I32(0)])?,
        None
    );
    assert!(
        Call::Index(false)
            .invoke(&e, &mut vm, &[Value::Null])
            .is_err()
    );
    assert!(
        Call::Name(false)
            .invoke(&e, &mut vm, &[Value::I32(1)])
            .is_err()
    );
    assert_eq!(
        Call::Index(true).invoke(&e, &mut vm, &[Value::I32(-1)])?,
        None
    );
    check_queue(
        &e,
        &[
            (false, true, false),
            (true, true, false),
            (false, true, false),
        ],
    )?;
    assert_eq!(e.ops.lock().unwrap().1, 0);
    Ok(())
}

#[test]
#[ignore = "requires original monolithic Mono framework with Application.LoadLevel overloads"]
fn application_load_wrappers_select_native_result_type_index_name_and_completion()
-> anyhow::Result<()> {
    let path =
        std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?).join("UnityEngine.dll");
    let mut vm = Runtime::with_game_config(Default::default());
    let module = vm.load_assembly(&std::fs::read(path)?)?;
    let e = engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?)?;
    crate::native::bind::install(&mut vm, &e);
    let app = vm.find_type(module, APP)?;
    let int = vm.builtin("System.Int32");
    let string = vm.builtin("System.String");
    let forced_operation = vm.find_method(module, APP, "LoadLevelAsync", 4).is_ok()
        || vm
            .find_method(
                module,
                "UnityEngine.SceneManagement.SceneManager",
                "LoadSceneAsyncNameIndexInternal",
                4,
            )
            .is_ok();
    let mut expected = Vec::new();
    for (name, add, asynchronous) in [
        ("LoadLevel", false, false),
        ("LoadLevelAdditive", true, false),
        ("LoadLevelAsync", false, true),
        ("LoadLevelAdditiveAsync", true, true),
    ] {
        if name != "LoadLevel"
            && vm
                .find_method_by_signature(&app, name, std::slice::from_ref(&int))
                .is_err()
        {
            continue;
        }
        for (ty, named) in [(&int, false), (&string, true)] {
            let method = vm.find_method_by_signature(&app, name, std::slice::from_ref(ty))?;
            let arg = if named {
                Value::Object(vm.string("Room")?)
            } else {
                Value::I32(1)
            };
            let value = vm.invoke(method, &[arg])?;
            let op = e.scene_requests.lock().unwrap().back().unwrap().op;
            if asynchronous {
                let wrapper = value.unwrap();
                let id = scenes::op_id(&e, &mut vm, &wrapper)?;
                assert_eq!(op, Some(id));
                assert!(e.with_op(id, |state| state.scene_load
                    && !state.done
                    && state.wrapper.is_some())?);
            } else {
                assert_eq!(value, None);
            }
            expected.push((add, !asynchronous, asynchronous || forced_operation));
            check_queue(&e, &expected)?;
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires original Mono framework with SceneManager.LoadSceneAsyncNameIndexInternal(string,int,bool,bool)"]
fn scene_manager_load_modes_and_forced_completion_reach_the_original_boolean_native()
-> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let core = dir.join("UnityEngine.CoreModule.dll");
    let path = if core.is_file() {
        core
    } else {
        dir.join("UnityEngine.dll")
    };
    let mut vm = Runtime::with_game_config(Default::default());
    let module = vm.load_assembly(&std::fs::read(path)?)?;
    let e = engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?)?;
    crate::native::bind::install(&mut vm, &e);
    let manager = vm.find_type(module, MANAGER)?;
    let mode = vm.find_type(module, "UnityEngine.SceneManagement.LoadSceneMode")?;
    let int = vm.builtin("System.Int32");
    let string = vm.builtin("System.String");
    let boolean = vm.builtin("System.Boolean");
    vm.find_method_by_signature(
        &manager,
        LOAD,
        &[string.clone(), int.clone(), boolean.clone(), boolean],
    )?;
    let mut expected = Vec::new();
    for (name, force) in [("LoadScene", true), ("LoadSceneAsync", false)] {
        for (ty, named) in [(&int, false), (&string, true)] {
            let method =
                vm.find_method_by_signature(&manager, name, &[ty.clone(), mode.clone()])?;
            for additive in [false, true] {
                let arg = if named {
                    Value::Object(vm.string("Room")?)
                } else {
                    Value::I32(1)
                };
                let result = vm.invoke(method.clone(), &[arg, Value::I32(i32::from(additive))])?;
                if force {
                    assert_eq!(result, None);
                } else {
                    let id = scenes::op_id(&e, &mut vm, &result.unwrap())?;
                    assert_eq!(
                        e.scene_requests.lock().unwrap().back().unwrap().op,
                        Some(id)
                    );
                }
                expected.push((additive, force, true));
                check_queue(&e, &expected)?;
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires existing UNITY_EARLY_BOOT fixture and its UNITY_FRAMEWORK_VERSION"]
fn persistent_script_receives_the_new_level_without_replaying_awake_and_enable()
-> anyhow::Result<()> {
    use crate::native::{
        bind::core::create_game_object,
        lifecycle,
        world::{Kind, PERSISTENT_SCENE, Script},
    };
    // Reuse the repository's tests/fixtures/early/FirstScript.cs assembly.
    let dir = std::path::PathBuf::from(std::env::var("UNITY_EARLY_BOOT")?);
    let (framework, scripts) = if dir.join("Contents").is_dir() {
        (dir.join("Contents/Resources"), dir.join("Contents/Data"))
    } else {
        let managed = dir.join("Early_Data/Managed");
        (managed.clone(), managed)
    };
    let mut vm = Runtime::with_game_config(Default::default());
    let module = vm.load_assembly(&std::fs::read(framework.join("UnityEngine.dll"))?)?;
    let script_module = vm.load_assembly(&std::fs::read(scripts.join("Assembly - CSharp.dll"))?)?;
    let e = engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?)?;
    crate::native::bind::install(&mut vm, &e);
    let start = e.world()?.active_scene;
    let go = create_game_object(&e, &mut vm, None, "Persistent", false)?;
    let ty = vm.find_type(script_module, "FirstScript")?;
    let wrapper = vm.new_object(&ty)?;
    let script = {
        let mut w = e.world()?;
        let id = w.allocate_id(false);
        w.insert(
            &mut vm,
            id,
            wrapper,
            114,
            ty,
            String::new(),
            Kind::Script(Script {
                go: Some(go),
                enabled: true,
                ..Default::default()
            }),
        )?;
        w.go_mut(go)?.components.push(id);
        id
    };
    let read = |vm: &mut Runtime, name: &str| -> R<i32> {
        vm.invoke_static(script_module, "FirstScript", name, &[])?
            .unwrap()
            .as_i32()
    };
    lifecycle::activate(&e, &mut vm, &[script])?;
    scenes::legacy_application::level_loaded(&e, &mut vm, start)?;
    assert_eq!(read(&mut vm, "Snapshot")?, 12);
    assert_eq!(read(&mut vm, "Loaded")?, 0);
    let persist = vm.find_method(module, "UnityEngine.Object", "DontDestroyOnLoad", 1)?;
    vm.invoke(persist, &[Value::Object(wrapper)])?;
    let next = e.world()?.new_scene("Room", "Assets/Area/Room.unity", 1);
    scenes::unload_all(&e, &mut vm, false)?;
    assert!(e.world()?.scene(start).is_none());
    assert_eq!(e.world()?.roots(PERSISTENT_SCENE), [go]);
    scenes::activation::begin(&e, next, false)?;
    e.world()?.scene_mut(next).unwrap().loaded = true;
    scenes::legacy_application::level_loaded(&e, &mut vm, next)?;
    assert_eq!(read(&mut vm, "Snapshot")?, 12);
    assert_eq!(read(&mut vm, "Loaded")?, 1);
    assert_eq!(e.world()?.id(&Value::Object(wrapper))?, script);
    scenes::legacy_application::level_loaded(&e, &mut vm, start)?;
    assert_eq!(read(&mut vm, "Loaded")?, 1);
    let other = {
        let mut w = e.world()?;
        let other = w.new_scene("Start", "Assets/Start.unity", 0);
        w.scene_mut(other).unwrap().loaded = true;
        w.go_mut(go)?.active_self = false;
        other
    };
    scenes::legacy_application::level_loaded(&e, &mut vm, other)?;
    assert_eq!(read(&mut vm, "Loaded")?, 1);
    e.world()?.go_mut(go)?.active_self = true;
    scenes::legacy_application::level_loaded(&e, &mut vm, other)?;
    assert_eq!(read(&mut vm, "Loaded")?, 0);
    Ok(())
}
