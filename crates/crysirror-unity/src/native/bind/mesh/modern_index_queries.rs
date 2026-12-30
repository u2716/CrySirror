// SPDX-License-Identifier: MPL-2.0
//! Exact modern standalone Mono CPU submesh index/triangle readback.
use super::{CLASS_MESH, mesh, modern_skin_readback::Pin, modern_triangle_readback::ArrayCapsule};
use crate::native::{R, Shared, bind::props::mono6, gfx::MeshData, host, math::bool_arg};
use crysirror_dotnet::clr::{Runtime, TypeHandle, Value, metadata::TypeSig, runtime::MethodKey};

const MESH: &str = "UnityEngine.Mesh";
const PTR: &str = "System.IntPtr";
const INT: &str = "System.Int32";
const BOOL: &str = "System.Boolean";
const WRAPPER: &str = "UnityEngine.Bindings.BlittableArrayWrapper&";
const SPAN: &str = "UnityEngine.Bindings.ManagedSpanWrapper&";

/// UnityPlayer Linux 6000.7, 0x2e9bea0. Both 16- and 32-bit paths emit
/// (0,1,2),(0,2,3). The renderer uses a cyclic rotation of the latter,
/// equivalent for rasterization but observable when reading the array.
pub(super) fn faces<'a>(
    s: &super::SubMesh,
    indices: &'a [u32],
) -> R<impl ExactSizeIterator<Item = [u32; 3]> + 'a> {
    let quad = s.topology == 2;
    let faces = s.triangles_in(indices)
        .ok_or_else(|| host("invalid Mesh face topology or index count"))?;
    Ok(faces.enumerate().map(move |(i, mut face)| {
        if quad && i % 2 == 1 {
            face.rotate_right(1);
        }
        face
    }))
}

pub(super) fn triangle_count(s: &super::SubMesh, indices: &[u32]) -> R<usize> {
    if matches!(s.topology, 3..=5) {
        return Ok(0);
    }
    let count = faces(s, indices)?.len();
    if count > crate::MAX_OBJECTS / 3 {
        return Err(host("Mesh triangle output exceeds budget"));
    }
    Ok(count)
}

pub(super) fn rows(
    e: &crate::native::Engine,
    data: &MeshData,
    requested: i32,
    apply: bool,
    triangles: bool,
    level: i32,
) -> R<Vec<i32>> {
    if data.script_access_disabled {
        return Err(host("Mesh index readback is not CPU-accessible"));
    }
    let mut out = Vec::new();
    if requested == 0 && data.submeshes.is_empty() {
        return Ok(out);
    }
    let slices = if requested == -1 && apply && triangles {
        data.submeshes.as_slice()
    } else {
        let index = usize::try_from(requested).map_err(|_| host("negative Mesh submesh index"))?;
        let slice = data
            .submeshes
            .get(index)
            .ok_or_else(|| host("Mesh submesh index out of range"))?;
        std::slice::from_ref(slice)
    };
    for (offset, s) in slices.iter().enumerate() {
        let sub = requested.max(0) as usize + offset;
        let indices = if level < 0 {
            &s.indices[..]
        } else {
            data.lod_indices(sub, level as usize)
                .ok_or_else(|| host("invalid Mesh LOD range"))?
        };
        let count = if triangles {
            if matches!(s.topology, 3..=5) {
                e.warn("Failed getting triangles. Submesh topology is lines or points.");
                continue;
            }
            triangle_count(s, indices)? * 3
        } else {
            indices.len()
        };
        if out
            .len()
            .checked_add(count)
            .is_none_or(|n| n > crate::MAX_OBJECTS)
        {
            return Err(host("Mesh index output exceeds budget"));
        }
        let append = |raw: u32| -> R<()> {
            let absolute = raw
                .checked_add(s.base_vertex)
                .filter(|i| (*i as usize) < data.positions.len())
                .ok_or_else(|| host("Mesh submesh index does not resolve to a live vertex"))?;
            let value = i32::try_from(if apply { absolute } else { raw })
                .map_err(|_| host("Mesh index outside Int32 range"))?;
            out.push(value);
            Ok(())
        };
        if triangles {
            faces(s, indices)?.flatten().try_for_each(append)?;
        } else {
            indices.iter().copied().try_for_each(append)?;
        }
    }
    Ok(out)
}

