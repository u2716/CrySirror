// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use std::{fs, path::PathBuf};

#[test]
#[ignore = "requires original CoreModule with SortingGroup.sortAtRoot"]
fn root_override_changes_parent_and_both_sibling_sets() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e =
        session::empty_engine_for_target(&version, [320, 180], Some(bind::x64_framework_target()?));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Sorting", "sorting.unity", 0);
    e.world()?.active_scene = scene;
    let ty = vm.find_type(asm, SG)?;
    let make = |vm: &mut Runtime, parent, order| -> R<_> {
        let go = bind::core::create_game_object(&e, vm, None, "group", false)?;
        let tr = e.world()?.transform_of(go)?;
        e.world()?.set_parent(tr, parent, false)?;
        let group = bind::core::add_component(&e, vm, go, &ty)?;
        let wrapper = e.world()?.wrapper(group)?;
        let set = vm.find_method(asm, SG, "set_sortingOrder", 1)?;
        vm.invoke(set, &[wrapper.clone(), Value::I32(order)])?;
        Ok((tr, group, wrapper))
    };
    let (outer_tr, outer_id, outer) = make(&mut vm, None, 10)?;
    let (inner_tr, inner_id, inner) = make(&mut vm, Some(outer_tr), -2)?;
    let (_, _, sibling) = make(&mut vm, Some(outer_tr), 3)?;
    let (leaf_tr, leaf_id, leaf) = make(&mut vm, Some(inner_tr), 7)?;
    let read = |vm: &mut Runtime, receiver: &Value, name: &str| -> R<i32> {
        let method = vm.find_method(asm, SG, name, 0)?;
        vm.invoke(method, std::slice::from_ref(receiver))?
            .unwrap()
            .as_i32()
    };
    let outer_index = read(&mut vm, &outer, "get_index")?;
    let inner_index = read(&mut vm, &inner, "get_index")?;
    assert_ne!(outer_index, inner_index);
    for at_root in [false, true, false] {
        let set = vm.find_method(asm, SG, "set_sortAtRoot", 1)?;
        vm.invoke(set, &[inner.clone(), Value::I32(i32::from(at_root))])?;
        vm.invoke_static(asm, SG, "UpdateAllSortingGroups", &[])?;
        assert_eq!(
            read(&mut vm, &inner, "get_sortingGroupID")?,
            if at_root { INVALID } else { outer_index }
        );
        assert_eq!(read(&mut vm, &leaf, "get_sortingGroupID")?, inner_index);
        assert_eq!(
            read(&mut vm, &sibling, "get_sortingGroupOrder")?,
            i32::from(!at_root)
        );
        assert_eq!(
            read(&mut vm, &outer, "get_sortingGroupOrder")?,
            i32::from(at_root)
        );
        let w = e.world()?;
        let groups: Vec<_> = chain(&w, Some(leaf_tr))?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(
            groups,
            if at_root {
                vec![inner_id, leaf_id]
            } else {
                vec![outer_id, inner_id, leaf_id]
            }
        );
    }
    Ok(())
}
