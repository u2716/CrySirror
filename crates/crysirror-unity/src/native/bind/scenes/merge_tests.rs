// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_dotnet::clr::runtime::MethodKey;
use std::sync::{Arc, Mutex};

const MANAGER: &str = "UnityEngine.SceneManagement.SceneManager";

#[test]
fn merged_handle_expires_even_when_another_instance_has_the_same_path() -> anyhow::Result<()> {
    let e = session::empty_engine("", [320, 180]);
    let mut vm = Runtime::with_game_config(Default::default());
    scenes::install(&mut vm, &e, None);
    let valid = vm
        .named_callback(SCENE, "IsValidInternal", 1, true)
        .unwrap();
    let path = "Assets/Zone/Field.unity";
    let (src, duplicate, dst) = {
        let mut w = e.world()?;
        let src = w.new_scene("Field", path, 1);
        let duplicate = w.new_scene("Field", path, 1);
        let dst = w.new_scene("Runtime", "", -1);
        for s in &mut w.scenes {
            s.loaded = true;
        }
        w.active_scene = src;
        (src, duplicate, dst)
    };
    assert_eq!(by_path(&e, path)?, Some(src));
    assert_eq!(by_path(&e, "Field")?, None);
    assert_eq!(by_path(&e, "")?, None);
    assert!(scenes::modern_mono_move::merge(&e, src, dst)?);
    assert_eq!(e.world()?.active_scene, dst);
    assert_eq!(by_path(&e, path)?, Some(duplicate));
    assert_eq!(valid(&mut vm, &[Value::I32(src)])?, Some(Value::I32(0)));
    assert_eq!(
        valid(&mut vm, &[Value::I32(duplicate)])?,
        Some(Value::I32(1))
    );
    assert!(!scenes::modern_mono_move::merge(&e, duplicate, dst)?);
    assert_eq!(by_path(&e, path)?, None);
    assert_eq!(
        valid(&mut vm, &[Value::I32(duplicate)])?,
        Some(Value::I32(0))
    );
    assert_eq!(valid(&mut vm, &[Value::I32(dst)])?, Some(Value::I32(1)));
    Ok(())
}

#[test]
#[ignore = "requires an original Mono framework with managed activeSceneChanged"]
fn merge_publishes_the_complete_forest_before_reentrant_active_selection() -> anyhow::Result<()> {
    let (mut vm, module, e) = framework()?;
    let merge = vm.find_method(module, MANAGER, "MergeScenes", 2)?;
    let activate = vm.find_method(module, MANAGER, "SetActiveScene", 1)?;
    let is_valid = vm.find_method(module, SCENE, "IsValid", 0)?;
    let path = "Assets/Level/Source.unity";
    let (src, dst, spare) = {
        let mut w = e.world()?;
        let src = w.new_scene("Source", path, 1);
        let dst = w.new_scene("Destination", "Assets/Destination.unity", 2);
        let spare = w.new_scene("Spare", "", -1);
        for s in &mut w.scenes {
            s.loaded = true;
        }
        w.active_scene = dst;
        (src, dst, spare)
    };
    let existing = create_game_object(&e, &mut vm, None, "Existing", false)?;
    e.world()?.active_scene = src;
    let first = create_game_object(&e, &mut vm, None, "First", false)?;
    let child = create_game_object(&e, &mut vm, None, "Child", false)?;
    let last = create_game_object(&e, &mut vm, None, "Last", false)?;
    {
        let mut w = e.world()?;
        let pt = w.transform_of(first)?;
        let ct = w.transform_of(child)?;
        w.set_parent(ct, Some(pt), false)?;
    }
    let source = scenes::scene_value(&e, &mut vm, src)?;
    let destination = scenes::scene_value(&e, &mut vm, dst)?;
    let args = [source.clone(), destination.clone()];
    let events = Arc::new(Mutex::new(Vec::new()));
    let changes = events.clone();
    let engine = e.clone();
    vm.bind(
        MethodKey::new(
            MANAGER,
            "Internal_ActiveSceneChanged",
            &[SCENE, SCENE],
            true,
        ),
        move |vm, args| {
            let from = scenes::handle_arg(&engine, vm, &args[0])?;
            let to = scenes::handle_arg(&engine, vm, &args[1])?;
            changes.lock().unwrap().push((from, to));
            assert_eq!(engine.world()?.active_scene, to);
            if from == src {
                assert!(engine.world()?.scene(src).is_none());
                assert_eq!(engine.world()?.roots(dst), [existing, first, last]);
                assert_eq!(engine.world()?.go(child)?.scene, dst);
                let select = scenes::scene_value(&engine, vm, spare)?;
                vm.invoke(activate.clone(), &[select])?;
            }
            Ok(None)
        },
    );

    // Incomplete source membership or duplicate destination roots cannot
    // invalidate a handle or mutate even the first well-formed source root.
    assert_eq!(e.world()?.roots_mut(src).unwrap().pop(), Some(last));
    assert!(vm.invoke(merge.clone(), &args).is_err());
    e.world()?.roots_mut(src).unwrap().push(last);
    e.world()?.roots_mut(dst).unwrap().push(existing);
    assert!(vm.invoke(merge.clone(), &args).is_err());
    e.world()?.roots_mut(dst).unwrap().pop();
    assert_eq!(e.world()?.go(first)?.scene, src);
    assert_eq!(e.world()?.go(child)?.scene, src);
    assert!(events.lock().unwrap().is_empty());
    vm.invoke(merge.clone(), &args)?;
    assert_eq!(*events.lock().unwrap(), [(src, dst), (dst, spare)]);
    assert_eq!(e.world()?.active_scene, spare);
    assert_eq!(vm.invoke(is_valid.clone(), &[source])?, Some(Value::I32(0)));
    assert_eq!(
        vm.invoke(is_valid.clone(), &[destination])?,
        Some(Value::I32(1))
    );
    let query = Value::Object(vm.string(path)?);
    let missing = vm
        .invoke_static(module, MANAGER, "GetSceneByPath", &[query])?
        .unwrap();
    assert_eq!(vm.invoke(is_valid, &[missing])?, Some(Value::I32(0)));
    assert!(vm.invoke(merge.clone(), &args).is_err());
    // Merging an inactive scene has no effect on the chosen active scene.
    let selected = scenes::scene_value(&e, &mut vm, spare)?;
    vm.invoke(merge, &[args[1].clone(), selected])?;
    assert_eq!(events.lock().unwrap().len(), 2);
    assert_eq!(e.world()?.roots(spare), [existing, first, last]);
    Ok(())
}

