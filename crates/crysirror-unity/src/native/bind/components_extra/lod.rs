// SPDX-License-Identifier: MPL-2.0
//! LODGroup state shared with the camera's level selection.
use super::{me, on, props};
use crate::{
    managed::{Fields, Value as Field},
    native::{
        Engine, R, Shared,
        bind::core,
        host,
        math::{bool_arg, boolean},
        world::Kind,
    },
};
use crysirror_dotnet::clr::{Runtime, Value};

fn rows(group: &Fields) -> R<&[Field]> {
    match group.get("m_LODs") {
        None => Ok(&[]), // A newly attached group has no levels.
        Some(Field::Array(levels)) => Ok(levels),
        Some(_) => Err(host("expected LODGroup.m_LODs array")),
    }
}

fn count(group: &Fields) -> R<i32> {
    i32::try_from(rows(group)?.len()).map_err(|_| host("LODGroup level count exceeds Int32"))
}

struct StoredLevel {
    height: f32,
    fade: Option<f32>,
    renderers: Vec<crate::PPtr>,
}

fn decode(level: &Field) -> R<StoredLevel> {
    let Field::Struct(fields) = level else {
        return Err(host("expected serialized LOD"));
    };
    let height = fields
        .float("screenRelativeHeight")
        .ok_or_else(|| host("missing LOD height"))?;
    let fade = match fields.get("fadeTransitionWidth") {
        None => None,
        Some(Field::Float(v)) => Some(*v as f32),
        Some(_) => return Err(host("invalid LOD fade width")),
    };
    let refs = fields
        .array("renderers")
        .ok_or_else(|| host("expected LOD renderer array"))?;
    let mut renderers = Vec::with_capacity(refs.len());
    for entry in refs {
        let Field::Struct(r) = entry else {
            return Err(host("expected LODRenderer"));
        };
        renderers.push(
            r.pptr("renderer")
                .ok_or_else(|| host("missing LODRenderer.renderer"))?,
        );
    }
    Ok(StoredLevel {
        height: height as f32,
        fade,
        renderers,
    })
}

// Collect only the fields we need under the world lock. PPtr resolution
// can load objects and must happen after releasing it.
fn snapshot(e: &Engine, id: i32) -> R<(Vec<StoredLevel>, Option<usize>)> {
    props::with_fields(e, id, |f, file| {
        Ok((rows(f)?.iter().map(decode).collect::<R<Vec<_>>>()?, file))
    })?
}

pub(super) fn renderer_ids(e: &Engine, vm: &mut Runtime, id: i32) -> R<Vec<i32>> {
    let (levels, file) = snapshot(e, id)?;
    let mut ids = Vec::new();
    for ptr in levels.into_iter().flat_map(|level| level.renderers) {
        if !ptr.is_null() {
            let renderer = props::resolve_pointer(e, vm, file, Some(ptr))?;
            ids.extend(e.world()?.try_id(&renderer));
        }
    }
    Ok(ids)
}

// Both SetLODS and SetLODs take LOD[]. The former's original value type
// has only a transition height and renderer array. A width is serialized
// only when the loaded assembly actually supplies that member.
fn level<'a>(
    fields: impl Iterator<Item = R<(&'a str, &'a Value)>>,
    renderer_array: impl Fn(&Value) -> R<Vec<Field>>,
) -> R<Field> {
    let mut height = None;
    let mut width = None;
    let mut renderers = None;
    for field in fields {
        match field? {
            ("screenRelativeTransitionHeight", Value::F32(v)) => height = Some(*v),
            ("fadeTransitionWidth", Value::F32(v)) => width = Some(*v),
            ("renderers", array) => renderers = Some(renderer_array(array)?),
            (name, _) => return Err(host(format!("unsupported LOD field {name}"))),
        }
    }
    let height = height.ok_or_else(|| host("LOD missing screenRelativeTransitionHeight"))?;
    let renderers = renderers.ok_or_else(|| host("LOD missing renderers"))?;
    let mut row = vec![(
        "screenRelativeHeight".into(),
        Field::Float(f64::from(height)),
    )];
    if let Some(width) = width {
        row.push(("fadeTransitionWidth".into(), Field::Float(f64::from(width))));
    }
    row.push(("renderers".into(), Field::Array(renderers)));
    Ok(Field::Struct(Fields(row)))
}

