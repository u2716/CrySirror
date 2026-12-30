// SPDX-License-Identifier: MPL-2.0
//! Renderer lightmap association and atlas UV transform. The old direct
//! properties, LightmapType methods and checked IntPtr calls share one
//! pair of serialized slots, also read by the static mesh batcher.
use super::{Engine, Fields, R, Shared, host, modern_mono, on, props};
use crate::managed::Value as Field;
use crate::native::bind::native_entry;
use crate::native::bind::props::mono6::{conflicting_core_target, matches_call, valid_reference};
use crysirror_dotnet::clr::{Runtime, Value, metadata::TypeSig, runtime::MethodKey};
use glam::Vec4;

const OWNER: &str = "UnityEngine.Renderer";
const KIND: &str = "UnityEngineInternal.LightmapType";
const VECTOR: &str = "UnityEngine.Vector4";
const GET_INDEX: &str = "GetLightmapIndex_Injected";
const SET_INDEX: &str = "SetLightmapIndex_Injected";
const GET_ST: &str = "GetLightmapST_Injected";
const SET_ST: &str = "SetLightmapST_Injected";
const SET_STATIC_ST: &str = "SetStaticLightmapST_Injected";

const SLOTS: [(&str, &str); 2] = [
    ("m_LightmapIndex", "m_LightmapTilingOffset"),
    ("m_LightmapIndexDynamic", "m_LightmapTilingOffsetDynamic"),
];

const IDENTITY_ST: [f32; 4] = [1., 1., 0., 0.];

fn st_field(f: &Fields, key: &str) -> [f32; 4] {
    f.components(key)
        .and_then(|v| <[f32; 4]>::try_from(v).ok())
        .unwrap_or(IDENTITY_ST)
}

/// mesh::static_batch::append_range has already transformed the atlas UVs.
/// A later property write is observable to scripts but cannot move that chart.
pub(crate) fn baked_atlas_st(_e: &Engine, _vm: &Runtime, f: &Fields) -> [f32; 4] {
    if super::static_batch_range(f).is_some() {
        return IDENTITY_ST;
    }
    st_field(f, SLOTS[0].1)
}

fn slot(tag: &Value) -> R<(&'static str, &'static str)> {
    match tag.as_i32()? {
        0 => Ok(SLOTS[0]),
        1 => Ok(SLOTS[1]),
        _ => Err(host("invalid lightmap type")),
    }
}

fn index(e: &Engine, id: i32, field: &str) -> R<Option<Value>> {
    let raw = props::with_fields(e, id, |f, _| f.int(field))?;
    // Both UInt16 fields share the retail sentinel. 0xfffe remains visible
    // to CIL even though it never selects a texture in the atlas.
    let index = raw.map_or(-1, crate::native::realtime_gi_2017::managed_index);
    Ok(Some(Value::I32(index)))
}

fn set_index(e: &Engine, id: i32, field: &str, n: i32) -> R<Option<Value>> {
    let value = if n == -1 {
        u16::MAX
    } else if let Ok(n) = u16::try_from(n) {
        n
    } else {
        e.warn("Lightmap index must be less than 65535");
        u16::MAX
    };
    props::update_fields(e, id, |f| {
        props::set_field(f, field, Field::Int(i64::from(value)));
    })?;
    Ok(None)
}

fn read_st(e: &Engine, vm: &mut Runtime, id: i32, field: &str, out: &Value) -> R<Option<Value>> {
    let st = props::with_fields(e, id, |f, _| st_field(f, field))?;
    e.layouts.put_vec4(vm, out, Vec4::from_array(st))?;
    Ok(None)
}