#[test]
#[ignore = "requires original Mono framework with FindObjectsOfType and scene unload events"]
fn object_search_keeps_queued_hierarchies_and_excludes_released_wrappers() -> anyhow::Result<()> {
    let (mut vm, module, e) = framework()?;
    let obj = vm.find_type(module, "UnityEngine.Object")?;
    let type_arg = vm.builtin("System.Type");
    let find = vm.find_method_by_signature(&obj, "FindObjectsOfType", &[type_arg])?;
    let ty = vm.find_type(module, "UnityEngine.GameObject")?;
    let arg = Value::Object(vm.type_object(&ty)?);
    let _ty = vm.root(arg.as_object()?)?;
    let query = |vm: &mut Runtime| -> R<Vec<Value>> {
        let result = vm
            .invoke(find.clone(), std::slice::from_ref(&arg))?
            .unwrap();
        vm.array_values(&result)
    };
    let (src, dst) = {
        let mut w = e.world()?;
        let src = w.new_scene("Field", "Assets/Field.unity", 1);
        let dst = w.new_scene("Field", "Assets/Field.unity", 1);
        w.scene_mut(src).unwrap().loaded = true;
        w.scene_mut(dst).unwrap().loaded = true;
        w.active_scene = src;
        (src, dst)
    };
    let retired = create_game_object(&e, &mut vm, None, "Root", false)?;
    let transferred = create_game_object(&e, &mut vm, None, "Root", false)?;
    let child = create_game_object(&e, &mut vm, None, "Child", false)?;
    let (old, root, nested) = {
        let mut w = e.world()?;
        let pt = w.transform_of(transferred)?;
        let ct = w.transform_of(child)?;
        w.set_parent(ct, Some(pt), false)?;
        (
            w.wrapper(retired)?,
            w.wrapper(transferred)?,
            w.wrapper(child)?,
        )
    };
    let _old = vm.root(old.as_object()?)?;
    scenes::modern_mono_move::transfer(&e, transferred, dst)?;
    let op = scenes::request_unload(&e, &mut vm, src, false)?.unwrap();
    let _op = vm.root(op.as_object()?)?;
    assert_eq!(scenes::scene_loading_state(&e, src)?, 3);
    let before = query(&mut vm)?;
    assert_eq!(before.len(), 3);
    assert!(before.contains(&old) && before.contains(&root) && before.contains(&nested));
    scenes::process_requests(&e, &mut vm)?;
    let after = query(&mut vm)?;
    assert_eq!(after.len(), 2);
    assert!(!after.contains(&old));
    assert!(after.contains(&root) && after.contains(&nested));
    assert!(e.world()?.try_id(&old).is_none());
    assert_eq!(e.world()?.go(child)?.scene, dst);
    assert_eq!(e.world()?.roots(dst), [transferred]);
    Ok(())
}