fn renderer_entries(e: &Engine, vm: &Runtime, array: &Value) -> R<Vec<Field>> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let refs = vm.array_values(array)?;
    let w = e.world()?;
    let mut entries = Vec::with_capacity(refs.len());
    for renderer in &refs {
        let ptr = if renderer.is_null() {
            crate::PPtr::default()
        } else {
            crate::PPtr {
                file_id: props::INSTANCE_FILE,
                path_id: i64::from(w.id(renderer)?),
            }
        };
        entries.push(Field::Struct(Fields(vec![(
            "renderer".into(),
            Field::PPtr(ptr),
        )])));
    }
    Ok(entries)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared, owner: &'static str) {
    on(vm, e, owner, &["get_lodCount"], 0, false, |e, _, a| {
        let n = props::with_fields(e, me(e, a)?, |f, _| count(f))??;
        Ok(Some(Value::I32(n)))
    });
    on(vm, e, owner, &["get_enabled"], 0, false, |e, _, a| {
        let w = e.world()?;
        let Kind::Component(c) = &w.obj(w.id(&a[0])?)?.kind else {
            return Err(host("expected LODGroup component"));
        };
        Ok(boolean(c.enabled))
    });
    on(vm, e, owner, &["set_enabled"], 1, false, |e, vm, a| {
        core::set_behaviour_enabled(e, vm, me(e, a)?, bool_arg(&a[1])?, true)?;
        Ok(None)
    });
    on(vm, e, owner, &["GetLODs"], 0, false, |e, vm, a| {
        let (levels, file) = snapshot(e, me(e, a)?)?;
        let lod_ty = e.managed_type(vm, "UnityEngine.LOD")?;
        let renderer_ty = e.managed_type(vm, "UnityEngine.Renderer")?;
        let mut out = Vec::with_capacity(levels.len());
        for level in levels {
            let mut refs = Vec::with_capacity(level.renderers.len());
            for ptr in level.renderers {
                refs.push(props::resolve_pointer(e, vm, file, Some(ptr))?);
            }
            let array = vm.new_array(renderer_ty.clone(), refs)?;
            let Value::Struct(mut row) = vm.default_value(&lod_ty)? else {
                return Err(host("LOD layout"));
            };
            for (field, slot) in row.fields.iter_mut() {
                *slot = match vm
                    .assembly(field.assembly)?
                    .field(field.token)?
                    .name
                    .as_str()
                {
                    "screenRelativeTransitionHeight" => Value::F32(level.height),
                    "fadeTransitionWidth" => {
                        Value::F32(level.fade.ok_or_else(|| host("missing LOD fade width"))?)
                    }
                    "renderers" => Value::Object(array),
                    name => return Err(host(format!("unsupported LOD field {name}"))),
                };
            }
            out.push(Value::Struct(row));
        }
        Ok(Some(Value::Object(vm.new_array(lod_ty, out)?)))
    });
    on(vm, e, owner, &["SetLODs"], 1, false, |e, vm, a| {
        let id = me(e, a)?;
        let vm: &Runtime = vm;
        let items = if a[1].is_null() {
            Vec::new()
        } else {
            vm.array_values(&a[1])?
        };
        let mut levels = Vec::with_capacity(items.len());
        for item in &items {
            let Value::Struct(row) = item else {
                return Err(host("expected LOD struct"));
            };
            let fields = row.fields.iter().map(|(f, value)| {
                Ok((
                    vm.assembly(f.assembly)?.field(f.token)?.name.as_str(),
                    value,
                ))
            });
            levels.push(level(fields, |array| renderer_entries(e, vm, array))?);
        }
        props::update_fields(e, id, |f| {
            props::set_field(f, "m_LODs", Field::Array(levels))
        })?;
        Ok(None)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_levels_follow_managed_layout_and_count_tracks_replacement() {
        let height = Value::F32(0.75);
        let width = Value::F32(0.125);
        let refs = Value::Null;
        let fields = [
            ("screenRelativeTransitionHeight", &height),
            ("renderers", &refs),
            ("fadeTransitionWidth", &width),
        ];
        let encode = |n| level(fields.iter().take(n).copied().map(Ok), |_| Ok(vec![]));
        let old = encode(2).unwrap();
        let new = encode(3).unwrap();
        let (Field::Struct(a), Field::Struct(b)) = (&old, &new) else {
            panic!()
        };
        assert_eq!(a.float("screenRelativeHeight"), Some(0.75));
        assert_eq!(a.array("renderers").unwrap().len(), 0);
        assert!(a.get("fadeTransitionWidth").is_none());
        assert_eq!(b.float("fadeTransitionWidth"), Some(0.125));
        assert_eq!(decode(&old).unwrap().fade, None);
        assert_eq!(decode(&new).unwrap().fade, Some(0.125));
        assert!(encode(1).is_err());

        let mut group = Fields(vec![("m_LodCount".into(), Field::Int(42))]);
        props::set_field(&mut group, "m_LODs", Field::Array(vec![old, new]));
        assert_eq!(count(&group).unwrap(), 2);
        props::set_field(&mut group, "m_LODs", Field::Array(Vec::new()));
        assert_eq!(count(&group).unwrap(), 0);
        props::set_field(&mut group, "m_LODs", Field::Int(1));
        assert!(count(&group).is_err());
    }

    #[test]
    fn renderer_slots_preserve_nulls_and_reject_malformed_references() {
        let ptr = crate::PPtr {
            file_id: props::INSTANCE_FILE,
            path_id: 71,
        };
        let entry = |p| Field::Struct(Fields(vec![("renderer".into(), Field::PPtr(p))]));
        let row = |refs| {
            Field::Struct(Fields(vec![
                ("screenRelativeHeight".into(), Field::Float(0.375)),
                ("renderers".into(), Field::Array(refs)),
            ]))
        };
        let null = crate::PPtr::default();
        let saved = decode(&row(vec![entry(ptr), entry(null), entry(ptr)])).unwrap();
        assert_eq!(saved.height, 0.375);
        assert_eq!(saved.renderers, [ptr, null, ptr]);
        assert!(decode(&row(vec![Field::Struct(Fields::default())])).is_err());
    }
}
