// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use std::{fs, path::PathBuf};

#[test]
#[ignore = "requires original Mono CoreModule with Object.FindObjectsByType"]
fn queries_honor_per_component_visibility_and_public_id_order() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for file in [
        "mscorlib.dll",
        "netstandard.dll",
        "UnityEngine.SharedInternalsModule.dll",
    ] {
        let path = dir.join(file);
        if path.is_file() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e =
        session::empty_engine_for_target(&version, [64, 64], Some(bind::x64_framework_target()?));
    bind::install(&mut vm, &e);
    let scene = {
        let mut w = e.world()?;
        let scene = w.new_scene("runtime", "", -1);
        w.scene_mut(scene).unwrap().loaded = true;
        w.active_scene = scene;
        scene
    };
    let go_type = vm.find_type(asm, "UnityEngine.GameObject")?;
    let obj = vm.find_type(asm, "UnityEngine.Object")?;
    let ty_arg = vm.builtin("System.Type");
    let legacy = vm.find_method_by_signature(&obj, "FindObjectsOfType", &[ty_arg])?;
    let set = vm.find_method(asm, "UnityEngine.Object", "set_hideFlags", 1)?;
    let get = vm.find_method(asm, "UnityEngine.Object", "get_hideFlags", 0)?;
    let query = |vm: &mut Runtime, ty: &TypeHandle, mode: Option<(i32, i32)>| -> R<Vec<i32>> {
        let arg = Value::Object(vm.type_object(ty)?);
        let _keep = vm.root(arg.as_object()?)?;
        let result = match mode {
            Some((inactive, sort)) => vm.invoke_static(
                asm,
                "UnityEngine.Object",
                "FindObjectsByType",
                &[arg, Value::I32(inactive), Value::I32(sort)],
            )?,
            None => vm.invoke(legacy.clone(), &[arg])?,
        }
        .unwrap();
        let values = vm.array_values(&result)?;
        let w = e.world()?;
        values.iter().map(|v| w.id(v)).collect()
    };
    let make = |vm: &mut Runtime| create_game_object(&e, vm, None, "node", false);
    let a = make(&mut vm)?;
    let b = make(&mut vm)?;
    let (at, bt) = {
        let mut w = e.world()?;
        let at = w.transform_of(a)?;
        let bt = w.transform_of(b)?;
        w.set_parent(bt, Some(at), false)?;
        (at, bt)
    };
    let c = make(&mut vm)?;
    assert_eq!(query(&mut vm, &go_type, Some((0, 0)))?, [a, b, c]);
    assert_eq!(query(&mut vm, &go_type, None)?, [c, b, a]);
    e.world()?.go_mut(a)?.active_self = false;
    assert_eq!(query(&mut vm, &go_type, None)?, [c]);
    assert_eq!(query(&mut vm, &go_type, Some((1, 1)))?, [c, b, a]);
    e.world()?.go_mut(a)?.active_self = true;
    let write = |vm: &mut Runtime, id, flags| -> R<()> {
        let receiver = e.world()?.wrapper(id)?;
        vm.invoke(set.clone(), &[receiver, Value::I32(flags)])?;
        Ok(())
    };
    let flags = |vm: &mut Runtime, id| -> R<i32> {
        let receiver = e.world()?.wrapper(id)?;
        vm.invoke(get.clone(), &[receiver])?.unwrap().as_i32()
    };
    write(&mut vm, a, 0x80 | 0x34)?;
    assert_eq!(flags(&mut vm, a)?, 0x34);
    assert_eq!(flags(&mut vm, at)?, 0x34);
    assert_eq!(flags(&mut vm, bt)?, 0);
    let camera = vm.find_type(asm, "UnityEngine.Camera")?;
    let added = add_component(&e, &mut vm, a, &camera)?;
    assert_eq!(flags(&mut vm, added)?, 0x34);
    let tr = vm.find_type(asm, "UnityEngine.Transform")?;
    let ct = e.world()?.transform_of(c)?;
    assert_eq!(query(&mut vm, &tr, None)?, [ct, bt]);
    write(&mut vm, at, 1)?;
    assert_eq!(query(&mut vm, &tr, None)?, [ct, bt, at]);
    assert_eq!(query(&mut vm, &go_type, Some((1, 1)))?, [c, b]);
    let receiver = e.world()?.wrapper(c)?;
    vm.invoke_static(asm, "UnityEngine.Object", "DontDestroyOnLoad", &[receiver])?;
    e.world()?.scene_mut(scene).unwrap().loaded = false;
    assert_eq!(query(&mut vm, &tr, Some((1, 1)))?, [ct]);
    Ok(())
}
