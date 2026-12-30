// SPDX-License-Identifier: MPL-2.0
use super::{Engine, Fields, R, Runtime, Value, host, loader, packed_color};
use crate::{managed::Value as Field, native::assets::Source};

// A runtime-created scene can coexist with loaded scenes and has no
// serialized RenderSettings. Looking across all open files leaks fog and
// references (notably the skybox) from an unrelated additive scene.
fn source(e: &Engine, scene: i32) -> R<Option<Source>> {
    let Some(file) = e.world()?.scene(scene).and_then(|s| s.source_file) else {
        return Ok(None);
    };
    let files = e.files()?;
    let level = files
        .files
        .get(file)
        .ok_or_else(|| host("missing RenderSettings scene file"))?;
    let mut settings = level
        .file
        .objects
        .iter()
        .filter(|o| o.class_id == crate::class_id::RENDER_SETTINGS);
    let first = settings.next();
    if settings.next().is_some() {
        return Err(host("multiple RenderSettings objects in one scene"));
    }
    Ok(first.map(|o| Source {
        file,
        path_id: o.path_id,
    }))
}

pub(in crate::native::bind) fn render_settings_object(e: &Engine, vm: &mut Runtime) -> R<Value> {
    let scene = e.world()?.active_scene;
    let Some(src) = source(e, scene)? else {
        return Ok(Value::Null);
    };
    let id = loader::load(e, vm, src)?.ok_or_else(|| host("unresolved scene RenderSettings"))?;
    e.world()?.wrapper(id)
}

pub(super) fn load(e: &Engine, scene: i32) -> R<(Fields, Option<usize>)> {
    let Some(src) = source(e, scene)? else {
        return Ok((Fields::default(), None));
    };
    let mut fields = e.files()?.decode(src).map_err(crate::native::anyhow_err)?;
    normalize(&mut fields);
    Ok((fields, Some(src.file)))
}

