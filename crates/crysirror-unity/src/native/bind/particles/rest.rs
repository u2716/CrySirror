// SPDX-License-Identifier: MPL-2.0
//! Remaining ParticleSystem natives: texture-sheet sprites, trigger/collision
//! queries, renderer meshes and vertex streams, and mesh baking.
//!
//! Collision events use the scene solver. Trigger volumes remain unsupported. Baked
//! meshes use live quads or the retained samples for per-particle trails.
use super::{on, owner, props};
use crate::managed::{self, Fields};
use crate::native::{Engine, R, Shared, host};
use crysirror_dotnet::clr::{Runtime, Value};

const PSR: &str = "UnityEngine.ParticleSystemRenderer";
const UV: &str = "UnityEngine.ParticleSystem+TextureSheetAnimationModule";
const EXTENSIONS: &str = "UnityEngine.ParticleSystemExtensionsImpl";
const MESH_SLOTS: [&str; 4] = ["m_Mesh", "m_Mesh1", "m_Mesh2", "m_Mesh3"];

fn pptr(e: &Engine, v: &Value) -> R<managed::Value> {
    let target = e.world()?.try_id(v);
    Ok(managed::Value::PPtr(target.map_or(crate::PPtr::default(), |t| crate::PPtr { file_id: props::INSTANCE_FILE, path_id: i64::from(t) })))
}

