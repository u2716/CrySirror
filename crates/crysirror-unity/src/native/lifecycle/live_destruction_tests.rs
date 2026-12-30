// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{
    bind::core::create_game_object, host, lifecycle::destroy_now, session, world::Script,
};
use crysirror_dotnet::clr::{Runtime, TypeHandle, runtime::MethodKey};
use std::sync::{Arc, Mutex};

#[test]
fn callbacks_are_engine_local_nested_and_released_on_error() -> anyhow::Result<()> {
    let e = session::empty_engine("", [320, 180]);
    let other = session::empty_engine("", [320, 180]);
    let result = with_callback(&e, [1, 2, 3], || {
        assert!(in_callback(&e, 1)? && in_callback(&e, 2)? && in_callback(&e, 3)?);
        assert!(!in_callback(&other, 2)?);
        with_callback(&other, [4, 5, 6], || {
            assert!(in_callback(&e, 1)? && in_callback(&other, 6)?);
            Ok(())
        })?;
        assert!(!in_callback(&other, 6)?);
        Err(host("failure during destruction"))
    });
    assert!(result.is_err());
    assert!(!in_callback(&e, 1)? && !in_callback(&e, 3)?);
    Ok(())
}

fn attach(e: &Engine, vm: &mut Runtime, ty: &TypeHandle, go: i32) -> R<i32> {
    let wrapper = vm.new_object(ty)?;
    let mut w = e.world()?;
    let id = w.allocate_id(false);
    w.insert(
        vm,
        id,
        wrapper,
        114,
        ty.clone(),
        String::new(),
        Kind::Script(Script {
            go: Some(go),
            enabled: true,
            awoken: true,
            enable_called: true,
            ..Default::default()
        }),
    )?;
    w.go_mut(go)?.components.push(id);
    Ok(id)
}

fn parent(e: &Engine, go: i32, to: i32) -> R<()> {
    let mut w = e.world()?;
    let child = w.transform_of(go)?;
    let parent = w.transform_of(to)?;
    w.set_parent(child, Some(parent), false)
}

#[test]
#[ignore = "requires original CoreModule and UIElementsModule with a MonoBehaviour.OnDisable receiver"]
fn destruction_uses_current_descendants_after_disable_reparents_and_adds_components()
-> anyhow::Result<()> {
    // UIDocument supplies original MonoBehaviour message declarations.
    // Replace their bodies in this test to mutate the hierarchy mid-call.
    const RECEIVER: &str = "UnityEngine.UIElements.UIDocument";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let module = vm.load_assembly(&std::fs::read(
        dir.join("UnityEngine.UIElementsModule.dll"),
    )?)?;
    let ty = vm.find_type(module, RECEIVER)?;
    vm.find_method(module, RECEIVER, "OnDisable", 0)?;
    vm.find_method(module, RECEIVER, "OnEnable", 0)?;
    let e = session::empty_engine(&version, [320, 180]);
    crate::native::bind::install(&mut vm, &e);
    let (src, dst) = {
        let mut w = e.world()?;
        let src = w.new_scene("Source", "", -1);
        let dst = w.new_scene("Destination", "", -1);
        w.scene_mut(src).unwrap().loaded = true;
        w.scene_mut(dst).unwrap().loaded = true;
        w.active_scene = dst;
        (src, dst)
    };
    let destination = create_game_object(&e, &mut vm, None, "Destination", false)?;
    e.world()?.active_scene = src;
    let root = create_game_object(&e, &mut vm, None, "Root", false)?;
    let child = create_game_object(&e, &mut vm, None, "Child", false)?;
    let nested = create_game_object(&e, &mut vm, None, "Descendant", false)?;
    let removed = create_game_object(&e, &mut vm, None, "Removed", false)?;
    let moving = create_game_object(&e, &mut vm, None, "Moving", false)?;
    parent(&e, child, root)?;
    parent(&e, nested, child)?;
    parent(&e, removed, root)?;
    parent(&e, moving, root)?;
    let initial = attach(&e, &mut vm, &ty, root)?;
    let kept = attach(&e, &mut vm, &ty, child)?;
    let deleted = attach(&e, &mut vm, &ty, removed)?;
    let moved = attach(&e, &mut vm, &ty, moving)?;
    let kept_wrapper = e.world()?.wrapper(kept)?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let enabled = Arc::new(Mutex::new(Vec::new()));
    let resumed = enabled.clone();
    let engine = e.clone();
    vm.bind(
        MethodKey::new(RECEIVER, "OnEnable", &[], false),
        move |_, args| {
            resumed.lock().unwrap().push(engine.world()?.id(&args[0])?);
            Ok(None)
        },
    );
    let additions = Arc::new(Mutex::new(None));
    let seen = calls.clone();
    let added = additions.clone();
    let engine = e.clone();
    vm.bind(
        MethodKey::new(RECEIVER, "OnDisable", &[], false),
        move |vm, args| {
            let script = engine.world()?.id(&args[0])?;
            seen.lock().unwrap().push(script);
            if script == initial {
                destroy_now(&engine, vm, root)?;
                destroy_now(&engine, vm, script)?;
                assert!(engine.world()?.obj(initial).is_ok());
                parent(&engine, child, destination)?;
                destroy_now(&engine, vm, removed)?;
                let new = create_game_object(&engine, vm, None, "Added", false)?;
                parent(&engine, new, root)?;
                let new_script = attach(&engine, vm, &ty, new)?;
                let component = attach(&engine, vm, &ty, root)?;
                *added.lock().unwrap() = Some((new, new_script, component));
            } else if script == moved {
                parent(&engine, moving, destination)?;
            }
            Ok(None)
        },
    );
    destroy_now(&e, &mut vm, root)?;
    let (new, new_script, component) = additions.lock().unwrap().unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        [initial, deleted, component, moved, new_script]
    );
    assert_eq!(*enabled.lock().unwrap(), [moved]);
    let w = e.world()?;
    for id in [root, initial, removed, deleted, new, new_script, component] {
        assert!(w.obj(id).is_err());
    }
    assert!(w.roots(src).is_empty());
    assert_eq!(w.roots(dst), [destination]);
    assert_eq!(
        w.hierarchy(destination),
        [destination, child, nested, moving]
    );
    assert_eq!(w.go(child)?.scene, dst);
    assert_eq!(w.go(nested)?.scene, dst);
    assert_eq!(w.id(&kept_wrapper)?, kept);
    assert!(matches!(&w.obj(kept)?.kind, Kind::Script(s) if !s.destroying && s.enable_called));
    assert!(matches!(&w.obj(moved)?.kind, Kind::Script(s) if !s.destroying && s.enable_called));
    Ok(())
}
