// SPDX-License-Identifier: MPL-2.0
//! Mesh.CombineMeshes. The Linux 6000.7 player validates instances and
//! source vertex totals before replacing the target (0x2d08570–0x2d08bc2).
//! Its vertex pass uses each descriptor's firstVertex and vertexCount,
//! while both index passes request triangles, including for unmerged input.
use super::{Engine, MeshData, R, Runtime, SubMesh, Value, Vec4, bool_arg, buffers, host, mesh,
    modern_index_queries, static_batch};
use crate::native::bind::{entity_ids, physics::member};
use glam::{Mat3, Mat4};
use std::{ops::Range, sync::Arc};

struct Part {
    data: Arc<MeshData>,
    sub: usize,
    range: Range<usize>,
    matrix: Mat4,
    atlas: [Option<Vec4>; 2],
}

fn check_count(total: usize, format: i32) -> R<()> {
    let limit = match format {
        0 => u16::MAX as usize,
        1 => u32::MAX as usize,
        _ => return Err(host("invalid Mesh index format")),
    };
    if total > limit {
        return Err(crysirror_dotnet::clr::Error::Managed {
            type_name: "System.ArgumentException".into(),
            message: format!("The number of vertices in the combined mesh ({total}) exceeds the maximum supported vertex count ({limit}) of the UInt{} index format.{}",
                if format == 0 { 16 } else { 32 },
                if format == 0 { " Consider using the UInt32 IndexFormat for the combined mesh to increase the max vertex count." } else { "" }),
            stack_trace: Vec::new(),
        });
    }
    Ok(())
}

fn build(e: &Engine, mut out: MeshData, parts: &[Part], merge: bool) -> R<MeshData> {
    let mut merged = SubMesh::default();
    let mut total = 0usize;
    for part in parts {
        let s = &part.data.submeshes[part.sub];
        let raw = part.data.lod_indices(part.sub, 0).ok_or_else(|| host("invalid combined Mesh LOD"))?;
        let count = modern_index_queries::triangle_count(s, raw)? * 3;
        total = total.checked_add(count).filter(|&n| n <= 1 << 24)
            .ok_or_else(|| host("combined Mesh index budget"))?;
        let base = u32::try_from(out.positions.len()).map_err(|_| host("combined Mesh vertex count"))?;
        let mut sub = SubMesh::default();
        let dest = if merge { &mut merged.indices } else { &mut sub.indices };
        let start = dest.len();
        if matches!(s.topology, 3..=5) {
            e.warn("Failed getting triangles. Submesh topology is lines or points.");
        } else {
            for i in modern_index_queries::faces(s, raw)?.flatten() {
                let index = i.checked_add(s.base_vertex).map(|i| i as usize)
                    .filter(|i| part.range.contains(i))
                    .ok_or_else(|| host("combined Mesh index outside descriptor vertex range"))?;
                let relative = u32::try_from(index - part.range.start)
                    .map_err(|_| host("combined Mesh index overflow"))?;
                dest.push(relative.checked_add(base).ok_or_else(|| host("combined Mesh base overflow"))?);
            }
            // Native 0x2684b92 reverses this instance's whole stream.
            if Mat3::from_mat4(part.matrix).determinant() < 0.0 {
                dest[start..].reverse();
            }
        }
        static_batch::append_range(&mut out, &part.data, None, part.matrix, part.atlas, part.range.clone())?;
        if !merge {
            out.submeshes.push(sub);
        }
    }
    if merge {
        out.submeshes.push(merged);
    }
    out.recalculate_bounds();
    Ok(out)
}