// The renderer reads float channels from the same state that the managed
// accessors edit. Migrate the single ambient color once, before any writes.
fn normalize(fields: &mut Fields) {
    let has_sky = fields.get("m_AmbientSkyColor").is_some();
    for (name, value) in &mut fields.0 {
        if name == "m_AmbientLight" && !has_sky {
            *name = "m_AmbientSkyColor".into();
        }
        if matches!(
            name.as_str(),
            "m_FogColor"
                | "m_AmbientSkyColor"
                | "m_AmbientEquatorColor"
                | "m_AmbientGroundColor"
                | "m_SubtractiveShadowColor"
        ) && let Some(rgba) = packed_color("UnityEngine.Color", Some(value))
        {
            *value = Field::Floats(rgba.to_vec());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{path_for, props, release_scene, static_fields, store};
    use super::*;
    const OWNER: &str = "UnityEngine.RenderSettings";

    #[test]
    fn reflection_texture_and_legacy_cubemap_reference_one_serialized_slot() {
        let mut f = Fields::default();
        let path = path_for(OWNER, "customReflectionTexture", &f);
        let cube = crate::PPtr {
            file_id: 3,
            path_id: 41,
        };
        props::set_field(&mut f, &path, Field::PPtr(cube));
        assert_eq!(f.pptr("m_CustomReflection"), Some(cube));
        let legacy = path_for(OWNER, "customReflection", &f);
        assert_eq!(f.pptr(&legacy), Some(cube));
        props::set_field(&mut f, &legacy, Field::PPtr(crate::PPtr::default()));
        assert!(f.pptr(&path).unwrap().is_null());
    }

    #[test]
    fn packed_fog_and_legacy_ambient_match_the_render_channels() {
        let packed = |n| Field::Struct(Fields(vec![("rgba".into(), Field::Int(n))]));
        let mut f = Fields(vec![
            ("m_FogColor".into(), packed(0xff0080ff)),
            ("m_AmbientLight".into(), packed(0x4200ff00)),
        ]);
        normalize(&mut f);
        assert_eq!(
            f.components("m_FogColor"),
            Some(vec![1., 128. / 255., 0., 1.])
        );
        let path = path_for(OWNER, "ambientLight", &f);
        assert_eq!(f.components(&path), Some(vec![0., 1., 0., 66. / 255.]));
        props::set_field(&mut f, &path, Field::Floats(vec![1.5, 0.8, 0.1, 1.]));
        assert_eq!(
            f.components(&path_for(OWNER, "ambientSkyColor", &f)),
            Some(vec![1.5, 0.8, 0.1, 1.])
        );
        assert!(f.get("m_AmbientLight").is_none());
    }

    fn fog_file(e: &Engine, distance: f32) -> R<usize> {
        use crate::{
            ObjectInfo, SerializedFile, SerializedType,
            typetree::{TypeNode, TypeTree},
        };
        use std::{collections::HashMap, sync::Arc};
        let class_id = crate::class_id::RENDER_SETTINGS;
        let node = |ty: &str, name: &str, level| TypeNode {
            type_name: ty.into(),
            name: name.into(),
            level,
            byte_size: 4,
            is_array: false,
            meta_flag: 0,
        };
        let tree = TypeTree {
            nodes: vec![
                node("RenderSettings", "Base", 0),
                node("float", "m_LinearFogStart", 1),
            ],
        };
        let file = SerializedFile {
            unity_version: String::new(),
            platform: 0,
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
                path_id: 15,
                offset: 0,
                size: 4,
                type_id: 0,
                class_id,
                type_index: Some(0),
            }],
            ref_types: vec![],
            externals: vec![],
            external_guids: vec![],
            by_path: HashMap::from([(15, 0)]),
            source: crysirror_resource::io::memory(distance.to_le_bytes().to_vec()),
        };
        Ok(e.files()?
            .register_content("fog".into(), file, vec![], HashMap::new()))
    }

    #[test]
    #[ignore = "requires original UnityEngine.dll declaring GetRenderSettings"]
    fn original_render_settings_wrapper_tracks_active_scene_source() -> anyhow::Result<()> {
        use crate::native::{bind, session};
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        vm.load_assembly(&std::fs::read(dir.join("mscorlib.dll"))?)?;
        let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.dll"))?)?;
        let e = session::empty_engine(&version, [640, 480]);
        bind::install(&mut vm, &e);
        let first = e.world()?.new_scene("a", "", -1);
        let second = e.world()?.new_scene("b", "", -1);
        for (scene, distance) in [(first, 2.5), (second, 16.)] {
            let file = fog_file(&e, distance)?;
            e.world()?.scene_mut(scene).unwrap().source_file = Some(file);
        }
        let mut seen = Vec::new();
        for (scene, distance) in [(first, 2.5), (second, 16.), (first, 2.5)] {
            e.world()?.active_scene = scene;
            let object = vm
                .invoke_static(asm, OWNER, "GetRenderSettings", &[])?
                .unwrap();
            let src = source(&e, scene)?.unwrap();
            let id = e.world()?.id(&object)?;
            assert_eq!(id, e.loaded.lock().unwrap()[&src]);
            assert_eq!(
                vm.invoke_static(asm, OWNER, "get_fogStartDistance", &[])?,
                Some(Value::F32(distance))
            );
            seen.push(object);
        }
        assert_ne!(seen[0], seen[1]);
        assert_eq!(seen[0], seen[2]);
        Ok(())
    }

    #[test]
    fn scene_switch_keeps_linear_fog_local_until_release() -> anyhow::Result<()> {
        // Keep a decoded scene open while another scene has no source file.
        let e = crate::native::session::empty_engine("", [640, 480]);
        let index = fog_file(&e, 2.5)?;
        let first = e.world()?.new_scene("a", "", -1);
        let second = e.world()?.new_scene("b", "", -1);
        e.world()?.scene_mut(first).unwrap().source_file = Some(index);
        assert_eq!(
            source(&e, first)?,
            Some(Source {
                file: index,
                path_id: 15
            })
        );
        assert_eq!(source(&e, second)?, None);
        for (scene, distance) in [(first, 12.5), (second, 41.)] {
            e.world()?.active_scene = scene;
            let (f, file) = static_fields(&e, OWNER)?;
            assert_eq!(file, (scene == first).then_some(index));
            assert_eq!(f.float("m_LinearFogStart"), (scene == first).then_some(2.5));
            for (prop, n) in [
                ("fogStartDistance", distance),
                ("fogEndDistance", distance * 2.),
            ] {
                store(&e, OWNER, None, &path_for(OWNER, prop, &f), Field::Float(n))?;
            }
        }
        e.world()?.active_scene = first;
        let (f, _) = static_fields(&e, OWNER)?;
        assert_eq!(f.float("m_LinearFogStart"), Some(12.5));
        assert_eq!(f.float("m_LinearFogEnd"), Some(25.));
        release_scene(&e, first)?;
        assert_eq!(
            static_fields(&e, OWNER)?.0.float("m_LinearFogStart"),
            Some(2.5)
        );
        e.world()?.active_scene = second;
        assert_eq!(
            static_fields(&e, OWNER)?.0.float("m_LinearFogEnd"),
            Some(82.)
        );
        Ok(())
    }
}
