// SPDX-License-Identifier: MPL-2.0
//! Assemble Unity GameObject hierarchies (Transform + MeshFilter/
//! MeshRenderer) into one GLB for the engine's world renderer.
//!
//! Unity is left-handed with bottom-up UVs; glTF is right-handed with
//! top-down UVs. Conversion mirrors X (positions, normals, translations,
//! quaternions `(x, -y, -z, w)`), reverses triangle winding and flips V.
use crate::classes::Mesh;
use anyhow::{ensure, Result};
use crysirror_asset::{interchange::glb, pbr::PbrMaterial};
use std::collections::HashMap;

/// Material slots are relative to this renderer, including in a static batch.
/// Surplus materials draw additional layers on the last submesh in the range.
/// Keep the slot separate so each layer can use its own property block.
pub(crate) fn renderer_layers(
    range: std::ops::Range<usize>,
    materials: usize,
) -> impl ExactSizeIterator<Item = (usize, usize)> {
    let count = if range.is_empty() { 0 } else { range.len().max(materials) };
    (0..count).map(move |i| {
        let slot = i.min(materials.saturating_sub(1));
        (slot, range.start.saturating_add(i).min(range.end - 1))
    })
}

#[test]
fn repeated_material_uses_its_original_property_block_slot() {
    assert_eq!(renderer_layers(4..7, 1).collect::<Vec<_>>(), [(0, 4), (0, 5), (0, 6)]);
    assert_eq!(renderer_layers(4..5, 2).collect::<Vec<_>>(), [(0, 4), (1, 4)]);
}

/// Unity triangle lists and quads in source winding, before applying the
/// submesh base vertex or mirroring for glTF. Never regroup line/point data.
/// Keep this helper available to GLB-only builds without the player feature.
pub(crate) fn face_triangles<T: Copy>(
    topology: i32,
    indices: &[T],
) -> Option<impl ExactSizeIterator<Item = [T; 3]> + '_> {
    let count = match topology {
        0 if indices.len().is_multiple_of(3) => indices.len() / 3,
        2 if indices.len().is_multiple_of(4) => indices.len() / 4 * 2,
        _ => return None,
    };
    Some((0..count).map(move |i| {
        if topology == 0 {
            let k = i * 3;
            [indices[k], indices[k + 1], indices[k + 2]]
        } else {
            let k = (i / 2) * 4;
            if i % 2 == 0 {
                [indices[k], indices[k + 1], indices[k + 2]]
            } else {
                [indices[k + 2], indices[k + 3], indices[k]]
            }
        }
    }))
}

pub fn mirror_point(v: [f32; 3]) -> [f32; 3] {
    [-v[0], v[1], v[2]]
}
pub fn mirror_quat(q: [f32; 4]) -> [f32; 4] {
    [q[0], -q[1], -q[2], q[3]]
}
/// `S·M·S` with S = diag(−1, 1, 1, 1) (column-major), e.g. bind poses.
pub fn mirror_matrix(m: [f32; 16]) -> [f32; 16] {
    let mut out = m;
    for col in 0..4 {
        for row in 0..4 {
            if (row == 0) != (col == 0) {
                out[col * 4 + row] = -m[col * 4 + row];
            }
        }
    }
    out
}

#[derive(Default)]
pub struct GlbBuilder {
    doc: glb::Document,
    images: HashMap<String, usize>,
    bytes: usize,
}

impl GlbBuilder {
    pub fn new(generator: &str) -> Self {
        Self { doc: glb::Document { generator: generator.into(), ..Default::default() }, images: HashMap::new(), bytes: 0 }
    }

    /// Add a node with its Unity local transform; returns its index.
    pub fn node(&mut self, name: &str, parent: Option<usize>, position: [f32; 3], rotation: [f32; 4], scale: [f32; 3]) -> Result<usize> {
        let index = self.doc.nodes.len();
        self.doc.nodes.push(glb::Node {
            translation: mirror_point(position),
            rotation: mirror_quat(rotation),
            scale,
            ..glb::Node::named(name)
        });
        match parent {
            Some(p) => {
                ensure!(p < index, "glTF parent must precede its child");
                self.doc.nodes[p].children.push(index);
            }
            None => self.doc.roots.push(index),
        }
        Ok(index)
    }

