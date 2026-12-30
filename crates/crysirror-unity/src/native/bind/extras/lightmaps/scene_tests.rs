// SPDX-License-Identifier: MPL-2.0
use super::{Engine, Field, MAPS, SETTINGS, auto, load};
use crate::{
    ObjectInfo, SerializedFile, SerializedType,
    native::session::empty_engine,
    typetree::{TypeNode, TypeTree},
};
use crysirror_core::service::MemoryAssetReader;
use std::sync::Arc;

// A minimal in-memory level with its own class 157 type tree. Keep the mode
// field in the file so this exercises decoding as well as script overrides.
fn level(e: &Engine, bytes: &[u8], copies: usize) -> anyhow::Result<usize> {
    let node = |level, ty: &str, name: &str| TypeNode {
        level,
        type_name: ty.into(),
        name: name.into(),
        byte_size: 4,
        is_array: false,
        meta_flag: 0,
    };
    let tree = TypeTree {
        nodes: vec![
            node(0, "LightmapSettings", "Base"),
            node(1, "int", "m_LightmapsMode"),
        ],
    };
    let objects: Vec<_> = (0..copies)
        .map(|i| ObjectInfo {
            path_id: (i + 1) as i64,
            offset: 0,
            size: bytes.len() as u32,
            type_id: 0,
            class_id: 157,
            type_index: Some(0),
        })
        .collect();
    let file = SerializedFile {
        unity_version: String::new(),
        platform: 0,
        format: 17,
        big_endian: false,
        types: vec![SerializedType {
            class_id: 157,
            script_type_index: -1,
            script_id: None,
            type_hash: [0; 16],
            tree: Some(Arc::new(tree)),
        }],
        ref_types: vec![],
        by_path: objects
            .iter()
            .enumerate()
            .map(|(i, obj)| (obj.path_id, i))
            .collect(),
        objects,
        externals: vec![],
        external_guids: vec![],
        source: Arc::new(MemoryAssetReader(Arc::from(bytes))),
    };
    Ok(e.files()?
        .register_content("level".into(), file, vec![], Default::default()))
}

#[test]
fn loaded_and_runtime_scenes_keep_separate_atlases_and_probe_settings() -> anyhow::Result<()> {
    let e = empty_engine("", [32, 32]);
    let first = e.world()?.new_scene("A", "", 0);
    let second = e.world()?.new_scene("B", "", 1);
    let runtime = e.world()?.new_scene("C", "", -1);
    let a = level(&e, &0i32.to_le_bytes(), 1)?;
    let b = level(&e, &1i32.to_le_bytes(), 1)?;
    e.world()?.scene_mut(first).unwrap().source_file = Some(a);
    e.world()?.scene_mut(second).unwrap().source_file = Some(b);
    e.world()?.active_scene = runtime;
    assert_eq!(load(&e, first)?.1, Some(a));
    assert_eq!(load(&e, second)?.1, Some(b));
    assert_eq!(
        auto::static_fields(&e, SETTINGS)?,
        (Default::default(), None)
    );
    auto::store(&e, SETTINGS, None, MAPS, Field::Array(vec![]))?;
    for (scene, file, mode) in [(second, b, 1), (first, a, 0)] {
        e.world()?.active_scene = scene;
        let (fields, source) = auto::static_fields(&e, SETTINGS)?;
        assert_eq!(source, Some(file));
        assert_eq!(fields.int("m_LightmapsMode"), Some(mode));
        assert!(fields.get(MAPS).is_none());
    }
    e.world()?.active_scene = runtime;
    assert!(auto::static_fields(&e, SETTINGS)?.0.array(MAPS).is_some());
    auto::release_scene(&e, runtime)?;
    assert!(auto::static_fields(&e, SETTINGS)?.0.get(MAPS).is_none());
    Ok(())
}

#[test]
fn malformed_scene_does_not_publish_or_borrow_another_level() -> anyhow::Result<()> {
    let e = empty_engine("", [32, 32]);
    let id = e.world()?.new_scene("A", "", 0);
    e.world()?.active_scene = id;
    let truncated = level(&e, &[0, 1], 1)?;
    let duplicate = level(&e, &0i32.to_le_bytes(), 2)?;
    let valid = level(&e, &1i32.to_le_bytes(), 1)?;
    for file in [usize::MAX, truncated, duplicate] {
        e.world()?.scene_mut(id).unwrap().source_file = Some(file);
        assert!(auto::static_fields(&e, SETTINGS).is_err());
        assert!(auto::store(&e, SETTINGS, None, MAPS, Field::Array(vec![])).is_err());
    }
    e.world()?.scene_mut(id).unwrap().source_file = Some(valid);
    assert_eq!(auto::static_fields(&e, SETTINGS)?.1, Some(valid));
    Ok(())
}