fn write_st(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    field: &str,
    input: &Value,
    static_call: bool,
) -> R<Option<Value>> {
    let st = e.layouts.vec4(vm, input)?;
    if !st.is_finite() {
        return Err(host(
            "nonfinite Renderer lightmap UV transform not supported",
        ));
    }
    let (old, batched) = props::with_fields(e, id, |f, _| {
        (
            st_field(f, field),
            static_call && super::static_batch_range(f).is_some(),
        )
    })?;
    if batched {
        let name = {
            let w = e.world()?;
            w.obj(w.owner(id)?)?.name.clone()
        };
        e.warn(format!(
            "The renderer {name} is a part of a static batch. Setting the lightmap scale and offset will not affect the rendering. The scale and offset is already burnt into the lightmapping UVs in the static batch."
        ));
    }
    if old != st.to_array() {
        props::update_fields(e, id, |f| {
            props::set_field(f, field, Field::Floats(st.to_array().to_vec()));
        })?;
    }
    Ok(None)
}

fn typed(e: &Engine, vm: &mut Runtime, id: i32, op: &str, args: &[Value]) -> R<Option<Value>> {
    match (op, args) {
        (GET_INDEX, [tag]) => index(e, id, slot(tag)?.0),
        (SET_INDEX, [n, tag]) => set_index(e, id, slot(tag)?.0, n.as_i32()?),
        (GET_ST, [tag, out]) => read_st(e, vm, id, slot(tag)?.1, out),
        (SET_ST, [input, tag]) => write_st(e, vm, id, slot(tag)?.1, input, false),
        (SET_STATIC_ST, [input]) => write_st(e, vm, id, SLOTS[0].1, input, true),
        _ => Err(host("unexpected Renderer lightmap ABI")),
    }
}

