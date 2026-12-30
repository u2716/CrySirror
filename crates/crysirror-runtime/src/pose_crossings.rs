// SPDX-License-Identifier: MPL-2.0
//! Opt-in headless diagnostics for generated scenes with explicit node poses.
//! Surface intersections, not collider contacts. Ignore tangent and coplanar
//! contact. No material discard, GPU displacement or depth tests here.
use crate::Runtime;
use anyhow::{Context, Result, ensure};
use crysirror_asset::{anim, pbr};
use crysirror_core::state::ClientId;
use crysirror_scene::{model::Geometry, world::EntityHandle};
use glam::{DVec3, Vec3};

type Tri = [Vec3; 3];
#[derive(Clone, Copy)]
struct Bounds(Vec3, Vec3);
impl Bounds {
    fn empty() -> Self {
        Self(Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY))
    }
    fn add(&mut self, p: Vec3) {
        self.0 = self.0.min(p);
        self.1 = self.1.max(p);
    }
    fn of(t: &Tri) -> Self {
        let mut a = Self::empty();
        for p in t {
            a.add(*p);
        }
        a
    }
    fn overlaps(self, b: Self) -> bool {
        self.0.cmple(b.1).all() && b.0.cmple(self.1).all()
    }
}

// Two non-coplanar triangles cross when their cuts by each other's planes
// overlap along the line of intersection and both straddle the opposite face.
fn crossing(a: Tri, b: Tri) -> Option<[DVec3; 2]> {
    fn cut(t: [DVec3; 3], origin: DVec3, normal: DVec3) -> Option<[DVec3; 2]> {
        let d = t.map(|p| (p - origin).dot(normal));
        if !d.iter().any(|&x| x < 0.) || !d.iter().any(|&x| x > 0.) {
            return None;
        }
        let mut line = [DVec3::ZERO; 2];
        let mut n = 0;
        for i in 0..3 {
            let j = (i + 1) % 3;
            if d[i] == 0. {
                line[n] = t[i];
            } else if d[i] * d[j] < 0. {
                line[n] = t[i].lerp(t[j], d[i] / (d[i] - d[j]));
            } else {
                continue;
            }
            n += 1;
        }
        (n == 2).then_some(line)
    }
    let a = a.map(|p| p.as_dvec3());
    let b = b.map(|p| p.as_dvec3());
    let normal = |t: [DVec3; 3]| (t[1] - t[0]).cross(t[2] - t[0]);
    let x = cut(a, b[0], normal(b))?;
    let y = cut(b, a[0], normal(a))?;
    let dir = x[1] - x[0];
    let [s, t] = y.map(|v| (v - x[0]).dot(dir) / dir.length_squared());
    let lo = s.min(t).max(0.);
    let hi = s.max(t).min(1.);
    (hi > lo && dir.length_squared() > 0.).then(|| [lo, hi].map(|t| x[0] + dir * t))
}

// Preserve indexed UVs per primitive instead of copying all attributes into
// every triangle. Indices refer to the loaded GLB, not a source engine mesh.
struct Primitive {
    first_face: usize,
    node: usize,
    mesh: usize,
    primitive: usize,
    material: usize,
    indices: Vec<u32>,
    uv: Vec<[f32; 2]>,
}

struct Surface {
    id: u32,
    name: String,
    animated: bool,
    bounds: Bounds,
    faces: Vec<Tri>,
    primitives: Vec<Primitive>,
}

