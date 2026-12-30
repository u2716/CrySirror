// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    ObjectInfo, SerializedFile, SerializedType,
    native::{assets::Source, bind, session},
    typetree::{TypeNode, TypeTree},
};
use std::{collections::HashMap, fs, path::PathBuf, sync::Arc};

fn text_source(e: &Engine) -> R<Source> {
    let class_id = crate::class_id::TEXT_ASSET;
    let node = |type_name: &str, name: &str, level| TypeNode {
        name: name.into(),
        type_name: type_name.into(),
        level,
        byte_size: -1,
        is_array: false,
        meta_flag: 0,
    };
    let tree = TypeTree {
        nodes: vec![
            node("TextAsset", "Base", 0),
            node("string", "m_Name", 1),
            node("string", "m_Script", 1),
        ],
    };
    let mut bytes = Vec::new();
    for s in [b"text", b"body"] {
        bytes.extend_from_slice(&(s.len() as i32).to_le_bytes());
        bytes.extend_from_slice(s);
    }
    let file = SerializedFile {
        unity_version: e.unity_version.clone(),
        platform: e.build_target.unwrap(),
        format: 17,
        big_endian: false,
        types: vec![SerializedType {
            class_id,
            script_type_index: -1,
            script_id: None,
            type_hash: [0; 16],
            tree: Some(Arc::new(tree)),
        }],
        objects: vec![ObjectInfo {
            path_id: 7,
            offset: 0,
            size: bytes.len() as u32,
            type_id: 0,
            type_index: Some(0),
            class_id,
        }],
        ref_types: vec![],
        externals: vec![],
        external_guids: vec![],
        by_path: HashMap::from([(7, 0)]),
        source: crysirror_resource::io::memory(bytes),
    };
    let file = e
        .files()?
        .register_content("memory".into(), file, vec![], HashMap::new());
    Ok(Source { file, path_id: 7 })
}

#[test]
#[ignore = "requires original desktop Mono CoreModule with Object.ForceLoadFromInstanceID(Int32)"]
fn persistence_distinguishes_clones_and_restores_a_retained_source() -> anyhow::Result<()> {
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
    let persistent = |vm: &mut Runtime, object: &Value| {
        vm.invoke_static(
            asm,
            "UnityEngine.Object",
            "IsPersistent",
            std::slice::from_ref(object),
        )
    };
    let lookup = |vm: &mut Runtime, name: &str, id: i32| {
        vm.invoke_static(asm, "UnityEngine.Object", name, &[Value::I32(id)])
    };
    let src = text_source(&e)?;
    let original = loader::load(&e, &mut vm, src)?.unwrap();
    let asset = e.world()?.wrapper(original)?;
    let _root = vm.root(asset.as_object()?)?;
    assert_eq!(persistent(&mut vm, &asset)?, boolean(true));
    let copied = clone_object(&e, &mut vm, &asset, None)?;
    assert_eq!(persistent(&mut vm, &copied)?, boolean(false));
    let text_type = vm.find_type(asm, "UnityEngine.TextAsset")?;
    let copy_id = e.world()?.id(&copied)?;
    assert_eq!(
        find_objects(&e, &mut vm, &text_type, true, true)?,
        [copy_id]
    );
    let scene = e.world()?.new_scene("runtime", "runtime.unity", 0);
    e.world()?.active_scene = loader::ASSET_SCENE;
    let prefab = create_game_object(&e, &mut vm, None, "root", false)?;
    let tr = e.world()?.transform_of(prefab)?;
    let component = e.world()?.wrapper(tr)?;
    assert_eq!(persistent(&mut vm, &component)?, boolean(true));
    e.world()?.active_scene = scene;
    e.world()?.set_scene_recursive(prefab, scene)?;
    assert_eq!(persistent(&mut vm, &component)?, boolean(false));

    let instance = e.world()?.instance_id(original)?;
    e.world()?.forget(&mut vm, original)?;
    e.world()?.retain_resource_instance_id(src, instance);
    assert_eq!(
        lookup(&mut vm, "FindObjectFromInstanceID", instance)?,
        Some(Value::Null)
    );
    let force = "ForceLoadFromInstanceID";
    let restored = lookup(&mut vm, force, instance)?.unwrap();
    assert_ne!(asset, restored);
    let current = e.world()?.id(&restored)?;
    assert_ne!(current, original);
    assert_eq!(e.world()?.instance_id(current)?, instance);
    let get_id = vm.find_method(asm, "UnityEngine.Object", "GetInstanceID", 0)?;
    assert_eq!(
        vm.invoke(get_id, std::slice::from_ref(&restored))?,
        Some(Value::I32(instance))
    );
    assert_eq!(e.world()?.obj(current)?.name, "text");
    assert_eq!(persistent(&mut vm, &restored)?, boolean(true));
    assert_eq!(
        find_objects(&e, &mut vm, &text_type, false, true)?,
        [copy_id]
    );
    assert_eq!(lookup(&mut vm, force, instance)?, Some(restored));
    assert_eq!(lookup(&mut vm, force, current)?, Some(Value::Null));
    assert_eq!(lookup(&mut vm, force, 0)?, Some(Value::Null));
    Ok(())
}
