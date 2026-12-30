// SPDX-License-Identifier: MPL-2.0
//! LightmapSettings stores scene-local texture references. LightmapData
//! changed its managed field names before the class 157 serialized rows
//! acquired a shadow mask and renamed their second texture.
use crate::{
    PPtr,
    managed::{Fields, Value as Field},
    native::{
        Engine, R, Shared,
        bind::{auto, material, on, props},
        host,
    },
};
use crysirror_dotnet::clr::{
    Runtime, TypeHandle, Value,
    metadata::TypeSig,
    value::{ManagedByRef, ObjectData},
};

const SETTINGS: &str = "UnityEngine.LightmapSettings";
const DATA: &str = "UnityEngine.LightmapData";
const MAPS: &str = "m_Lightmaps";
const COLOR: &str = "m_Lightmap";
const INDIRECT: &str = "m_IndirectLightmap";
const DIR: &str = "m_DirLightmap";
const MASK: &str = "m_ShadowMask";
type Columns = &'static [(&'static str, &'static str)];

// Only the level of this scene owns its LightmapSettings. A runtime-created
// scene has no level and must not inherit another loaded scene's atlas.
pub(in crate::native::bind) fn load(e: &Engine, scene: i32) -> R<(Fields, Option<usize>)> {
    let Some(file) = e.world()?.scene(scene).and_then(|s| s.source_file) else {
        return Ok((Fields::default(), None));
    };
    let files = e.files()?;
    let level = files
        .files
        .get(file)
        .ok_or_else(|| host("missing LightmapSettings scene file"))?;
    let mut objects = level.file.objects.iter().filter(|o| o.class_id == 157);
    let Some(object) = objects.next() else {
        return Ok((Fields::default(), None));
    };
    if objects.next().is_some() {
        return Err(host("multiple LightmapSettings objects in one scene"));
    }
    let src = crate::native::assets::Source {
        file,
        path_id: object.path_id,
    };
    let fields = files.decode(src).map_err(crate::native::anyhow_err)?;
    Ok((fields, Some(file)))
}

fn columns(fields: &[&str]) -> R<Columns> {
    match fields {
        [COLOR] => Ok(&[(COLOR, COLOR)]),
        [COLOR, INDIRECT] => Ok(&[(COLOR, COLOR), (INDIRECT, INDIRECT)]),
        ["m_Light", "m_Dir"] => Ok(&[("m_Light", COLOR), ("m_Dir", INDIRECT)]),
        ["m_Light", "m_Dir", MASK] => Ok(&[("m_Light", COLOR), ("m_Dir", DIR), (MASK, MASK)]),
        _ => Err(host(format!("unsupported LightmapData fields {fields:?}"))),
    }
}

fn layout(e: &Engine, vm: &Runtime) -> R<(TypeHandle, Columns)> {
    let data = e.managed_type(vm, DATA)?;
    let texture = vm.find_type(data.assembly, "UnityEngine.Texture2D")?;
    let asm = vm.assembly(data.assembly)?;
    let mut names = Vec::new();
    for &token in &asm.type_def(data.token)?.fields {
        let field = asm.field(token)?;
        if field.flags & 0x10 != 0 {
            continue;
        }
        if field.ty != TypeSig::Class(texture.token) {
            return Err(host(format!(
                "non-Texture2D field LightmapData.{}",
                field.name
            )));
        }
        names.push(field.name.as_str());
    }
    Ok((data, columns(&names)?))
}

// Both serialized spellings can occur when an older asset is loaded by
// a newer player. An explicit null in the current field takes precedence.
fn pointer(row: &Fields, name: &str) -> R<Option<PPtr>> {
    let value = row.get(name).or_else(|| match name {
        DIR => row.get(INDIRECT),
        INDIRECT => row.get(DIR),
        _ => None,
    });
    match value {
        None => Ok(None),
        Some(Field::PPtr(p)) => Ok(Some(*p)),
        _ => Err(host(format!("invalid lightmap texture reference {name}"))),
    }
}