impl Surface {
    // Evaluate the same world point on each deformed face independently,
    // including vertical faces. UV0 is before material tiling or wrapping.
    fn sample(&self, face: usize, point: DVec3) -> serde_json::Value {
        let end = self.primitives.partition_point(|p| p.first_face <= face);
        let src = &self.primitives[end - 1];
        let triangle = face - src.first_face;
        let indices = &src.indices[3 * triangle..3 * triangle + 3];
        let [a, b, c] = self.faces[face].map(|p| p.as_dvec3());
        let normal = (b - a).cross(c - a);
        // A strict crossing cannot lie on a degenerate face.
        let s = (point - a).cross(c - a).dot(normal) / normal.length_squared();
        let t = (b - a).cross(point - a).dot(normal) / normal.length_squared();
        let barycentric = [1. - s - t, s, t];
        let mut uv = [0.; 2];
        for (&idx, weight) in indices.iter().zip(barycentric) {
            for (dst, value) in uv.iter_mut().zip(src.uv[idx as usize]) {
                *dst += f64::from(value) * weight;
            }
        }
        serde_json::json!({
            "node":src.node, "mesh":src.mesh, "primitive":src.primitive,
            "material":src.material, "triangle":triangle, "indices":indices,
            "barycentric":barycentric, "uv0":uv,
        })
    }
}

#[derive(Clone, Copy)]
struct Hit {
    faces: [usize; 2],
    line: [DVec3; 2],
}

impl Hit {
    fn midpoint(self) -> DVec3 {
        (self.line[0] + self.line[1]) * 0.5
    }

    fn sample(self, actor: &Surface, object: &Surface) -> serde_json::Value {
        let point = self.midpoint();
        serde_json::json!({
            "line": self.line.map(|p| p.to_array()), "midpoint": point.to_array(),
            "animated": actor.sample(self.faces[0], point),
            "static": object.sample(self.faces[1], point),
        })
    }
}

// Sample vertical clearance only within the crossing footprint. Use the
// nearest surface to the crossing band, not the top of a possibly multi-level
// object. This measures a Y drop at mesh vertices, not a separation vector.
fn vertex_drop(actor: &Surface, object: &Surface, region: Bounds) -> Option<[f32; 4]> {
    let center = (region.0.y + region.1.y) * 0.5;
    let mut best = None;
    let mut seen = std::collections::HashSet::new();
    let project = |v: Vec3| glam::Vec2::new(v.x, v.z);
    let faces: Vec<_> = object
        .faces
        .iter()
        .filter_map(|t| {
            let bounds = Bounds::of(t);
            if !project(bounds.0).cmple(project(region.1)).all()
                || !project(region.0).cmple(project(bounds.1)).all()
            {
                return None;
            }
            let [p, q, r] = *t;
            let u = project(q - p);
            let v = project(r - p);
            let det = u.perp_dot(v);
            if det == 0. {
                return None;
            }
            Some((p, u, v, det, q.y - p.y, r.y - p.y))
        })
        .collect();
    for &point in actor.faces.iter().flatten() {
        if !project(point).cmpge(project(region.0)).all()
            || !project(point).cmple(project(region.1)).all()
            || !seen.insert(point.to_array().map(f32::to_bits))
        {
            continue;
        }
        let floor = faces
            .iter()
            .filter_map(|&(base, u, v, det, a, b)| {
                let d = project(point - base);
                let s = d.perp_dot(v) / det;
                let t = u.perp_dot(d) / det;
                if s >= 0. && t >= 0. && s + t <= 1. {
                    Some(base.y + s * a + t * b)
                } else {
                    None
                }
            })
            .min_by(|a, b| (a - center).abs().total_cmp(&(b - center).abs()));
        if let Some(y) = floor {
            let drop = y - point.y;
            if drop > 0. && best.is_none_or(|v: [f32; 4]| drop > v[3]) {
                best = Some([point.x, point.y, point.z, drop]);
            }
        }
    }
    best
}

