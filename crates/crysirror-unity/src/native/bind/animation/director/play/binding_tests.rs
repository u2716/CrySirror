// SPDX-License-Identifier: MPL-2.0
use super::*;
#[test]
#[ignore = "requires Unity Core, Animation and Director modules exposing RebindPlayableGraphOutputs"]
fn animator_bindings_follow_component_replacement_and_graph_lifetime() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for module in [
        "mscorlib",
        "netstandard",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.ManagedKernelModule",
        "UnityEngine.ScriptingModule",
        "UnityEngine.CoreModule",
        "UnityEngine.AnimationModule",
        "UnityEngine.DirectorModule",
    ] {
        let file = dir.join(format!("{module}.dll"));
        if file.is_file() {
            vm.load_assembly(&fs::read(file)?)?;
        }
    }
    let e = session::empty_engine_for_target(&version, [64, 64], Some(24));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Bindings", "Bindings.unity", 0);
    e.world()?.active_scene = scene;
    let root = bind::core::create_game_object(&e, &mut vm, None, "Root", false)?;
    let owner = bind::core::create_game_object(&e, &mut vm, None, "Director", false)?;
    let director_type = e.managed_type(&vm, DIRECTOR)?;
    let id = bind::core::add_component(&e, &mut vm, owner, &director_type)?;
    let ty = e.managed_type(&vm, "UnityEngine.Animator")?;
    let key = Source {
        file: 0,
        path_id: 1,
    };
    let key_go = bind::core::create_game_object(&e, &mut vm, None, "TrackKey", false)?;
    e.loaded.lock().unwrap().insert(key, key_go);
    let track = e.world()?.wrapper(key_go)?;
    let wrapper = e.world()?.wrapper(root)?;
    let receiver = e.world()?.wrapper(id)?;
    let graph = Arc::new(Graph {
        duration: 10.,
        scripts: Vec::new(),
        tracks: vec![graph::Track::test_animation(key)],
    });
    e.animators()?.directors.insert(
        id,
        Player {
            graph: Some(graph.clone()),
            time: Some(3.5),
            bound: true,
            ..Default::default()
        },
    );
    let set = vm.find_method(director_type.assembly, DIRECTOR, "SetGenericBinding", 2)?;
    let clear = vm.find_method(director_type.assembly, DIRECTOR, "ClearGenericBinding", 1)?;
    let pending = vm.find_method(
        director_type.assembly,
        DIRECTOR,
        "ProcessPendingGraphChanges",
        0,
    )?;
    vm.invoke(
        set.clone(),
        &[receiver.clone(), track.clone(), wrapper.clone()],
    )?;
    vm.invoke(pending.clone(), std::slice::from_ref(&receiver))?;
    assert!(outputs(&e, &mut vm, id, &graph)?.is_empty());
    let a = bind::core::add_component(&e, &mut vm, root, &ty)?;
    let rebind = vm.find_method(
        director_type.assembly,
        DIRECTOR,
        "RebindPlayableGraphOutputs",
        0,
    )?;
    vm.invoke(rebind.clone(), std::slice::from_ref(&receiver))?;
    assert!(has_bound_animator(&e, &mut vm, a)?);
    assert_eq!(time(&e, id)?, 3.5);
    let raw = vm.find_method(director_type.assembly, DIRECTOR, "GetGenericBinding", 1)?;
    assert_eq!(
        vm.invoke(raw, &[receiver.clone(), track.clone()])?,
        Some(wrapper)
    );
    crate::native::lifecycle::destroy_now(&e, &mut vm, a)?;
    let replacement = bind::core::add_component(&e, &mut vm, root, &ty)?;
    vm.invoke(rebind, std::slice::from_ref(&receiver))?;
    assert!(!has_bound_animator(&e, &mut vm, a)?);
    assert!(has_bound_animator(&e, &mut vm, replacement)?);
    assert!(Arc::ptr_eq(
        &graph,
        &e.animators()?.directors[&id].graph.clone().unwrap()
    ));
    vm.invoke(clear, &[receiver.clone(), track.clone()])?;
    assert!(!has_bound_animator(&e, &mut vm, replacement)?);
    let direct = e.world()?.wrapper(replacement)?;
    vm.invoke(set.clone(), &[receiver.clone(), track.clone(), direct])?;
    vm.invoke(pending, std::slice::from_ref(&receiver))?;
    assert!(has_bound_animator(&e, &mut vm, replacement)?);
    vm.invoke(set, &[receiver, track, Value::Null])?;
    assert!(!has_bound_animator(&e, &mut vm, replacement)?);
    Ok(())
}