pub(super) fn combine(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let id = e.world()?.id(&a[0])?;
    let merge = bool_arg(&a[2])?;
    let use_matrices = bool_arg(&a[3])?;
    let lightmaps = a.get(4).map(bool_arg).transpose()?.unwrap_or(false);
    let target = mesh(e, id)?;
    if target.script_access_disabled {
        e.warn("Cannot combine into mesh that does not allow access");
        return Ok(None);
    }
    let mut out = MeshData {
        index_format: target.index_format,
        verified_procedural_lod: target.verified_procedural_lod,
        ..Default::default()
    };
    drop(target);
    let items = if a[1].is_null() { Vec::new() } else { vm.array_values(&a[1])? };
    let mut parts = Vec::new();
    let mut total = 0usize;
    for (slot, item) in items.iter().enumerate() {
        let source = match member(vm, item, "m_MeshInstanceID") {
            Ok(id) => entity_ids::decode(vm, &id)?,
            Err(_) => {
                let held = member(vm, item, "m_Mesh")?;
                e.world()?.try_id(&held).unwrap_or(0)
            }
        };
        if source == 0 {
            e.warn(format!("Combine mesh instance {slot} is null."));
            continue;
        }
        if source == id {
            e.warn("Cannot combine into a mesh that is also in the CombineInstances input");
            return Ok(None);
        }
        let src = mesh(e, source)?;
        let sub = member(vm, item, "m_SubMeshIndex")?.as_i32()? as usize;
        if sub >= src.submeshes.len() {
            e.warn(format!("Combine mesh instance {slot} has an invalid submesh index"));
            continue;
        }
        if src.script_access_disabled {
            e.warn("Cannot combine mesh that does not allow access");
            continue;
        }
        if src.positions.is_empty() {
            continue;
        }
        let matrix = if use_matrices {
            e.layouts.mat4(vm, &member(vm, item, "m_Transform")?)?
        } else {
            Mat4::IDENTITY
        };
        let mut atlas = [None; 2];
        if lightmaps {
            for (i, field) in ["m_LightmapScaleOffset", "m_RealtimeLightmapScaleOffset"].iter().enumerate() {
                let transform = e.layouts.vec4(vm, &member(vm, item, field)?)?;
                if transform != Vec4::new(1., 1., 0., 0.) {
                    atlas[i] = Some(transform);
                }
            }
        }
        let range = buffers::combined_range(e, source, &src, sub)?;
        total = total.checked_add(src.positions.len()).ok_or_else(|| host("combined Mesh vertex overflow"))?;
        if src.index_format == 1 {
            out.index_format = 1;
        }
        parts.push(Part { data: src, sub, range, matrix, atlas });
    }
    check_count(total, out.index_format)?;
    let out = build(e, out, &parts, merge)?;
    let mut gfx = e.gfx()?;
    gfx.mesh_buffers.remove(&id);
    gfx.store_mesh(id, out);
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{bind::physics::named, session};
    use glam::Vec3;

    fn geometry() -> MeshData {
        let mut data = MeshData {
            positions: vec![Vec3::splat(99.), Vec3::ZERO, Vec3::X, Vec3::ONE, Vec3::Y, Vec3::splat(-99.)],
            normals: vec![Vec3::Z; 6],
            tangents: vec![Vec4::new(1., 0., 0., 1.); 6],
            submeshes: vec![
                SubMesh { topology: 2, base_vertex: 1, indices: vec![0, 1, 2, 3] },
                SubMesh { topology: 0, base_vertex: 2, indices: vec![2, 0, 1] },
                SubMesh { topology: 3, base_vertex: 2, indices: vec![0, 1] },
            ],
            ..Default::default()
        };
        data.uv[1] = vec![Vec4::new(0.25, 0.5, 3., 4.); 6];
        data.uv[2] = vec![Vec4::new(0.75, 0.5, 0., 0.); 6];
        data
    }

    #[test]
    fn combine_mesh_ranges_reverse_mirrors_and_reject_bad_indices() -> anyhow::Result<()> {
        let e = session::empty_engine("6000.7.0f1", [320, 180]);
        let mut part = Part {
            data: Arc::new(geometry()), sub: 0, range: 1..5,
            matrix: Mat4::from_scale(Vec3::new(-1., 2., 1.)), atlas: [None; 2],
        };
        let out = build(&e, MeshData::default(), std::slice::from_ref(&part), true)?;
        assert_eq!(out.positions, [Vec3::ZERO, -Vec3::X, Vec3::new(-1., 2., 1.), Vec3::Y * 2.]);
        assert_eq!(out.submeshes[0].indices, [3, 2, 0, 2, 1, 0]);
        assert_eq!(out.tangents[0], Vec4::new(-1., 0., 0., -1.));
        assert_eq!(out.normals[0], Vec3::Z);
        part.range = 2..5;
        assert!(build(&e, MeshData::default(), std::slice::from_ref(&part), false).is_err());
        Arc::make_mut(&mut part.data).submeshes[0].base_vertex = u32::MAX;
        assert!(build(&e, MeshData::default(), &[part], true).is_err());
        assert!(check_count(65535, 0).is_ok());
        assert!(matches!(check_count(65536, 0), Err(crysirror_dotnet::clr::Error::Managed { type_name, .. })
            if type_name == "System.ArgumentException"));
        assert!(check_count(65536, 1).is_ok());
        Ok(())
    }

    #[test]
    #[ignore = "requires original Unity Mono player assemblies"]
    fn original_mesh_combine_submesh_ranges_topologies_and_lightmaps() -> anyhow::Result<()> {
        let (mut vm, e, asm) = super::super::index_topology_tests::framework()?;
        let ty = vm.find_type(asm, "UnityEngine.Mesh")?;
        let ctor = vm.find_method(asm, "UnityEngine.Mesh", ".ctor", 0)?;
        let source = Value::Object(vm.new_object(&ty)?);
        let _source = vm.root(source.as_object()?)?;
        let target = Value::Object(vm.new_object(&ty)?);
        let _target = vm.root(target.as_object()?)?;
        for obj in [&source, &target] {
            vm.invoke(ctor.clone(), std::slice::from_ref(obj))?;
        }
        let src = e.world()?.id(&source)?;
        let dst = e.world()?.id(&target)?;
        e.gfx()?.store_mesh(src, geometry());
        let ci = vm.find_type(asm, "UnityEngine.CombineInstance")?;
        let call = vm.find_method(asm, "UnityEngine.Mesh", "CombineMeshes", 4)?;
        let run = |vm: &mut Runtime, parts: &[(i32, i32)], merge, transform, lightmaps| -> anyhow::Result<()> {
            let matrix = e.layouts.new_mat4(vm, Mat4::from_translation(Vec3::X * 2.))?;
            let baked = e.layouts.make(vm, "UnityEngine.Vector4", &[2., 3., 0.25, 1.])?;
            let real = e.layouts.make(vm, "UnityEngine.Vector4", &[1., 2., 0.25, 2.])?;
            let mut items = Vec::new();
            for &(id, slot) in parts {
                items.push(named(&e, vm, "UnityEngine.CombineInstance", &[
                    ("m_MeshInstanceID", Value::I32(id)),
                    ("m_SubMeshIndex", Value::I32(slot)),
                    ("m_Transform", matrix.clone()),
                    ("m_LightmapScaleOffset", baked.clone()),
                    ("m_RealtimeLightmapScaleOffset", real.clone()),
                ])?);
            }
            let array = Value::Object(vm.new_array(ci.clone(), items)?);
            vm.invoke(call.clone(), &[target.clone(), array, Value::I32(merge), Value::I32(transform),
                Value::I32(lightmaps)])?;
            Ok(())
        };
        run(&mut vm, &[(src, 0), (src, 1), (src, 2)], 0, 1, 1)?;
        let out = mesh(&e, dst)?;
        assert_eq!(out.positions.len(), 4 + 3 + 2);
        assert_eq!(out.positions[0], Vec3::X * 2.);
        assert_eq!(out.positions[4], Vec3::X * 3.);
        assert_eq!(out.submeshes.len(), 3);
        assert!(out.submeshes.iter().all(|s| s.topology == 0 && s.base_vertex == 0));
        assert_eq!(out.submeshes[0].indices, [0, 1, 2, 0, 2, 3]);
        assert_eq!(out.submeshes[1].indices, [6, 4, 5]);
        assert!(out.submeshes[2].indices.is_empty());
        assert_eq!(out.uv[1][0], Vec4::new(0.75, 2.5, 3., 4.));
        assert_eq!(out.uv[2][0], Vec4::new(1., 3., 0., 0.));
        run(&mut vm, &[(src, -1), (src, 0), (src, 1)], 1, 0, 0)?;
        let out = mesh(&e, dst)?;
        assert_eq!(out.positions.len(), 7);
        assert_eq!(out.positions[0], Vec3::ZERO);
        assert_eq!(out.uv[1][0], Vec4::new(0.25, 0.5, 3., 4.));
        assert_eq!(out.submeshes.len(), 1);
        assert_eq!(out.submeshes[0].indices, [0, 1, 2, 0, 2, 3, 6, 4, 5]);
        run(&mut vm, &[(src, 1), (dst, 0)], 1, 1, 1)?;
        assert_eq!(mesh(&e, dst)?.revision, out.revision);
        let mut wide = geometry();
        wide.index_format = 1;
        e.gfx()?.store_mesh(src, wide);
        run(&mut vm, &[(src, 1)], 1, 0, 0)?;
        assert_eq!(mesh(&e, dst)?.index_format, 1);
        let mut unreadable = geometry();
        unreadable.script_access_disabled = true;
        e.gfx()?.store_mesh(src, unreadable);
        run(&mut vm, &[(src, 1)], 0, 0, 0)?;
        assert!(mesh(&e, dst)?.positions.is_empty());
        assert_eq!(mesh(&e, dst)?.index_format, 1);
        Ok(())
    }
}