fn compare(actor: &Surface, object: &Surface) -> Option<serde_json::Value> {
    if !actor.bounds.overlaps(object.bounds) {
        return None;
    }
    let candidates = |a: &Surface, region: Bounds| {
        a.faces
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(index, t)| {
                let bounds = Bounds::of(&t);
                bounds.overlaps(region).then_some((bounds, index))
            })
            .collect::<Vec<_>>()
    };
    let a = candidates(actor, object.bounds);
    let b = candidates(object, actor.bounds);
    let mut count = 0;
    let mut region = Bounds::empty();
    // Keep the longest segment and two spatial controls at opposite ends
    // of the widest axis. Storage and output stay bounded per pair.
    let mut longest: Option<Hit> = None;
    let mut extremes: [Option<Hit>; 6] = [None; 6];
    for &(aa, i) in &a {
        for &(bb, j) in &b {
            if aa.overlaps(bb)
                && let Some(line) = crossing(actor.faces[i], object.faces[j])
            {
                count += 1;
                for p in line {
                    region.add(p.as_vec3());
                }
                let hit = Hit { faces: [i, j], line };
                if longest.is_none_or(|h| {
                    line[0].distance_squared(line[1]) > h.line[0].distance_squared(h.line[1])
                }) {
                    longest = Some(hit);
                }
                for (axis, coord) in hit.midpoint().to_array().into_iter().enumerate() {
                    if extremes[2 * axis].is_none_or(|h| coord < h.midpoint()[axis]) {
                        extremes[2 * axis] = Some(hit);
                    }
                    if extremes[2 * axis + 1].is_none_or(|h| coord > h.midpoint()[axis]) {
                        extremes[2 * axis + 1] = Some(hit);
                    }
                }
            }
        }
    }
    let mut pair = serde_json::json!({"animated":[actor.id,actor.name],"static":[object.id,object.name],
        "crossing_pairs":count,
        "vertex_xyz_drop":(count>0).then(||vertex_drop(actor,object,region)).flatten(),
        "region":(count>0).then_some([region.0.to_array(),region.1.to_array()])});
    if let Some(first) = longest {
        let span = region.1 - region.0;
        let axis = if span.x >= span.y && span.x >= span.z {
            0
        } else if span.y >= span.z {
            1
        } else {
            2
        };
        let mut selected = vec![first];
        for &hit in extremes[2 * axis..2 * axis + 2].iter().flatten() {
            if !selected.iter().any(|s| s.faces == hit.faces) {
                selected.push(hit);
            }
        }
        pair["samples"] = serde_json::Value::Array(
            selected.into_iter().map(|h| h.sample(actor, object)).collect(),
        );
    }
    Some(pair)
}

