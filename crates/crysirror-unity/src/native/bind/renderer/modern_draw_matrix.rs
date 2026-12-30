// SPDX-License-Identifier: MPL-2.0
//! Renderer presentation matrices shared by instance and pointer-receiver APIs.
//! Static batch geometry is in its live batch root's coordinate system.
use super::{Engine, Fields, R, Shared, host, modern_mono, props};
use crate::native::bind::{
    native_entry, on,
    props::mono6::{conflicting_core_target, matches_call, valid_reference},
};
use crysirror_dotnet::clr::{Runtime, Value, metadata::TypeSig, runtime::MethodKey};
use glam::Mat4;

const OWNER: &str = "UnityEngine.Renderer";
const MAT: &str = "UnityEngine.Matrix4x4";
const GET_BATCH: &str = "get_isPartOfStaticBatch_Injected";
const GET_INVERSE: &str = "get_worldToLocalMatrix_Injected";
const GET_WORLD: &str = "get_localToWorldMatrix_Injected";

fn part_of_batch(e: &Engine, id: i32) -> R<Option<Value>> {
    let batched = props::with_fields(e, id, |f, _| static_batch_range(f).is_some())?;
    Ok(crate::native::math::boolean(batched))
}

fn renderer_matrix(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    inverse: bool,
    out: &Value,
) -> R<Option<Value>> {
    let (fields, file) = props::component_fields(e, id)?;
    let m = draw_matrix(
        e,
        vm,
        id,
        &fields,
        file,
        static_batch_range(&fields).is_some(),
    )?;
    let projected = if inverse { m.inverse() } else { m };
    if !projected.is_finite() {
        return Err(host("Renderer matrix is not finite or invertible"));
    }
    e.layouts.put_mat4(vm, out, projected)?;
    Ok(None)
}

/// The range already used by the static presentation path. The native
/// Renderer selects its batch transform only when subMeshCount is nonzero.
/// Through 5.4 the renderer lists one combined submesh per material
/// instead; the batcher numbers those consecutively.
pub(crate) fn static_batch_range(f: &Fields) -> Option<(usize, usize)> {
    let Some(info) = f.fields("m_StaticBatchInfo") else {
        let subsets = f.array("m_SubsetIndices")?;
        let index = |v: &crate::managed::Value| match v {
            crate::managed::Value::Int(v) => usize::try_from(*v).ok(),
            _ => None,
        };
        let first = index(subsets.first()?)?;
        return subsets
            .iter()
            .enumerate()
            .all(|(i, v)| first.checked_add(i).is_some_and(|n| index(v) == Some(n)))
            .then_some((first, subsets.len()));
    };
    let count = usize::try_from(info.int("subMeshCount")?).ok()?;
    (count > 0).then_some((usize::try_from(info.int("firstSubMesh")?).ok()?, count))
}

/// Object matrix before optional skin deformation. Both the real statically
/// batched draw/culling path and the exact Renderer CIL readout use this.
pub(crate) fn draw_matrix(
    e: &Engine,
    vm: &mut Runtime,
    renderer: i32,
    fields: &Fields,
    file: Option<usize>,
    batched: bool,
) -> R<Mat4> {
    draw_from_root(e, vm, renderer, fields.pptr("m_StaticBatchRoot"), file, batched)
}

