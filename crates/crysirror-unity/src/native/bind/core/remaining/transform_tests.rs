// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use std::{fs, path::PathBuf};

#[test]
#[ignore = "requires original desktop CoreModule with Transform.hierarchyCapacity"]
fn hierarchy_reservation_follows_the_root_and_rotation_order_follows_the_node() -> anyhow::Result<()>
{
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for file in ["mscorlib.dll", "netstandard.dll"] {
        let path = dir.join(file);
        if path.is_file() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e =
        session::empty_engine_for_target(&version, [64, 64], Some(bind::x64_framework_target()?));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Hierarchy", "Hierarchy.unity", 0);
    e.world()?.active_scene = scene;
    let make = |vm: &mut Runtime, rect| -> R<_> {
        let go = create_game_object(&e, vm, None, "node", rect)?;
        let tr = e.world()?.transform_of(go)?;
        let receiver = e.world()?.wrapper(tr)?;
        Ok((go, tr, receiver))
    };
    let (_, a, first) = make(&mut vm, false)?;
    let (_, b, second) = make(&mut vm, false)?;
    let (go, tr, child) = make(&mut vm, true)?;
    let owner = "UnityEngine.Transform";
    let read = |vm: &mut Runtime, receiver: &Value, name: &str| -> R<i32> {
        let m = vm.find_method(asm, owner, name, 0)?;
        vm.invoke(m, std::slice::from_ref(receiver))?
            .unwrap()
            .as_i32()
    };
    let write = |vm: &mut Runtime, receiver: &Value, name: &str, value| -> R<()> {
        let m = vm.find_method(asm, owner, name, 1)?;
        vm.invoke(m, &[receiver.clone(), Value::I32(value)])?;
        Ok(())
    };
    let get = "get_hierarchyCapacity";
    let set = "set_hierarchyCapacity";
    let count = "get_hierarchyCount";
    e.world()?.set_parent(tr, Some(a), false)?;
    write(&mut vm, &child, set, 32)?;
    write(&mut vm, &second, set, 64)?;
    assert_eq!(read(&mut vm, &first, get)?, 32);
    assert_eq!(read(&mut vm, &child, count)?, 2);
    let rotation = vm
        .find_method(asm, owner, "SetRotationOrderInternal", 1)
        .is_ok();
    if rotation {
        write(&mut vm, &child, "SetRotationOrderInternal", 1)?;
    }
    e.world()?.set_parent(tr, Some(b), false)?;
    assert_eq!(read(&mut vm, &first, get)?, 32);
    assert_eq!(read(&mut vm, &first, count)?, 1);
    assert_eq!(read(&mut vm, &child, get)?, 64);
    assert_eq!(read(&mut vm, &second, count)?, 2);
    if rotation {
        assert_eq!(read(&mut vm, &child, "GetRotationOrderInternal")?, 1);
        assert_eq!(read(&mut vm, &second, "GetRotationOrderInternal")?, 4);
    }
    lifecycle::destroy_now(&e, &mut vm, go)?;
    assert_eq!(read(&mut vm, &second, count)?, 1);
    assert_eq!(read(&mut vm, &second, get)?, 64);
    Ok(())
}