    /// Embed an encoded PNG/JPEG once per `key`.
    pub fn image(&mut self, key: &str, encoded: impl FnOnce() -> Result<(Vec<u8>, &'static str)>) -> Result<usize> {
        if let Some(i) = self.images.get(key) {
            return Ok(*i);
        }
        let (bytes, mime) = encoded()?;
        self.bytes += bytes.len();
        self.doc.images.push((bytes, mime));
        let i = self.doc.images.len() - 1;
        self.images.insert(key.to_owned(), i);
        Ok(i)
    }

    /// Like `image`, but the GLB references the image by a relative URI
    /// (for example a host-registered model image) instead of embedding it.
    pub fn image_uri(&mut self, key: &str, uri: impl FnOnce() -> Result<(String, &'static str)>) -> Result<usize> {
        if let Some(i) = self.images.get(key) {
            return Ok(*i);
        }
        let (uri, mime) = uri()?;
        self.doc.images.push((Vec::new(), mime));
        let i = self.doc.images.len() - 1;
        self.doc.image_uris.insert(i, uri);
        self.images.insert(key.to_owned(), i);
        Ok(i)
    }

    pub fn material(&mut self, name: &str, engine: PbrMaterial) -> usize {
        self.doc.materials.push(glb::Material {
            name: name.into(),
            base_color: engine.base_color_factor,
            base_color_texture: engine.base_color_texture,
            alpha_mode: match engine.alpha_mode {
                crysirror_asset::pbr::AlphaMode::Opaque => "OPAQUE",
                crysirror_asset::pbr::AlphaMode::Mask => "MASK",
                _ => "BLEND",
            },
            double_sided: engine.double_sided,
            roughness: engine.roughness_factor,
            engine: Some(engine),
            ..Default::default()
        });
        self.doc.materials.len() - 1
    }

    /// Attach one primitive per renderer layer, preserving material order.
    pub fn mesh(&mut self, node: usize, mesh: &Mesh, materials: &[usize]) -> Result<()> {
        let mut prims = Vec::new();
        for (slot, s) in renderer_layers(0..mesh.submeshes.len(), materials.len()) {
            let sub = &mesh.submeshes[s];
            let start = sub.first_byte as usize / 2;
            ensure!(sub.first_byte.is_multiple_of(2), "Unity mesh {} unaligned index start", mesh.name);
            let indices = mesh.indices.get(start..).and_then(|i| i.get(..sub.index_count as usize))
                .ok_or_else(|| anyhow::anyhow!("Unity mesh {} index range", mesh.name))?;
            let triangles = face_triangles(sub.topology, indices)
                .ok_or_else(|| anyhow::anyhow!("Unity mesh {} topology {} or incomplete face", mesh.name, sub.topology))?;
            if indices.is_empty() {
                continue;
            }
            let mut remap: HashMap<u16, u32> = HashMap::new();
            let mut p = glb::Primitive { material: materials.get(slot).or(materials.last()).copied(), ..Default::default() };
            let uses_lightmap = p.material.is_some_and(|id| {
                self.doc.materials[id].engine.as_ref().is_some_and(|material| {
                    matches!(material.effect, Some(crysirror_asset::pbr::ShaderEffect::RgbLightmap { .. }))
                })
            });
            ensure!(!uses_lightmap || mesh.uv1.len() == mesh.positions.len(),
                "RGB lightmap mesh {} requires secondary UVs", mesh.name);
            for &i in indices {
                if remap.contains_key(&i) {
                    continue;
                }
                let v = i as usize;
                ensure!(v < mesh.positions.len(), "Unity mesh {} vertex index {v}", mesh.name);
                remap.insert(i, p.positions.len() as u32);
                p.positions.push(mirror_point(mesh.positions[v]));
                if let Some(n) = mesh.normals.get(v) {
                    p.normals.push(mirror_point(*n));
                }
                if let Some(uv) = mesh.uv0.get(v) {
                    p.uvs.push([uv[0], 1. - uv[1]]);
                }
                if uses_lightmap {
                    let [u, v] = mesh.uv1[v];
                    p.aux.push([u, 1. - v, 0., 0.]);
                }
            }
            if p.normals.len() != p.positions.len() {
                p.normals.clear();
            }
            if p.uvs.len() != p.positions.len() {
                p.uvs.clear();
            }
            for tri in triangles {
                p.indices.extend([remap[&tri[0]], remap[&tri[2]], remap[&tri[1]]]);
            }
            prims.push(p);
        }
        if prims.is_empty() {
            return Ok(());
        }
        self.doc.meshes.push((mesh.name.clone(), prims));
        self.doc.nodes[node].mesh = Some(self.doc.meshes.len() - 1);
        Ok(())
    }

    /// Attach sub-meshes `range` of a Unity 2020+ mesh to `node`, one
    /// primitive per triangle or quad sub-mesh with the renderer material of the
    /// same position (Unity reuses the last; `None` skips the sub-mesh).
    /// Returns the GLB mesh index (`None` when nothing was drawn), which
    /// other nodes may share through [`Self::set_mesh`].
    pub fn mesh6(&mut self, node: usize, mesh: &crate::unity6::Mesh6, range: std::ops::Range<usize>, materials: &[Option<usize>]) -> Result<Option<usize>> {
        self.mesh6_skinned(node, mesh, range, materials, false)
    }

    /// A skin of joint nodes with Unity bind poses; returns its index.
    pub fn skin(&mut self, joints: Vec<usize>, bind_poses: &[[f32; 16]]) -> usize {
        self.doc.skins.push(glb::Skin { joints, inverse_bind: bind_poses.iter().map(|m| mirror_matrix(*m)).collect(), skeleton: None });
        self.doc.skins.len() - 1
    }

    pub fn set_skin(&mut self, node: usize, skin: usize) {
        self.doc.nodes[node].skin = Some(skin);
    }

    /// Imported renderers may carry a copy of the complete character rig.
    /// Keep every weighted influence, while omitting unused entries from an
    /// oversized GPU palette. The transform hierarchy stays in the document.
    pub(crate) fn bind_mesh_skin(&mut self, node: usize, mesh: usize, mut joints: Vec<usize>, bind: &[[f32; 16]]) -> Result<()> {
        // The importer reports an invalid renderer and continues. An
        // unbindable mesh must not remain visible in its rest pose.
        self.doc.nodes[node].mesh = None;
        let limit = crysirror_asset::anim::MAX_JOINTS;
        let skin = if joints.len() > limit {
            let primitives = &mut self.doc.meshes[mesh].1;
            let mut used = vec![false; joints.len()];
            for primitive in primitives.iter() {
                for (indices, weights) in primitive.joints.iter().zip(&primitive.weights) {
                    for (index, weight) in indices.iter().zip(weights) {
                        if *weight != 0. {
                            let slot = used.get_mut(usize::from(*index)).ok_or_else(|| anyhow::anyhow!("joint {index} outside renderer palette"))?;
                            *slot = true;
                        }
                    }
                }
            }
            let kept = used.iter().filter(|u| **u).count();
            ensure!(kept > 0 && kept <= limit, "skin uses {kept} of {} joints (palette limit {limit})", joints.len());
            let mut compact = Vec::with_capacity(kept);
            let mut remap = vec![0; joints.len()];
            for (i, retained) in used.iter().copied().enumerate() {
                if retained {
                    remap[i] = compact.len() as u16;
                    joints[compact.len()] = joints[i];
                    compact.push(bind[i]);
                }
            }
            joints.truncate(kept);
            for primitive in primitives {
                for (indices, weights) in primitive.joints.iter_mut().zip(&primitive.weights) {
                    for (index, weight) in indices.iter_mut().zip(weights) {
                        *index = if *weight == 0. { 0 } else { remap[usize::from(*index)] };
                    }
                }
            }
            self.skin(joints, &compact)
        } else { self.skin(joints, bind) };
        self.doc.nodes[node].mesh = Some(mesh);
        self.set_skin(node, skin);
        Ok(())
    }

    /// [`Self::mesh6`] with the mesh's joints/weights when `skinned`.
    pub fn mesh6_skinned(&mut self, node: usize, mesh: &crate::unity6::Mesh6, range: std::ops::Range<usize>, materials: &[Option<usize>], skinned: bool) -> Result<Option<usize>> {
        self.mesh6_full(node, mesh, range, materials, skinned, false)
    }

    /// [`Self::mesh6_skinned`], with the blend shapes as morph targets when
    /// `morphs` (position deltas of the last, full-weight frame of each
    /// shape; glTF target names are the shape names).
    pub fn mesh6_full(&mut self, node: usize, mesh: &crate::unity6::Mesh6, range: std::ops::Range<usize>, materials: &[Option<usize>], skinned: bool, morphs: bool) -> Result<Option<usize>> {
        let skinned = skinned && mesh.joints.len() == mesh.positions.len() && mesh.weights.len() == mesh.positions.len();
        let tangents = mesh.tangents.len() == mesh.positions.len();
        let mut prims = Vec::new();
        for (slot, s) in renderer_layers(range, materials.len()) {
            let Some(sub) = mesh.submeshes.get(s) else { continue };
            if !matches!(sub.topology, 0 | 2) {
                self.dropped(format!("mesh {} sub-mesh {s} topology {}", mesh.name, sub.topology));
                continue;
            }
            let Some(material) = materials.get(slot).or(materials.last()).copied() else { continue };
            let Some(material) = material else { continue };
            let start = sub.first_index as usize;
            let indices = mesh.indices.get(start..).and_then(|i| i.get(..sub.index_count as usize))
                .ok_or_else(|| anyhow::anyhow!("mesh {} sub-mesh {s}: invalid index range", mesh.name))?;
            let triangles = face_triangles(sub.topology, indices)
                .ok_or_else(|| anyhow::anyhow!("mesh {} sub-mesh {s}: incomplete face", mesh.name))?;
            let mut remap: HashMap<u32, u32> = HashMap::new();
            let mut p = glb::Primitive { material: Some(material), ..Default::default() };
            let atlas = self.doc.materials[material].engine.as_ref().is_some_and(|m|
                matches!(m.effect, Some(crysirror_asset::pbr::ShaderEffect::IrradianceAtlas { .. }
                    | crysirror_asset::pbr::ShaderEffect::SurfaceIrradianceAtlas { secondary_uv: true, .. })));
            ensure!(!atlas || mesh.uv[1].len() == mesh.positions.len(),
                "irradiance atlas requires UVs on {}", mesh.name);
            p.indices.reserve(triangles.len() * 3);
            for i in triangles.flatten() {
                let v = i.checked_add(sub.base_vertex)
                    .filter(|&index| (index as usize) < mesh.positions.len())
                    .ok_or_else(|| anyhow::anyhow!("mesh {} sub-mesh {s}: invalid vertex index", mesh.name))? as usize;
                let at = *remap.entry(v as u32).or_insert_with(|| {
                    p.positions.push(mirror_point(mesh.positions[v]));
                    if let Some(n) = mesh.normals.get(v) {
                        p.normals.push(mirror_point(*n));
                    }
                    if tangents {
                        // Mirroring X reverses handedness, as does flipping
                        // V. Together they leave the authored sign unchanged.
                        let [x, y, z, w] = mesh.tangents[v];
                        if w.abs() == 1. && let Some(t) = glam::Vec3::new(-x, y, z).try_normalize() {
                            p.tangents.push(t.extend(w).to_array());
                        }
                    }
                    if let Some(uv) = mesh.uv[0].get(v) {
                        p.uvs.push([uv[0], 1. - uv[1]]);
                    }
                    if atlas {
                        let [u, v] = mesh.uv[1][v];
                        p.aux.push([u, 1. - v, 0., 0.]);
                    }
                    if skinned {
                        p.joints.push(mesh.joints[v]);
                        p.weights.push(mesh.weights[v]);
                    }
                    (p.positions.len() - 1) as u32
                });
                p.indices.push(at);
            }
            if p.normals.len() != p.positions.len() {
                p.normals.clear();
            }
            // Only emit a complete basis. Missing or degenerate channels
            // keep the existing primitive-wide UV reconstruction path.
            if p.normals.is_empty() || p.tangents.len() != p.positions.len() {
                p.tangents.clear();
            }
            if p.uvs.len() != p.positions.len() {
                p.uvs.clear();
            }
            for t in p.indices.chunks_exact_mut(3) {
                t.swap(1, 2);
            }
            if morphs && !mesh.blend_shapes.is_empty() {
                let n = p.positions.len();
                for shape in &mesh.blend_shapes {
                    let stream_bytes = n.checked_mul(12).ok_or_else(|| anyhow::anyhow!("morph stream size overflow"))?;
                    let additional_stream = |bytes: usize| -> Result<usize> {
                        let next = bytes.checked_add(stream_bytes).ok_or_else(|| anyhow::anyhow!("morph payload overflow"))?;
                        ensure!(next as u64 <= crysirror_core::limits::LARGE_ASSET_BYTES, "mesh {} exceeds the model payload limit", mesh.name);
                        Ok(next)
                    };
                    self.bytes = additional_stream(self.bytes)?;
                    let mut dp = vec![[0f32; 3]; n];
                    let mut dn = Vec::new();
                    let mut dt = Vec::new();
                    if let Some((_, deltas)) = shape.frames.last() {
                        for delta in deltas {
                            if let Some(&at) = remap.get(&delta.index) {
                                dp[at as usize] = mirror_point(delta.position);
                                if delta.normal != [0.; 3] {
                                    if dn.is_empty() {
                                        self.bytes = additional_stream(self.bytes)?;
                                        dn.resize(n, [0.; 3]);
                                    }
                                    dn[at as usize] = mirror_point(delta.normal);
                                }
                                if !p.tangents.is_empty() && delta.tangent != [0.; 3] {
                                    if dt.is_empty() {
                                        self.bytes = additional_stream(self.bytes)?;
                                        dt.resize(n, [0.; 3]);
                                    }
                                    // Match the scale used to normalize the base direction.
                                    let base = glam::Vec3::from_slice(&mesh.tangents[delta.index as usize]);
                                    let d = glam::Vec3::from(mirror_point(delta.tangent));
                                    dt[at as usize] = (d / base.length()).to_array();
                                }
                            }
                        }
                    }
                    p.targets.push(dp);
                    p.target_normals.push(dn);
                    p.target_tangents.push(dt);
                    p.target_names.push(shape.name.clone());
                }
            }
            if !p.indices.is_empty() {
                self.bytes += p.positions.len() * if skinned { 56 } else { 32 } + p.indices.len() * 4;
                self.bytes += p.tangents.len() * 16;
                prims.push(p);
            }
        }
        if prims.is_empty() {
            return Ok(None);
        }
        self.doc.meshes.push((mesh.name.clone(), prims));
        let index = self.doc.meshes.len() - 1;
        self.doc.nodes[node].mesh = Some(index);
        Ok(Some(index))
    }

    /// Match Unity's FlipWinding for a mirrored draw. Apply after submesh
    /// remapping so vertex indices, shape deltas and skin slots stay stable.
    pub(crate) fn flip_winding(&mut self, mesh: usize) {
        for p in &mut self.doc.meshes[mesh].1 {
            if p.normals.is_empty() {
                // The PBR loader otherwise computes smooth normals from the
                // *draw* indices. Preserve its area weighting and degenerate
                // fallback using the original local-space faces.
                p.normals.resize(p.positions.len(), [0.; 3]);
                for face in p.indices.chunks_exact(3) {
                    let [a, b, c] = [face[0], face[1], face[2]]
                        .map(|i| glam::Vec3::from_array(p.positions[i as usize]));
                    let n = (b - a).cross(c - a);
                    for &i in face {
                        let v = &mut p.normals[i as usize];
                        *v = (glam::Vec3::from_array(*v) + n).to_array();
                    }
                }
                for n in &mut p.normals {
                    *n = glam::Vec3::from_array(*n).normalize_or(glam::Vec3::Y).to_array();
                }
            }
            for face in p.indices.chunks_exact_mut(3) {
                face.swap(1, 2);
            }
        }
    }

    /// A named animation of Unity-space transform tracks on GLB nodes.
    pub fn animation(&mut self, name: &str, tracks: Vec<(usize, Vec<f32>, crate::world6::TrackValues)>) {
        let tracks = tracks
            .into_iter()
            .map(|(node, times, values)| glb::Track {
                node,
                times,
                values: match values {
                    crate::world6::TrackValues::Translation(v) => glb::Channel::Translation(v.into_iter().map(mirror_point).collect()),
                    crate::world6::TrackValues::Rotation(v) => glb::Channel::Rotation(v.into_iter().map(mirror_quat).collect()),
                    crate::world6::TrackValues::Scale(v) => glb::Channel::Scale(v),
                },
                tangents: None,
            })
            .collect();
        self.doc.animations.push(glb::Animation { name: name.into(), tracks });
    }

    pub fn spring(&mut self, chain: crysirror_asset::spring::SpringChain) {
        self.doc.springs.push(chain);
    }

    pub fn set_mesh(&mut self, node: usize, mesh: usize) {
        self.doc.nodes[node].mesh = Some(mesh);
    }

    /// Approximate GLB payload so far (vertex attributes, indices, images).
    pub fn estimated_bytes(&self) -> usize {
        self.bytes
    }

    pub fn dropped(&mut self, note: String) {
        self.doc.dropped.push(note);
    }

    pub fn is_empty(&self) -> bool {
        self.doc.meshes.is_empty()
    }

    pub fn finish(self) -> Result<Vec<u8>> {
        self.doc.to_glb()
    }
}

/// One unlit, two-sided textured quad with corners (top-left, top-right,
/// bottom-right, bottom-left) in engine space: a screen-space camera canvas
/// (e.g. a background image) placed in the 3D view.
pub fn image_plane_glb(generator: &str, png: Vec<u8>, corners: [[f32; 3]; 4]) -> Result<Vec<u8>> {
    let mut doc = glb::Document { generator: generator.into(), ..Default::default() };
    doc.images.push((png, "image/png"));
    let engine = PbrMaterial { base_color_texture: Some(0), unlit: true, double_sided: true, ..Default::default() };
    doc.materials.push(glb::Material { name: "image".into(), base_color_texture: Some(0), double_sided: true, engine: Some(engine), ..Default::default() });
    let [a, b, c, d] = corners;
    let n = {
        let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [d[0] - a[0], d[1] - a[1], d[2] - a[2]]);
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
        n.map(|x| x / l)
    };
    let p = glb::Primitive { positions: vec![a, b, c, d], normals: vec![n; 4], uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]], indices: vec![0, 3, 2, 0, 2, 1], material: Some(0), ..Default::default() };
    doc.meshes.push(("image".into(), vec![p]));
    doc.nodes.push(glb::Node { mesh: Some(0), ..glb::Node::named("image") });
    doc.roots.push(0);
    doc.to_glb()
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    #[test]
    fn quad_topology_glb_preserves_submesh_slots_skin_and_morphs() -> Result<()> {
        use crate::unity6::{BlendDelta, BlendShape, Mesh6, SubMesh6};
        let mut b = GlbBuilder::new("indexed faces");
        let node = b.node("mesh", None, [0.; 3], [0., 0., 0., 1.], [1.; 3])?;
        let joint = b.node("joint", None, [0.; 3], [0., 0., 0., 1.], [1.; 3])?;
        let skip = b.material("line", PbrMaterial::default());
        let surface = b.material("quad", PbrMaterial::default());
        let mut mesh = Mesh6 {
            submeshes: vec![
                SubMesh6 { first_index: 0, index_count: 3, topology: 4, base_vertex: 0 },
                SubMesh6 { first_index: 3, index_count: 4, topology: 2, base_vertex: 1 },
            ],
            indices: vec![0, 1, 2, 0, 1, 2, 3],
            positions: vec![[99.; 3], [0.; 3], [0., 1., 0.], [1., 1., 0.], [1., 0., 0.]],
            joints: vec![[0; 4]; 5],
            weights: vec![[1., 0., 0., 0.]; 5],
            blend_shapes: vec![BlendShape {
                name: "edge".into(),
                frames: vec![(100., vec![BlendDelta {
                    index: 4, position: [0.5, 0., 0.], ..Default::default()
                }])],
            }],
            ..Default::default()
        };
        mesh.uv[0] = vec![[0.; 2], [0.; 2], [0., 1.], [1., 1.], [1., 0.25]];
        let index = b.mesh6_full(node, &mesh, 0..2, &[Some(skip), Some(surface)], true, true)?
            .expect("quad must be exported");
        assert_eq!(b.doc.dropped.len(), 1);
        b.bind_mesh_skin(node, index, vec![joint], &[glam::Mat4::IDENTITY.to_cols_array()])?;
        let model = crysirror_asset::pbr::load_geometry(&b.finish()?, |_| unreachable!())?;
        assert_eq!(model.meshes[index].len(), 1);
        let p = &model.meshes[index][0];
        assert_eq!(p.material, surface);
        assert_eq!(p.indices, [0, 2, 1, 2, 0, 3]);
        assert_eq!(p.vertices.len(), 4);
        assert_eq!(p.vertices[3].uv, [1., 0.75]);
        assert_eq!(p.skin_attrs.as_ref().unwrap()[3], ([0; 4], [1., 0., 0., 0.]));
        let deformed = p.morphed(|name| if name == "edge" { 1. } else { 0. }).unwrap();
        assert_eq!(deformed[3].position, [-1.5, 0., 0.]);
        Ok(())
    }

    #[test]
    fn quad_topology_legacy_byte_range_and_incomplete_faces() -> Result<()> {
        let mut b = GlbBuilder::new("legacy faces");
        let node = b.node("mesh", None, [0.; 3], [0., 0., 0., 1.], [1.; 3])?;
        let mut mesh = Mesh {
            submeshes: vec![crate::classes::SubMesh {
                first_byte: 2, index_count: 4, topology: 2, first_vertex: 0, vertex_count: 4,
            }],
            indices: vec![99, 0, 1, 2, 3],
            positions: vec![[0.; 3], [0., 1., 0.], [1., 1., 0.], [1., 0., 0.]],
            ..Default::default()
        };
        b.mesh(node, &mesh, &[])?;
        assert_eq!(b.doc.meshes[0].1[0].indices, [0, 2, 1, 2, 0, 3]);
        mesh.submeshes[0].index_count = 3;
        assert!(b.mesh(node, &mesh, &[]).is_err());
        mesh.submeshes[0].index_count = 4;
        mesh.submeshes[0].first_byte = 1;
        assert!(b.mesh(node, &mesh, &[]).is_err());
        assert_eq!(b.doc.meshes.len(), 1);
        Ok(())
    }

    #[test]
    fn oversized_skin_keeps_weighted_nodes_and_matching_bind_matrices() {
        let mut builder = GlbBuilder::new("palette regression");
        let holder = builder.node("mesh", None, [0.; 3], [0., 0., 0., 1.], [1.; 3]).unwrap();
        let bones: Vec<_> = (0..300).map(|i| builder.node(&format!("bone{i}"), Some(holder), [0.; 3], [0., 0., 0., 1.], [1.; 3]).unwrap()).collect();
        let poses: Vec<_> = (0..300).map(|i| glam::Mat4::from_translation(glam::Vec3::new(i as f32, 0., 0.)).to_cols_array()).collect();
        let weights = [0.25, 0.75, 0., 0.];
        let primitive = glb::Primitive {
            joints: vec![[298, 17, 125, u16::MAX]], weights: vec![weights], ..Default::default()
        };
        builder.doc.meshes.push(("weighted".into(), vec![primitive]));
        builder.bind_mesh_skin(holder, 0, bones.clone(), &poses).unwrap();
        let skin = &builder.doc.skins[builder.doc.nodes[holder].skin.unwrap()];
        assert_eq!(skin.joints, [bones[17], bones[298]]);
        assert_eq!(skin.inverse_bind, [mirror_matrix(poses[17]), mirror_matrix(poses[298])]);
        let compact = &builder.doc.meshes[0].1[0];
        assert_eq!(compact.joints, [[1, 0, 0, 0]]);
        assert_eq!(compact.weights, [weights]);
        assert_eq!(builder.doc.nodes[holder].children.len(), 300);
    }

    #[test]
    fn surplus_materials_repeat_last_selected_submesh_with_skin_in_slot_order() -> Result<()> {
        use crate::unity6::{Mesh6, SubMesh6};
        // The batch has a distinct triangle on either side of its selected
        // interval. Repeating the final triangle of the whole mesh is wrong.
        for (count, range, expected) in [
            (1u32, 0..1, &[0u16, 0][..]),
            (4u32, 1..3, &[1u16, 2, 2, 2][..]),
        ] {
            let mut b = GlbBuilder::new("layered materials");
            let node = b.node("mesh", None, [0.; 3], [0., 0., 0., 1.], [1.; 3])?;
            let mut mesh = Mesh6::default();
            let mut joints = Vec::new();
            for i in 0..count {
                let x = 2. * i as f32;
                mesh.positions.extend([[x, 0., 0.], [x, 1., 0.], [x + 1., 0., 0.]]);
                mesh.indices.extend([0, 1, 2]);
                mesh.submeshes.push(SubMesh6 {
                    first_index: 3 * i, index_count: 3, base_vertex: 3 * i, topology: 0,
                });
                mesh.joints.extend([[i as u16, 0, 0, 0]; 3]);
                mesh.weights.extend([[1., 0., 0., 0.]; 3]);
                joints.push(b.node(&format!("joint{i}"), None, [0.; 3], [0., 0., 0., 1.], [1.; 3])?);
            }
            // Deliberately reverse material ids so sorting by id fails.
            let mut slots: Vec<_> = (0..expected.len())
                .map(|i| Some(b.material(&format!("layer{i}"), PbrMaterial::default())))
                .collect();
            slots.reverse();
            assert_eq!(b.mesh6_full(node, &mesh, 1..1, &slots, true, false)?, None);
            assert!(b.is_empty());
            let index = b.mesh6_full(node, &mesh, range, &slots, true, false)?
                .expect("selected triangles must be exported");
            b.bind_mesh_skin(node, index, joints, &vec![glam::Mat4::IDENTITY.to_cols_array(); count as usize])?;
            let model = crysirror_asset::pbr::load_geometry(&b.finish()?, |_| unreachable!())?;
            let prims = &model.meshes[index];
            assert_eq!(prims.len(), expected.len());
            for (slot, (&joint, p)) in expected.iter().zip(prims).enumerate() {
                assert_eq!(Some(p.material), slots[slot]);
                assert_eq!(p.indices, [0, 2, 1]);
                let x = -2. * f32::from(joint);
                let positions: Vec<_> = p.vertices.iter().map(|v| v.position).collect();
                assert_eq!(positions, [[x, 0., 0.], [x, 1., 0.], [x - 1., 0., 0.]]);
                assert_eq!(p.skin_attrs.as_ref().unwrap().as_slice(),
                    &[([joint, 0, 0, 0], [1., 0., 0., 0.]); 3]);
            }
        }
        Ok(())
    }
}