#[derive(Clone, Copy)]
enum Query {
    Array,
    Count,
    Pinned { triangles: bool, narrow: bool },
}

#[derive(Clone)]
enum Route {
    Array,
    Owned(ArrayCapsule),
    Count,
    Existing(TypeHandle, Pin),
}

fn copy_existing(
    vm: &mut Runtime,
    values: Vec<i32>,
    output: &Value,
    ty: &TypeHandle,
    pin: Pin,
    narrow: bool,
) -> R<()> {
    let (at, capacity) = pin.read(vm, output, ty)?;
    if capacity < values.len() || capacity > crate::MAX_OBJECTS {
        return Err(host("Mesh index result exceeds caller array capacity"));
    }
    let width = if narrow { 2 } else { 4 };
    let size = values
        .len()
        .checked_mul(width)
        .ok_or_else(|| host("Mesh index copy overflow"))?;
    if size == 0 {
        return Ok(());
    }
    vm.check_owned_guest_range(at, size)?;
    let mut data = Vec::with_capacity(size);
    for x in values {
        if narrow {
            let v =
                u16::try_from(x).map_err(|_| host("Mesh index cannot be represented as UInt16"))?;
            data.extend_from_slice(&v.to_le_bytes());
        } else {
            data.extend_from_slice(&x.to_le_bytes());
        }
    }
    vm.write_native(at, &data)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared, capsule: Option<&ArrayCapsule>) {
    let Some(asm) = super::modern_mono::core(vm, e) else {
        return;
    };
    let Ok(owner) = vm.find_type(asm, MESH) else {
        return;
    };
    let v = e.unity_version.as_str();
    let has_lod = !matches!(
        v,
        "2023.1.22f1" | "2023.2.22f1" | "6000.0.85f2" | "6000.1.17f1"
    );
    let earlier = v == "2023.1.22f1";
    let mut installed = 0;
    for (name, q) in [
        ("GetIndicesImpl_Injected", Query::Array),
        ("GetTrianglesCountImpl_Injected", Query::Count),
        (
            "GetTrianglesNonAllocImpl_Injected",
            Query::Pinned {
                triangles: true,
                narrow: false,
            },
        ),
        (
            "GetTrianglesNonAllocImpl16_Injected",
            Query::Pinned {
                triangles: true,
                narrow: true,
            },
        ),
        (
            "GetIndicesNonAllocImpl_Injected",
            Query::Pinned {
                triangles: false,
                narrow: false,
            },
        ),
        (
            "GetIndicesNonAllocImpl16_Injected",
            Query::Pinned {
                triangles: false,
                narrow: true,
            },
        ),
    ] {
        let has_out = matches!(q, Query::Pinned { .. }) || matches!(q, Query::Array) && !earlier;
        let has_apply = !matches!(q, Query::Count);
        let arity = 2 + usize::from(has_lod) + usize::from(has_out) + usize::from(has_apply);
        let Ok(def) = vm
            .find_method(asm, MESH, name, arity)
            .and_then(|m| vm.assembly(asm)?.method(m.token))
            .cloned()
        else {
            continue;
        };
        let mut types = vec![TypeSig::I];
        let mut keys = vec![PTR];
        let route = match q {
            Query::Pinned { .. } => {
                let Some(out @ TypeSig::ByRef(inner)) = def.signature.params.get(1) else {
                    continue;
                };
                let Ok(ty) = vm.signature_type(asm, inner, &[], &[]) else {
                    continue;
                };
                let pin = Pin::for_version(v);
                if vm.type_name(&ty).ok().as_deref() != Some(pin.type_name())
                    || (e.build_target == Some(19) && !capsule.is_some_and(|c| c.ty == ty))
                {
                    continue;
                }
                types.push(out.clone());
                keys.push(if earlier { SPAN } else { WRAPPER });
                Route::Existing(ty, pin)
            }
            Query::Count => Route::Count,
            Query::Array if earlier => Route::Array,
            Query::Array => {
                let Some(c) = capsule else { continue };
                let Some(TypeSig::ByRef(inner)) = def.signature.params.last() else {
                    continue;
                };
                if vm.signature_type(asm, inner, &[], &[]).ok().as_ref() != Some(&c.ty) {
                    continue;
                }
                Route::Owned(c.clone())
            }
        };
        types.push(TypeSig::I4);
        keys.push(INT);
        if has_apply {
            types.push(TypeSig::Bool);
            keys.push(BOOL);
        }
        if has_lod {
            types.push(TypeSig::I4);
            keys.push(INT);
        }
        if matches!(route, Route::Owned(_)) {
            types.push(def.signature.params[arity - 1].clone());
            keys.push(WRAPPER);
        }
        let ret = match route {
            Route::Count => TypeSig::U4,
            Route::Array => TypeSig::SzArray(Box::new(TypeSig::I4)),
            _ => TypeSig::Void,
        };
        if !mono6::matches_call(&def, &types, &ret) || vm.has_any_binding(MESH, name, arity, true) {
            continue;
        }
        let (e, owner) = (e.clone(), owner.clone());
        vm.bind(MethodKey::new(MESH, name, &keys, true), move |vm, args| {
            let [raw, rest @ ..] = args else {
                return Err(host("missing Mesh index owner"));
            };
            let obj = mono6::asset_receiver(&e, vm, &owner, CLASS_MESH, raw)?;
            let id = e.world()?.id(&obj)?;
            let data = mesh(&e, id)?;
            if data.script_access_disabled {
                return Err(host("Mesh CPU index readback is not available"));
            }
            let (out, tail) = if matches!(route, Route::Existing(_, _)) {
                let (out, tail) = rest
                    .split_first()
                    .ok_or_else(|| host("missing Mesh index destination"))?;
                (Some(out), tail)
            } else {
                (None, rest)
            };
            let [Value::I32(submesh), tail @ ..] = tail else {
                return Err(host("invalid Mesh submesh query argument"));
            };
            let (apply, tail) = if has_apply {
                let (val, tail) = tail
                    .split_first()
                    .ok_or_else(|| host("missing Mesh base vertex selection"))?;
                (bool_arg(val)?, tail)
            } else {
                (false, tail)
            };
            let (tail, level) = if has_lod {
                let [Value::I32(level), rest @ ..] = tail else {
                    return Err(host("missing Mesh LOD"));
                };
                (rest, *level)
            } else {
                (tail, 0)
            };
            if let Route::Count = route {
                if !tail.is_empty() {
                    return Err(host("unexpected Mesh triangle count arguments"));
                }
                let s = usize::try_from(*submesh)
                    .ok()
                    .and_then(|i| data.submeshes.get(i))
                    .ok_or_else(|| host("triangle count requires a configured submesh"))?;
                let indices = if level < 0 {
                    &s.indices[..]
                } else {
                    data.lod_indices(*submesh as usize, level as usize)
                        .ok_or_else(|| host("invalid Mesh LOD"))?
                };
                return Ok(Some(Value::I32(triangle_count(s, indices)? as i32)));
            }
            if *submesh < 0 {
                return Err(host("a concrete Mesh submesh is required"));
            }
            let tris = matches!(
                q,
                Query::Pinned {
                    triangles: true,
                    ..
                }
            );
            let values = rows(&e, &data, *submesh, apply, tris, level)?;
            match (&route, tail, out) {
                (Route::Array, [], None) => {
                    let int = vm.builtin("System.Int32");
                    Ok(Some(Value::Object(vm.new_array(
                        int,
                        values.into_iter().map(Value::I32).collect(),
                    )?)))
                }
                (Route::Owned(c), [out], None) => {
                    c.write_words(vm, out, 1, &values)?;
                    Ok(None)
                }
                (Route::Existing(ty, pin), [], Some(out)) => {
                    let narrow = matches!(q, Query::Pinned { narrow: true, .. });
                    copy_existing(vm, values, out, ty, *pin, narrow)?;
                    Ok(None)
                }
                _ => Err(host("unexpected Mesh index output arguments")),
            }
        });
        installed += 1;
    }
    if installed == 6 {
        super::modern_skin_list::install(vm, e, &["System.Int32", "System.UInt16"]);
    }
}

#[cfg(test)]
#[path = "modern_index_queries_tests.rs"]
mod tests;