fn object_list(e: &Engine, id: i32, path: &str) -> R<Vec<managed::Value>> {
    let (f, _) = props::component_fields(e, id)?;
    Ok(match props::field(&f, path) {
        Some(managed::Value::Array(v)) => v.clone(),
        _ => Vec::new(),
    })
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    // ---- Texture sheet sprites ----
    const SPRITES: &str = "UVModule.sprites";
    let add = |e: &Engine, id: i32, sprite: &Value| -> R<()> {
        let mut list = object_list(e, id, SPRITES)?;
        list.push(managed::Value::Struct(Fields(vec![("sprite".into(), pptr(e, sprite)?)])));
        props::update_fields(e, id, |f| props::set_field(f, SPRITES, managed::Value::Array(list)))
    };
    let remove = |e: &Engine, id: i32, index: i32| -> R<()> {
        let mut list = object_list(e, id, SPRITES)?;
        let i = usize::try_from(index).ok().filter(|&i| i < list.len()).ok_or_else(|| host("TextureSheetAnimationModule sprite index out of range"))?;
        list.remove(i);
        props::update_fields(e, id, |f| props::set_field(f, SPRITES, managed::Value::Array(list)))
    };
    on(vm, e, UV, &["AddSprite"], 2, true, move |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        add(e, id, &a[1]).map(|_| None)
    });
    on(vm, e, UV, &["AddSprite_Injected"], 2, true, move |e, vm, a| {
        let Some(id) = owner(e, vm, &a[0], true)? else { return Ok(None) };
        add(e, id, &a[1]).map(|_| None)
    });
    on(vm, e, UV, &["RemoveSprite"], 2, true, move |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        remove(e, id, a[1].as_i32()?).map(|_| None)
    });
    on(vm, e, UV, &["RemoveSprite_Injected"], 2, true, move |e, vm, a| {
        let Some(id) = owner(e, vm, &a[0], true)? else { return Ok(None) };
        remove(e, id, a[1].as_i32()?).map(|_| None)
    });

    // ---- Trigger volumes ----
    on(vm, e, EXTENSIONS, &["GetSafeTriggerParticlesSize"], 2, true, |_, _, _| Ok(Some(Value::I32(0))));
    on(vm, e, EXTENSIONS, &["GetTriggerParticles"], 3, true, |_, vm, a| {
        if let Value::Object(list) = &a[2] {
            vm.list_assign(*list, Vec::new())?;
        }
        Ok(Some(Value::I32(0)))
    });
    on(vm, e, EXTENSIONS, &["SetTriggerParticles"], 5, true, |_, _, _| Ok(None));

    // ---- Renderer meshes (up to four) ----
    on(vm, e, PSR, &["Internal_GetMeshCount"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let (f, _) = props::component_fields(e, id)?;
        let n = MESH_SLOTS.iter().filter(|k| matches!(props::field(&f, k), Some(managed::Value::PPtr(p)) if !p.is_null())).count();
        Ok(Some(Value::I32(n as i32)))
    });
    on(vm, e, PSR, &["GetMeshes"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let array = a[1].as_object()?;
        let len = vm.array_values(&a[1])?.len();
        let mut n = 0;
        for k in MESH_SLOTS {
            let v = props::get_object(e, vm, id, k)?;
            if v.is_null() || n >= len {
                continue;
            }
            vm.write_byref(&crysirror_dotnet::clr::value::ManagedByRef::ArrayElement { array, index: n }, v)?;
            n += 1;
        }
        Ok(Some(Value::I32(n as i32)))
    });
    on(vm, e, PSR, &["SetMeshes"], 2, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let items = if a[1].is_null() { Vec::new() } else { vm.array_values(&a[1])? };
        let size = usize::try_from(a[2].as_i32()?).unwrap_or(0).min(items.len()).min(4);
        for (i, k) in MESH_SLOTS.iter().enumerate() {
            let v = if i < size { items[i].clone() } else { Value::Null };
            props::set_object(e, id, k, &v)?;
        }
        Ok(None)
    });

    // 5.5 has a single bit mask. From 5.6 the API accepts a list of
    // individual fields, whose enum ordinals are not bit values.
    if e.unity_version.starts_with("5.5.") {
        const FIELDS: i32 = (1 << 14) - 1;
        const BASE: i32 = 1 | 2 | 8 | 16; // Position, Normal, Color, UV
        for (name, n) in [("Internal_SetVertexStreams", 2), ("Internal_GetEnabledVertexStreams", 1)] {
            on(vm, e, PSR, &[name], n, false, move |e, _, a| {
                let id = e.world()?.id(&a[0])?;
                let mask = a[1].as_i32()? & FIELDS;
                let bits = props::get_num(e, id, "m_VertexStreams", f64::from(BASE))? as i32;
                if n == 1 { return Ok(Some(Value::I32(bits & mask))); }
                let next = if crate::native::math::bool_arg(&a[2])? { bits | mask } else { bits & !mask };
                props::update_fields(e, id, |f| props::set_field(f, "m_VertexStreams", managed::Value::Int(i64::from(next))))?;
                Ok(None)
            });
        }
    }

    // ---- Vertex streams (ParticleSystemVertexStream values) ----
    fn streams(e: &Engine, id: i32) -> R<Vec<i32>> {
        let (f, _) = props::component_fields(e, id)?;
        Ok(match props::field(&f, "m_VertexStreams") {
            Some(managed::Value::Bytes(b)) => b.iter().map(|&x| i32::from(x)).collect(),
            Some(managed::Value::Array(v)) => v.iter().filter_map(|x| props::num(Some(x)).map(|n| n as i32)).collect(),
            // Position, Normal, Color, UV.
            _ => vec![0, 1, 3, 4],
        })
    }
    for name in ["GetActiveVertexStreams", "GetActiveVertexStreamsInternal"] {
        on(vm, e, PSR, &[name], 1, false, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let list = streams(e, id)?.into_iter().map(Value::I32).collect();
            vm.list_assign(a[1].as_object()?, list)?;
            Ok(None)
        });
    }
    for name in ["SetActiveVertexStreams", "SetActiveVertexStreamsInternal"] {
        on(vm, e, PSR, &[name], 1, false, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let items = vm.list_values(a[1].as_object()?)?;
            let bytes = items.iter().map(|v| v.as_i32().map(|n| n.clamp(0, 255) as u8)).collect::<R<Vec<_>>>()?;
            props::update_fields(e, id, |f| props::set_field(f, "m_VertexStreams", managed::Value::Bytes(bytes)))?;
            Ok(None)
        });
    }

    on(vm, e, PSR, &["BakeMesh"], 3, false, super::baking::mesh);
    on(vm, e, PSR, &["BakeTrailsMesh"], 3, false, super::trails::bake);
}
