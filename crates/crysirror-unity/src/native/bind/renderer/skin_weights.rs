// SPDX-License-Identifier: MPL-2.0
//! Renderer-owned weights are only addressable through the current mesh.
//! Win64 2020.3.33f1 RVAs 71efa0/721940 and Linux 6000.7.0f1
//! 2cf6fe0/26c10a0 compare the unsigned index with the channel count.
use super::{Engine, R, Runtime, Value, host, mesh, props};
use crate::managed::Value as Field;
use crate::native::world::Kind;

const WEIGHTS: &str = "m_BlendShapeWeights";

pub(crate) fn count(e: &Engine, vm: &mut Runtime, id: i32) -> R<usize> {
    let Some(mesh_id) = props::object_id(e, vm, id, "m_Mesh")? else {
        return Ok(0);
    };
    let data = mesh::mesh(e, mesh_id)?;
    Ok(data.skin.as_ref().map_or(0, |s| s.shapes.len()))
}

pub(crate) fn weight(e: &Engine, id: i32, index: usize) -> R<f32> {
    props::with_fields(e, id, |f, _| {
        f.floats(WEIGHTS)
            .and_then(|v| v.get(index))
            .copied()
            .unwrap_or(0.)
    })
}

pub(crate) fn set_weight(e: &Engine, id: i32, index: usize, n: usize, value: f32) -> R<()> {
    if index >= n {
        e.warn(format!(
            "SetBlendShapeWeight: index {} outside mesh channel count {n}",
            index as i32
        ));
        return Ok(());
    }
    if props::with_fields(e, id, |f, _| {
        f.floats(WEIGHTS)
            .and_then(|v| v.get(index))
            .is_some_and(|v| v.to_bits() == value.to_bits())
    })? {
        return Ok(());
    }
    props::update_fields(e, id, |f| {
        // Grow to the mesh channel count on the first out-of-storage
        // write. Do not copy the renderer or its bones for each curve.
        if let Some((_, Field::Floats(v))) = f.0.iter_mut().find(|(key, _)| key == WEIGHTS) {
            if index >= v.len() {
                v.resize(n, 0.);
            }
            v[index] = value;
        } else {
            let mut v = vec![0.; n];
            v[index] = value;
            props::set_field(f, WEIGHTS, Field::Floats(v));
        }
    })
}

pub(super) fn set_mesh(e: &Engine, vm: &mut Runtime, id: i32, mesh: &Value) -> R<()> {
    let next = if mesh.is_null() {
        None
    } else {
        let w = e.world()?;
        let mid = w.id(mesh)?;
        let obj = w.obj(mid)?;
        if obj.class != super::CLASS_MESH || !matches!(obj.kind, Kind::Asset(_)) {
            return Err(host("SkinnedMeshRenderer.sharedMesh requires a Mesh"));
        }
        Some(mid)
    };
    if props::object_id(e, vm, id, "m_Mesh")? != next {
        props::set_object(e, id, "m_Mesh", mesh)?;
        crate::native::render::static_world::skinned_buffers::invalidate(e, vm, id)?;
    }
    Ok(())
}