// The renderer snapshots only the pointer. Resolve after dropping the
// world borrow: following a file reference may instantiate more objects.
pub(crate) fn draw_from_root(
    e: &Engine, vm: &mut Runtime, renderer: i32,
    root: Option<crate::PPtr>, file: Option<usize>, batched: bool,
) -> R<Mat4> {
    if !batched {
        let w = e.world()?;
        return w.world_matrix(w.transform_of(w.owner(renderer)?)?);
    }
    let Some(ptr) = root.filter(|p| !p.is_null()) else {
        return Ok(Mat4::IDENTITY);
    };
    if ptr.file_id == props::INSTANCE_FILE {
        // This is an incarnation-local guest ID, never a machine pointer.
        let id = i32::try_from(ptr.path_id).map_err(|_| host("invalid static batch Transform"))?;
        let w = e.world()?;
        if !w.objects.contains_key(&id) {
            return Ok(Mat4::IDENTITY);
        }
        return w.world_matrix(id);
    }
    let root = props::resolve_pointer(e, vm, file, Some(ptr))?;
    let w = e.world()?;
    match w.try_id(&root) {
        Some(id) => w.world_matrix(id),
        None => Ok(Mat4::IDENTITY),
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
    let Ok(matrix) = vm.find_type(asm, MAT) else {
        return;
    };
    // An instance InternalCall takes the Renderer itself. Newer managed
    // wrappers pass its checked m_CachedPtr to a static InternalCall.
    // Do not intercept managed getters or assume MethodDef ordering.
    let batch = "get_isPartOfStaticBatch";
    if native_entry(vm, asm, OWNER, batch, 0)
        .is_some_and(|s| s.has_this && s.return_type == TypeSig::Bool)
    {
        on(vm, e, OWNER, &[batch], 0, false, |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            part_of_batch(e, id)
        });
    }
    for (name, inverse) in [
        (GET_WORLD, false),
        (GET_INVERSE, true),
        ("INTERNAL_get_localToWorldMatrix", false),
        ("INTERNAL_get_worldToLocalMatrix", true),
    ] {
        if native_entry(vm, asm, OWNER, name, 1).is_some_and(|s| {
            s.has_this
                && s.return_type == TypeSig::Void
                && s.params == [TypeSig::ByRef(Box::new(TypeSig::ValueType(matrix.token)))]
        }) {
            on(vm, e, OWNER, &[name], 1, false, move |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                renderer_matrix(e, vm, id, inverse, &a[1])
            });
        }
    }
    if vm
        .find_method(asm, OWNER, GET_BATCH, 1)
        .and_then(|h| vm.assembly(asm)?.method(h.token))
        .is_ok_and(|d| d.owner == renderer.token && matches_call(d, &[TypeSig::I], &TypeSig::Bool))
        && !vm.has_any_binding(OWNER, GET_BATCH, 1, true)
    {
        let (engine, renderer) = (e.clone(), renderer.clone());
        vm.bind(
            MethodKey::new(OWNER, GET_BATCH, &["System.IntPtr"], true),
            move |vm, values| {
                let [raw] = values else {
                    return Err(host("unexpected Renderer static batch ABI"));
                };
                let id = modern_mono::receiver(&engine, vm, &renderer, raw)?;
                part_of_batch(&engine, id)
            },
        );
    }
    let sig = [
        TypeSig::I,
        TypeSig::ByRef(Box::new(TypeSig::ValueType(matrix.token))),
    ];
    for (index, name) in [GET_INVERSE, GET_WORLD].into_iter().enumerate() {
        if !vm
            .find_method(asm, OWNER, name, 2)
            .and_then(|h| vm.assembly(asm)?.method(h.token))
            .is_ok_and(|d| d.owner == renderer.token && matches_call(d, &sig, &TypeSig::Void))
            || vm.has_any_binding(OWNER, name, 2, true)
        {
            continue;
        }
        let (engine, renderer, matrix) = (e.clone(), renderer.clone(), matrix.clone());
        vm.bind(
            MethodKey::new(
                OWNER,
                name,
                &["System.IntPtr", "UnityEngine.Matrix4x4&"],
                true,
            ),
            move |vm, values| {
                let [raw, out] = values else {
                    return Err(host("unexpected Renderer matrix ABI"));
                };
                let id = modern_mono::receiver(&engine, vm, &renderer, raw)?;
                if !valid_reference(vm, out, Some(&matrix))? {
                    return Err(host("Renderer matrix requires a typed output"));
                }
                renderer_matrix(&engine, vm, id, index == 0, out)
            },
        );
    }
}

#[cfg(test)]
#[path = "modern_draw_matrix_tests.rs"]
mod tests;