// Old Dual lightmaps and CombinedDirectional both use enum value 1.
// Only the latter encodes a shading direction in the second texture.
pub(crate) fn direction_key(
    e: &Engine,
    vm: &Runtime,
    settings: &Fields,
    row: &Fields,
) -> R<Option<&'static str>> {
    if row.get(DIR).is_some() {
        return Ok(Some(DIR));
    }
    if row.get(INDIRECT).is_none() || settings.int("m_LightmapsMode") != Some(1) {
        return Ok(None);
    }
    let (_, columns) = layout(e, vm)?;
    Ok(columns
        .iter()
        .any(|&(name, _)| name == "m_Dir")
        .then_some(INDIRECT))
}

fn store(e: &Engine, vm: &mut Runtime, value: &Value) -> R<()> {
    let (data, columns) = layout(e, vm)?;
    let mut rows = Vec::new();
    if !value.is_null() {
        let array = value.as_object()?;
        let count = match vm.heap.get(array)? {
            ObjectData::Array {
                element_type,
                lengths,
                lower_bounds,
                ..
            } if element_type == &data && lengths.len() == 1 && lower_bounds.as_slice() == [0] => {
                lengths[0]
            }
            _ => return Err(host("expected a LightmapData[]")),
        };
        rows.try_reserve_exact(count)
            .map_err(|_| host("lightmap array storage"))?;
        for index in 0..count {
            let item = vm.read_byref(&ManagedByRef::ArrayElement { array, index })?;
            let mut row = Fields::default();
            for &(src, dst) in columns {
                let value = if item.is_null() {
                    Value::Null
                } else {
                    vm.get_field(item.as_object()?, src)?
                };
                let ptr = if value.is_null() {
                    PPtr::default()
                } else {
                    let w = e.world()?;
                    let id = w.id(&value)?;
                    if w.obj(id)?.class != material::CLASS_TEXTURE_2D {
                        return Err(host(format!("LightmapData.{src} requires Texture2D")));
                    }
                    PPtr {
                        file_id: props::INSTANCE_FILE,
                        path_id: i64::from(id),
                    }
                };
                row.0.push((dst.into(), Field::PPtr(ptr)));
            }
            rows.push(Field::Struct(row));
        }
    }
    // A rejected row must leave every previously published atlas intact.
    auto::store(e, SETTINGS, None, MAPS, Field::Array(rows))
}

fn read(e: &Engine, vm: &mut Runtime) -> R<Value> {
    let (data, columns) = layout(e, vm)?;
    let (settings, file) = auto::static_fields(e, SETTINGS)?;
    let rows = match settings.get(MAPS) {
        None => &[][..],
        Some(Field::Array(rows)) => rows.as_slice(),
        _ => return Err(host("expected a serialized LightmapData array")),
    };
    let array = vm.new_array(data.clone(), vec![Value::Null; rows.len()])?;
    let _root = vm.root(array)?;
    for (index, row) in rows.iter().enumerate() {
        let Field::Struct(row) = row else {
            return Err(host(format!("invalid LightmapData row {index}")));
        };
        // Resolving a file PPtr can run managed code. Keep this object and
        // all earlier rows reachable through the rooted destination array.
        let item = vm.new_object(&data)?;
        vm.write_byref(
            &ManagedByRef::ArrayElement { array, index },
            Value::Object(item),
        )?;
        for &(dst, src) in columns {
            let ptr = pointer(row, src)?;
            if let Some(p) = ptr
                && p.file_id == props::INSTANCE_FILE
            {
                i32::try_from(p.path_id)
                    .map_err(|_| host("lightmap texture instance ID out of range"))?;
            }
            let value = props::resolve_pointer(e, vm, file, ptr)?;
            vm.set_field(item, dst, value)?;
        }
    }
    Ok(Value::Object(array))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, SETTINGS, &["set_lightmaps"], 1, true, |e, vm, a| {
        store(e, vm, &a[0])?;
        Ok(None)
    });
    on(vm, e, SETTINGS, &["get_lightmaps"], 0, true, |e, vm, _| {
        read(e, vm).map(Some)
    });
}