impl Runtime {
    /// Inspect the final explicit poses of generated GLB entities without
    /// changing animation state, collision shapes or any render target.
    pub fn generated_pose_crossings(&self) -> Result<serde_json::Value> {
        let world = &self.host.engine.world;
        let mut reports = Vec::new();
        for client in world.client_ids() {
            let mut surfaces = Vec::new();
            let mut skipped = Vec::new();
            for (id, generation, o) in world.entities(ClientId(client)) {
                let Some(Geometry::Scene { asset }) = &o.geometry else {
                    continue;
                };
                if !world.effective_visible(client, id) || !asset.starts_with("__crysirror/") {
                    continue;
                }
                let Some(bytes) = self.assets.generated_for(ClientId(client), asset)? else {
                    skipped.push(id);
                    continue;
                };
                let pose = o.animation.as_ref();
                if pose.is_some_and(|a| {
                    !a.layers.is_empty() || a.machine.is_some() || a.montage.is_some()
                }) {
                    skipped.push(id);
                    continue;
                }
                let m = pbr::load_geometry(&bytes, |_| anyhow::bail!("external buffer"))?;
                if !m.mesh_distance_lods.is_empty() {
                    skipped.push(id);
                    continue;
                }
                let instance = world.global_matrix(EntityHandle {
                    client,
                    id,
                    generation,
                })?;
                let mut local = m.nodes.iter().map(|n| n.rest).collect::<Vec<_>>();
                if let Some(p) = pose {
                    anim::override_nodes(
                        &m,
                        &mut local,
                        p.nodes.iter().map(|(k, v)| (k.as_str(), v)),
                    );
                }
                let nodes = anim::global_pose(&m, &local);
                let mut stack = m.roots.clone();
                let mut faces = Vec::new();
                let mut primitives = Vec::new();
                let mut bounds = Bounds::empty();
                while let Some(i) = stack.pop() {
                    let node = &m.nodes[i];
                    if pose.is_some_and(|a| a.hidden.contains(&node.name)) {
                        continue;
                    }
                    stack.extend_from_slice(&node.children);
                    let Some(mesh) = node.mesh else {
                        continue;
                    };
                    let palette = node.skin.map(|s| anim::palette(&m, s, i, &nodes));
                    let tr = instance * nodes[i];
                    for (primitive, pr) in m.meshes[mesh].iter().enumerate() {
                        primitives.push(Primitive {
                            first_face: faces.len(),
                            node: i,
                            mesh,
                            primitive,
                            material: pr.material,
                            indices: pr.indices.clone(),
                            uv: pr.vertices.iter().map(|v| v.uv).collect(),
                        });
                        let morph = pose.and_then(|a| {
                            pr.morphed(|name| a.morphs.get(name).copied().unwrap_or(0.))
                        });
                        let vertices = morph
                            .as_ref()
                            .unwrap_or(&pr.vertices)
                            .iter()
                            .enumerate()
                            .map(|(index, v)| {
                                let mut point = Vec3::from_array(v.position);
                                if let (Some(p), Some(attrs)) = (&palette, &pr.skin_attrs) {
                                    let (joints, weights) = attrs[index];
                                    if let Some(s) = anim::skin_matrix(p, joints, weights) {
                                        point = s.transform_point3(point);
                                    }
                                }
                                tr.transform_point3(point)
                            })
                            .collect::<Vec<_>>();
                        for face in pr.indices.chunks_exact(3) {
                            let mut t = [Vec3::ZERO; 3];
                            for (p, &k) in t.iter_mut().zip(face) {
                                *p = *vertices
                                    .get(k as usize)
                                    .context("pose index outside vertex buffer")?;
                                ensure!(p.is_finite(), "nonfinite vertex in entity {id}");
                                bounds.add(*p);
                            }
                            faces.push(t);
                        }
                    }
                }
                surfaces.push(Surface {
                    id,
                    name: o.name.clone(),
                    animated: pose.is_some_and(|a| !a.nodes.is_empty() || !a.morphs.is_empty()),
                    bounds,
                    faces,
                    primitives,
                });
            }
            let mut pairs = Vec::new();
            let mut animated = 0;
            for s in surfaces.iter().filter(|s| s.animated) {
                animated += 1;
                pairs.extend(
                    surfaces
                        .iter()
                        .filter(|t| !t.animated)
                        .filter_map(|t| compare(s, t)),
                );
            }
            reports.push(serde_json::json!({"client":client,"animated":animated,"static":surfaces.len()-animated,"skipped":skipped,"aabb_pairs":pairs}));
        }
        Ok(reports.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn indexed(faces: Vec<Tri>) -> Surface {
        let mut bounds = Bounds::empty();
        for p in faces.iter().flatten() {
            bounds.add(*p);
        }
        let src = Primitive {
            first_face: 0,
            mesh: 3,
            node: 8,
            primitive: 0,
            material: 5,
            indices: (0..faces.len() as u32 * 3).collect(),
            uv: vec![[0., 0.]; faces.len() * 3],
        };
        Surface {
            id: 1,
            name: String::new(),
            animated: false,
            bounds,
            faces,
            primitives: vec![src],
        }
    }

    fn vertical(x: f32, top: f32) -> Tri {
        [
            Vec3::new(x, 0.125, -1.),
            Vec3::new(x, 0.125, 1.),
            Vec3::new(x, top, 0.),
        ]
    }

    #[test]
    fn pose_crossings_midpoint_uses_each_primitive_index_order_and_uv() {
        let flat = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let away = flat.map(|p| p + Vec3::X * 2.);
        let mut actor = indexed(vec![away, away, flat]);
        actor.primitives[0].indices.truncate(3);
        actor.primitives.push(Primitive {
            first_face: 1,
            mesh: 3,
            node: 8,
            primitive: 1,
            material: 7,
            indices: vec![3, 4, 5, 2, 0, 1],
            uv: vec![[2., 0.], [0., -2.], [0., 0.], [0.; 2], [0.; 2], [0.; 2]],
        });
        let mut prop = indexed(vec![vertical(0.25, 0.625)]);
        prop.primitives[0].indices = vec![1, 2, 0];
        prop.primitives[0].uv = vec![[-1., 2.], [0., 1.], [2., 3.]];
        let pair = compare(&actor, &prop).unwrap();
        assert_eq!(pair["crossing_pairs"], 1);
        assert_eq!(pair["region"], json!([[0.25, 0.125, 0.0], [0.25, 0.625, 0.0]]));
        assert_eq!(pair["samples"].as_array().unwrap().len(), 1);
        let sample = &pair["samples"][0];
        assert_eq!(sample["midpoint"], json!([0.25, 0.375, 0.0]));
        assert_eq!(sample["animated"], json!({
            "node":8, "mesh":3, "primitive":1, "material":7, "triangle":1,
            "indices":[2,0,1], "barycentric":[0.375,0.25,0.375], "uv0":[0.5,-0.75]
        }));
        assert_eq!(sample["static"], json!({
            "node":8, "mesh":3, "primitive":0, "material":5, "triangle":0,
            "indices":[1,2,0], "barycentric":[0.25,0.25,0.5], "uv0":[0.0,2.0]
        }));
    }

    #[test]
    fn pose_crossings_bound_samples_without_truncating_counts_or_region() {
        let flat = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let actor = indexed(vec![flat]);
        let prop = indexed(vec![
            vertical(0.125, 0.25),
            vertical(0.25, 0.25),
            vertical(0.375, 0.375),
            vertical(0.5, 0.25),
            vertical(0.625, 0.25),
        ]);
        let pair = compare(&actor, &prop).unwrap();
        assert_eq!(pair["crossing_pairs"], 5);
        assert_eq!(pair["region"], json!([[0.125, 0.125, 0.0], [0.625, 0.375, 0.0]]));
        let samples = pair["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 3);
        for (s, triangle) in samples.iter().zip([2, 0, 4]) {
            assert_eq!(s["static"]["triangle"], triangle);
        }
        let touching = compare(&actor, &actor).unwrap();
        assert_eq!(touching["crossing_pairs"], 0);
        assert!(touching["region"].is_null() && touching["vertex_xyz_drop"].is_null());
        assert!(touching.get("samples").is_none());
    }

    #[test]
    fn pose_crossings_sample_the_crossed_surface_instead_of_overhead_geometry() {
        let surface = |faces: Vec<Tri>| Surface {
            id: 1,
            name: String::new(),
            animated: false,
            bounds: Bounds::empty(),
            faces,
            primitives: Vec::new(),
        };
        let floor = [Vec3::ZERO, Vec3::X, Vec3::Z];
        let prop = surface(vec![floor, floor.map(|p| p + Vec3::Y)]);
        let below = Vec3::new(0.2, -0.25, 0.2);
        let actor = surface(vec![[below, below + Vec3::Y, Vec3::new(0.1, -4., 0.1)]]);
        let region = Bounds(Vec3::new(0.15, 0., 0.15), Vec3::new(0.4, 0., 0.4));
        assert_eq!(
            vertex_drop(&actor, &prop, region),
            Some([0.2, -0.25, 0.2, 0.25])
        );
    }

    #[test]
    fn pose_crossings_require_straddling_and_overlapping_intervals() {
        let flat = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let upright = |x: f32| {
            [
                Vec3::new(x, 0.1, -1.),
                Vec3::new(x, 0.1, 1.),
                Vec3::new(x, 0.4, 0.),
            ]
        };
        let cut = crossing(flat, upright(0.2)).unwrap();
        assert!((cut[0].distance(cut[1]) - 0.3).abs() < 1e-6);
        assert!(crossing(upright(0.2), flat).is_some());
        assert!(crossing(flat, upright(0.95)).is_none());
        assert!(crossing(flat, flat).is_none());
        assert!(crossing(flat, [Vec3::ZERO; 3]).is_none());
        assert!(crossing(flat, upright(0.2).map(|p| p + Vec3::Z)).is_none());
    }
}