fn direct_properties(vm: &mut Runtime, e: &Shared, asm: usize, vector: &TypeSig) {
    // A pair of native index properties identifies the two-slot ABI. The
    // older single-slot player may use a narrower serialized index.
    let pair = native_entry(vm, asm, OWNER, "get_realtimeLightmapIndex", 0)
        .is_some_and(|s| s.has_this && s.return_type == TypeSig::I4)
        || native_entry(vm, asm, OWNER, "set_realtimeLightmapIndex", 1).is_some_and(|s| {
            s.has_this && s.params == [TypeSig::I4] && s.return_type == TypeSig::Void
        });
    if pair {
        for (i, name) in ["lightmapIndex", "realtimeLightmapIndex"]
            .into_iter()
            .enumerate()
        {
            let field = SLOTS[i].0;
            let get = format!("get_{name}");
            let set = format!("set_{name}");
            if native_entry(vm, asm, OWNER, &get, 0)
                .is_some_and(|s| s.has_this && s.return_type == TypeSig::I4)
            {
                on(vm, e, OWNER, &[&get], 0, false, move |e, _, a| {
                    let id = e.world()?.id(&a[0])?;
                    index(e, id, field)
                });
            }
            if native_entry(vm, asm, OWNER, &set, 1).is_some_and(|s| {
                s.has_this && s.params == [TypeSig::I4] && s.return_type == TypeSig::Void
            }) {
                on(vm, e, OWNER, &[&set], 1, false, move |e, _, a| {
                    let id = e.world()?.id(&a[0])?;
                    set_index(e, id, field, a[1].as_i32()?)
                });
            }
        }
    }
    for (i, name) in [
        (0, "lightmapTilingOffset"),
        (0, "lightmapScaleOffset"),
        (1, "realtimeLightmapScaleOffset"),
    ] {
        let field = SLOTS[i].1;
        for get in [true, false] {
            let method = format!("INTERNAL_{}_{name}", if get { "get" } else { "set" });
            if native_entry(vm, asm, OWNER, &method, 1).is_some_and(|s| {
                s.has_this
                    && s.params == std::slice::from_ref(vector)
                    && s.return_type == TypeSig::Void
            }) {
                on(vm, e, OWNER, &[&method], 1, false, move |e, vm, a| {
                    let id = e.world()?.id(&a[0])?;
                    if get {
                        read_st(e, vm, id, field, &a[1])
                    } else {
                        write_st(e, vm, id, field, &a[1], i == 0)
                    }
                });
            }
        }
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if conflicting_core_target(vm, e) {
        return;
    }
    let Ok(renderer) = e.managed_type(vm, OWNER) else {
        return;
    };
    let asm = renderer.assembly;
    let Ok(vec) = vm.find_type(asm, VECTOR) else {
        return;
    };
    let vec_ref = TypeSig::ByRef(Box::new(TypeSig::ValueType(vec.token)));
    direct_properties(vm, e, asm, &vec_ref);
    let Ok(kind) = vm.find_type(asm, KIND) else {
        return;
    };
    let kind_type = TypeSig::ValueType(kind.token);
    for (name, sig, key, ret) in [
        (
            GET_INDEX,
            vec![TypeSig::I, kind_type.clone()],
            &["System.IntPtr", KIND][..],
            TypeSig::I4,
        ),
        (
            SET_INDEX,
            vec![TypeSig::I, TypeSig::I4, kind_type.clone()],
            &["System.IntPtr", "System.Int32", KIND][..],
            TypeSig::Void,
        ),
        (
            GET_ST,
            vec![TypeSig::I, kind_type.clone(), vec_ref.clone()],
            &["System.IntPtr", KIND, "UnityEngine.Vector4&"][..],
            TypeSig::Void,
        ),
        (
            SET_ST,
            vec![TypeSig::I, vec_ref.clone(), kind_type],
            &["System.IntPtr", "UnityEngine.Vector4&", KIND][..],
            TypeSig::Void,
        ),
        (
            SET_STATIC_ST,
            vec![TypeSig::I, vec_ref],
            &["System.IntPtr", "UnityEngine.Vector4&"][..],
            TypeSig::Void,
        ),
    ] {
        // In the instance ABI the receiver is implicit and only the
        // Vector4 byref calls have an _Injected suffix. Stripping can
        // leave a setter even when its corresponding getter is absent.
        let instance_name = match name {
            GET_INDEX => "GetLightmapIndex",
            SET_INDEX => "SetLightmapIndex",
            _ => name,
        };
        let arity = sig.len() - 1;
        if native_entry(vm, asm, OWNER, instance_name, arity)
            .is_some_and(|s| s.has_this && s.params == sig[1..] && s.return_type == ret)
        {
            on(
                vm,
                e,
                OWNER,
                &[instance_name],
                arity,
                false,
                move |e, vm, a| {
                    let id = e.world()?.id(&a[0])?;
                    typed(e, vm, id, name, &a[1..])
                },
            );
        }
        if !vm
            .find_method(asm, OWNER, name, sig.len())
            .and_then(|h| vm.assembly(asm)?.method(h.token))
            .is_ok_and(|d| d.owner == renderer.token && matches_call(d, &sig, &ret))
            || vm.has_any_binding(OWNER, name, sig.len(), true)
        {
            continue;
        }
        let (engine, renderer, vec) = (e.clone(), renderer.clone(), vec.clone());
        vm.bind(
            MethodKey::new(OWNER, name, key, true),
            move |vm, arguments| {
                let Some((raw, rest)) = arguments.split_first() else {
                    return Err(host("missing Renderer lightmap receiver"));
                };
                let id = modern_mono::receiver(&engine, vm, &renderer, raw)?;
                let vector = match (name, rest) {
                    (GET_ST, [_, out]) => Some(out),
                    (SET_ST, [input, _]) | (SET_STATIC_ST, [input]) => Some(input),
                    _ => None,
                };
                if let Some(value) = vector
                    && !valid_reference(vm, value, Some(&vec))?
                {
                    return Err(host("Renderer lightmap requires a typed Vector4 reference"));
                }
                typed(&engine, vm, id, name, rest)
            },
        );
    }
}

#[cfg(test)]
#[path = "lightmap_tests.rs"]
mod tests;