#[cfg(test)]
mod scene_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_and_managed_names_cover_each_texture_without_aliasing_the_mask() -> anyhow::Result<()>
    {
        assert_eq!(columns(&[COLOR])?, &[(COLOR, COLOR)]);
        assert_eq!(columns(&[COLOR, INDIRECT])?[1], (INDIRECT, INDIRECT));
        assert_eq!(columns(&["m_Light", "m_Dir"])?[1], ("m_Dir", INDIRECT));
        assert_eq!(columns(&["m_Light", "m_Dir", MASK])?[2], (MASK, MASK));
        assert!(columns(&["m_Dir", MASK]).is_err());
        let ptr = PPtr {
            file_id: 1,
            path_id: 45,
        };
        let mut row = Fields(vec![(INDIRECT.into(), Field::PPtr(ptr))]);
        assert_eq!(pointer(&row, DIR)?, Some(ptr));
        assert_eq!(pointer(&row, MASK)?, None);
        row.0.push((DIR.into(), Field::PPtr(PPtr::default())));
        assert!(pointer(&row, DIR)?.unwrap().is_null());
        row.0.push((MASK.into(), Field::Int(5)));
        assert!(pointer(&row, MASK).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires original UnityEngine or CoreModule with LightmapData"]
    fn installed_lightmaps_keep_null_indices_and_copy_rows_per_scene() -> anyhow::Result<()> {
        use crate::native::session;
        use anyhow::Context;
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let mut vm = Runtime::with_game_config(Default::default());
        for name in [
            "mscorlib.dll",
            "netstandard.dll",
            "UnityEngine.ScriptingModule.dll",
        ] {
            if dir.join(name).is_file() {
                vm.load_assembly(&std::fs::read(dir.join(name))?)?;
            }
        }
        let file = ["UnityEngine.CoreModule.dll", "UnityEngine.dll"]
            .into_iter()
            .map(|name| dir.join(name))
            .find(|p| p.is_file())
            .context("managed module")?;
        let asm = vm.load_assembly(&std::fs::read(file)?)?;
        let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
        install(&mut vm, &e);
        let first = e.world()?.new_scene("First", "First.unity", 0);
        let second = e.world()?.new_scene("Second", "Second.unity", 1);
        e.world()?.active_scene = first;
        let (data, columns) = layout(&e, &vm)?;
        let texture = vm.find_type(asm, "UnityEngine.Texture2D")?;
        let row = vm.new_object(&data)?;
        let _root = vm.root(row)?;
        let mut expected = Vec::new();
        for &(name, _) in columns {
            let object = vm.new_object(&texture)?;
            material::new_asset(
                &e,
                &mut vm,
                object,
                material::CLASS_TEXTURE_2D,
                name,
                Fields::default(),
            )?;
            vm.set_field(row, name, Value::Object(object))?;
            expected.push(Value::Object(object));
        }
        let set = vm.find_method(asm, SETTINGS, "set_lightmaps", 1)?;
        let get = vm.find_method(asm, SETTINGS, "get_lightmaps", 0)?;
        let array = vm.new_array(data, vec![Value::Null, Value::Object(row)])?;
        vm.invoke(set.clone(), &[Value::Object(array)])?;
        vm.set_field(row, columns[0].0, Value::Null)?;
        auto::store(&e, SETTINGS, None, "m_LightmapsMode", Field::Int(1))?;
        let (settings, _) = auto::static_fields(&e, SETTINGS)?;
        let Field::Struct(saved) = &settings.array(MAPS).unwrap()[1] else {
            unreachable!()
        };
        let key = direction_key(&e, &vm, &settings, saved)?;
        assert_eq!(
            key.is_some(),
            columns.iter().any(|&(src, _)| src == "m_Dir")
        );
        e.world()?.active_scene = second;
        let empty = vm.invoke(get.clone(), &[])?.unwrap();
        assert!(vm.array_values(&empty)?.is_empty());
        e.world()?.active_scene = first;
        let out = vm.invoke(get.clone(), &[])?.unwrap();
        let _root_out = vm.root(out.as_object()?)?;
        let rows = vm.array_values(&out)?;
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[1], Value::Object(row));
        for (&(name, _), tex) in columns.iter().zip(expected) {
            assert_eq!(vm.get_field(rows[0].as_object()?, name)?, Value::Null);
            assert_eq!(vm.get_field(rows[1].as_object()?, name)?, tex);
        }
        vm.invoke(set, &[Value::Null])?;
        let empty = vm.invoke(get, &[])?.unwrap();
        assert!(vm.array_values(&empty)?.is_empty());
        Ok(())
    }
}
