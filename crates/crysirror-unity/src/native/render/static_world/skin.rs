// SPDX-License-Identifier: MPL-2.0
//! A renderer's ordered bone palette and live hierarchy. The GLB keeps the
//! inverse bind matrices and weights; only the local pose changes each tick.
pub(crate) mod buffers;
mod diagnostics;
mod influence;
pub(super) use influence::Influences;
#[cfg(test)]
mod reference_tests;
pub(super) use diagnostics::report_weights;
use super::{Engine, Runtime, gltf};
use crate::{
    managed::{Fields, Value as Field},
    native::{bind::props, gfx::MeshSkin, loader},
    unity6::{BlendShape, Mesh6},
};
use anyhow::{Context, Result, bail, ensure};
use crysirror_scene::components::{AnimationState, MAX_NODE_POSES, NodePose};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, PartialEq, Default)]
pub(super) struct Rig {
    nodes: Vec<(i32, Option<i32>)>,
    pub bones: Vec<Option<i32>>,
    pub influences: Influences,
}
fn name(id: i32) -> String {
    format!("unity-bone-{id}")
}

impl Rig {
    // Only an instance pointer identifies a Transform without file resolution.
    // Null slots and duplicate entries still occupy palette indices. Check every
    // ancestor too, including nodes that aren't themselves weighted joints.
    fn matches_instances(
        &self,
        bones: &[Field],
        bind_count: usize,
        mut same_parent: impl FnMut(i32, Option<i32>) -> bool,
    ) -> bool {
        self.bones.len() == bind_count
            && bones.len() == bind_count
            && bones.iter().zip(&self.bones).all(|(bone, &old)| match bone {
                Field::PPtr(p) if p.is_null() => old.is_none(),
                Field::PPtr(p) if p.file_id == props::INSTANCE_FILE => {
                    old.is_some_and(|id| i64::from(id) == p.path_id)
                }
                _ => false,
            })
            && self.nodes.iter().all(|&(id, parent)| same_parent(id, parent))
    }

    fn sample(
        &self,
        fields: &Fields,
        skin: &MeshSkin,
        mut read: impl FnMut(i32) -> Result<NodePose>,
    ) -> Result<AnimationState> {
        let mut pose = AnimationState::default();
        for &(id, _) in &self.nodes {
            let node = read(id)?;
            node.validate()
                .with_context(|| format!("invalid transform on bone {id}: {node:?}"))?;
            pose.nodes.insert(name(id), node);
        }
        pose.morphs = match fields.get("m_BlendShapeWeights") {
            Some(Field::Floats(raw)) => morph_weights(&skin.shapes, raw)?,
            other => morph_weights(&skin.shapes, &props::floats(other, 0).unwrap_or_default())?,
        };
        Ok(pose)
    }
}

#[cfg(test)]
pub(super) fn capture(
    e: &Engine,
    vm: &mut Runtime,
    fields: &Fields,
    file: Option<usize>,
    skin: &MeshSkin,
) -> Result<(Rig, AnimationState)> {
    capture_retained(e, vm, fields, file, skin, None)
}

pub(super) fn capture_retained(
    e: &Engine,
    vm: &mut Runtime,
    fields: &Fields,
    file: Option<usize>,
    skin: &MeshSkin,
    previous: Option<&Rig>,
) -> Result<(Rig, AnimationState)> {
    let influences = Influences::select(fields.int("m_Quality"), e.settings()?.quality.skin_weights());
    let bones = fields.array("m_Bones").unwrap_or_default();
    let sample = |w: &crate::native::world::World, rig: &Rig| {
        rig.sample(fields, skin, |id| {
            let tr = w.tr(id)?;
            Ok(NodePose {
                translation: Some(gltf::mirror_point(w.local_position(id)?.to_array())),
                rotation: Some(gltf::mirror_quat(tr.rotation.normalize().to_array())),
                scale: Some(tr.scale.to_array()),
            })
        })
    };
    if let Some(rig) = previous.filter(|r| r.influences == influences) {
        let w = e.world()?;
        if rig.matches_instances(bones, skin.bind_poses.len(), |id, parent| {
            w.tr(id).is_ok_and(|tr| tr.parent == parent)
        }) {
            return Ok((rig.clone(), sample(&w, rig)?));
        }
    }
    // File resolution can load objects, so no World borrow may survive a miss.
    let mut rig = Rig { influences, ..Rig::default() };
    for bone in bones {
        let Field::PPtr(p) = bone else {
            bail!("invalid renderer bone reference")
        };
        let id = if p.is_null() {
            None
        } else if p.file_id == props::INSTANCE_FILE {
            Some(i32::try_from(p.path_id)?)
        } else if let Some(f) = file {
            let o = loader::load_pptr(e, vm, f, *p)?;
            e.world()?.try_id(&o)
        } else {
            None
        };
        rig.bones.push(id);
    }
    ensure!(
        rig.bones.len() == skin.bind_poses.len(),
        "renderer has {} bones and {} inverse bind matrices",
        rig.bones.len(),
        skin.bind_poses.len()
    );
    let mut included = BTreeSet::new();
    let w = e.world()?;
    for &id in rig.bones.iter().flatten() {
        let mut chain = Vec::new();
        let mut curr = Some(id);
        while let Some(t) = curr {
            if !included.insert(t) {
                break;
            }
            ensure!(
                included.len() <= MAX_NODE_POSES,
                "renderer bone hierarchy exceeds {MAX_NODE_POSES} nodes"
            );
            let tr = w.tr(t)?;
            chain.push((t, tr.parent));
            curr = tr.parent;
        }
        rig.nodes.extend(chain.into_iter().rev());
    }
    let pose = sample(&w, &rig)?;
    Ok((rig, pose))
}

fn morph_name(channel: usize, frame: usize) -> String {
    format!("unity-shape-{channel}-{frame}")
}

/// Interpolate authored frame deltas, including the zero-delta neutral
/// pose at weight 0. Standalone frame deltas (glTF targets) combine linearly.
fn morph_weights(shapes: &[BlendShape], weights: &[f32]) -> Result<BTreeMap<String, f32>> {
    Ok(frame_weights(shapes, weights)?.into_iter().map(|(c, f, w)| (morph_name(c, f), w)).collect())
}

/// Nonzero (channel, frame, weight) of [`morph_weights`].
pub(crate) fn frame_weights(shapes: &[BlendShape], weights: &[f32]) -> Result<Vec<(usize, usize, f32)>> {
    let mut out = Vec::new();
    for (i, s) in shapes.iter().enumerate() {
        let w = weights.get(i).copied().unwrap_or(0.);
        ensure!(w.is_finite(), "nonfinite blend shape weight");
        if w == 0. || s.frames.is_empty() {
            continue;
        }
        let mut keys = vec![(0., None)];
        keys.extend(s.frames.iter().enumerate().map(|(n, (k, _))| (*k, Some(n))));
        keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        ensure!(
            keys.windows(2)
                .all(|p| p[0].0.is_finite() && p[1].0.is_finite() && p[0].0 < p[1].0),
            "invalid blend shape frame weights"
        );
        let next = keys.partition_point(|k| k.0 < w).clamp(1, keys.len() - 1);
        let (a, b) = (keys[next - 1], keys[next]);
        let t = (w - a.0) / (b.0 - a.0);
        for (id, f) in [(a.1, 1. - t), (b.1, t)] {
            if let Some(id) = id
                && f != 0.
            {
                out.push((i, id, f));
            }
        }
    }
    Ok(out)
}

// The renderer bakes the non-TRS part of its world matrix into the base
// mesh. A morph displacement is a vector, so translation never applies.
// For a normalized base direction L*b / |L*b|, all its frame deltas need
// the same divisor: normalizing each delta would change the blend curve.
fn transform_deltas(
    deltas: &mut [crate::unity6::BlendDelta],
    source: &crate::native::gfx::MeshData,
    linear: glam::Mat3,
    normal: glam::Mat3,
) {
    use glam::Vec3;
    let direction = |matrix: glam::Mat3, base: Option<Vec3>, delta: [f32; 3]| {
        if delta == [0.; 3] {
            return delta;
        }
        let length = base.map(|v| (matrix * v).length())
            .filter(|v| v.is_finite() && *v > 0.).unwrap_or(1.);
        ((matrix * Vec3::from(delta)) / length).to_array()
    };
    for d in deltas {
        let index = d.index as usize;
        d.position = (linear * Vec3::from(d.position)).to_array();
        d.normal = direction(normal, source.normals.get(index).copied(), d.normal);
        d.tangent = direction(linear, source.tangents.get(index).map(|t| t.truncate()), d.tangent);
    }
}

pub(super) fn add_mesh(
    b: &mut gltf::GlbBuilder,
    node: usize,
    mesh: &mut Mesh6,
    materials: &[Option<usize>],
    rig: &Rig,
    source: &crate::native::gfx::MeshData,
    residual: glam::Mat4,
    pose: &AnimationState,
) -> Result<Option<usize>> {
    let skin = source.skin.as_deref().context("missing mesh skin")?;
    let mut joint_nodes = BTreeMap::new();
    for &(id, parent) in &rig.nodes {
        let rest = &pose.nodes[&name(id)];
        // NodePose uses engine coordinates; the writer accepts Unity coordinates.
        let n = b.node(
            &name(id),
            parent.map(|p| joint_nodes[&p]),
            gltf::mirror_point(rest.translation.unwrap()),
            gltf::mirror_quat(rest.rotation.unwrap()),
            rest.scale.unwrap(),
        )?;
        joint_nodes.insert(id, n);
    }
    let skinned = !rig.bones.is_empty();
    if skinned {
        ensure!(
            mesh.positions.len() == skin.joints.len() && skin.weights.len() == mesh.positions.len(),
            "mesh skin influence count"
        );
        ensure!(
            skin.joints.iter().zip(&skin.weights).all(|(j, w)| w
                .iter()
                .all(|v| v.is_finite() && *v >= 0.)
                && w.iter().sum::<f32>() > 0.
                && j.iter().zip(w).all(|(&idx, &weight)| weight == 0.
                    || rig.bones.get(idx as usize).is_some_and(Option::is_some))),
            "mesh has weighted missing bone"
        );
        // The shader fetches all four palette entries before multiplication,
        // so padding indices must also be valid when their weight is zero.
        (mesh.joints, mesh.weights) = rig.influences.rows(skin).unzip();
    }
    // A weighted rig already contains the world transform in its bones.
    let basis = (!skinned && residual != glam::Mat4::IDENTITY).then(|| {
        (glam::Mat3::from_mat4(residual), glam::Mat3::from_mat4(residual.inverse().transpose()))
    });
    for (i, shape) in skin.shapes.iter().enumerate() {
        for (j, frame) in shape.frames.iter().enumerate() {
            let mut frame = frame.clone();
            if let Some((linear, normal)) = basis {
                transform_deltas(&mut frame.1, source, linear, normal);
            }
            mesh.blend_shapes.push(BlendShape {
                name: morph_name(i, j),
                frames: vec![frame],
            });
        }
    }
    ensure!(
        mesh.blend_shapes.len() <= crysirror_asset::pbr::MAX_MORPH_TARGETS,
        "too many blend shape frames for the shared renderer"
    );
    ensure!(
        skinned || !mesh.blend_shapes.is_empty(),
        "skinned renderer without a usable palette or blend shapes"
    );
    let Some(index) = b.mesh6_full(
        node,
        mesh,
        0..mesh.submeshes.len(),
        materials,
        skinned,
        !mesh.blend_shapes.is_empty(),
    )?
    else {
        return Ok(None);
    };
    if skinned {
        let joints = rig
            .bones
            .iter()
            .map(|id| id.map_or(node, |id| joint_nodes[&id]))
            .collect();
        b.bind_mesh_skin(node, index, joints, &skin.bind_poses)?;
    }
    Ok(Some(index))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instance(path_id: i64) -> Field {
        Field::PPtr(crate::PPtr { file_id: props::INSTANCE_FILE, path_id })
    }

    #[test]
    fn retained_rig_requires_exact_instance_palette_and_bind_count() {
        let rig = Rig {
            nodes: vec![(-10, None), (20, Some(-10))],
            bones: vec![Some(20), None, Some(-10), Some(20)],
            influences: Default::default(),
        };
        let null = Field::PPtr(crate::PPtr::default());
        let mut slots = [instance(20), null, instance(-10), instance(20)];
        let matches = |bones: &[Field], count| rig.matches_instances(bones, count, |_, _| true);
        assert!(matches(&slots, 4));
        assert!(!matches(&slots, 3));
        assert!(!matches(&slots[..3], 4));
        slots.swap(0, 2);
        assert!(!matches(&slots, 4));
        slots.swap(0, 2);
        slots.swap(0, 1);
        assert!(!matches(&slots, 4));
        slots.swap(0, 1);
        for bad in [
            Field::PPtr(crate::PPtr { file_id: 0, path_id: 20 }),
            Field::Int(20),
            instance(20 + (1_i64 << 32)),
            instance(-10),
        ] {
            slots[3] = bad;
            assert!(!matches(&slots, 4));
        }
        assert!(Rig::default().matches_instances(&[], 0, |_, _| unreachable!()));
    }

    #[test]
    fn retained_rig_checks_unweighted_ancestors_and_destroyed_nodes() {
        let rig = Rig {
            nodes: vec![(1, None), (2, Some(1)), (3, Some(2))],
            bones: vec![Some(3)],
            influences: Default::default(),
        };
        let matches = |live: &[(i32, Option<i32>)]| {
            rig.matches_instances(&[instance(3)], 1, |id, parent| live.contains(&(id, parent)))
        };
        assert!(matches(&rig.nodes));
        assert!(!matches(&rig.nodes[1..]));
        assert!(!matches(&[(1, None), (2, None), (3, Some(2))]));
        assert!(!matches(&[(1, None), (2, Some(1)), (3, Some(1))]));
    }

    #[test]
    fn retained_rig_resamples_transforms_and_renderer_morphs() -> Result<()> {
        let rig = Rig { influences: Default::default(), nodes: vec![(1, None)], bones: vec![Some(1)] };
        let skin = MeshSkin {
            bind_poses: vec![glam::Mat4::IDENTITY.to_cols_array()],
            shapes: vec![BlendShape { name: "Test".into(), frames: vec![(100., vec![])] }],
            ..Default::default()
        };
        let sample = |x: f32, weight: f32| {
            let fields = Fields(vec![("m_BlendShapeWeights".into(), Field::Floats(vec![weight]))]);
            rig.sample(&fields, &skin, |_| Ok(NodePose {
                translation: Some([x, 2., 3.]),
                ..Default::default()
            }))
        };
        let first = sample(1., 25.)?;
        let moved = sample(-3., 0.)?;
        assert_eq!(first.nodes[&name(1)].translation, Some([1., 2., 3.]));
        assert_eq!(first.morphs[&morph_name(0, 0)], 0.25);
        assert_eq!(moved.nodes[&name(1)].translation, Some([-3., 2., 3.]));
        assert!(moved.morphs.is_empty());
        assert!(sample(f32::NAN, 0.).is_err());
        assert!(sample(0., f32::NAN).is_err());
        Ok(())
    }

    #[test]
    fn blend_frames_interpolate_relative_to_neutral_and_each_other() {
        let shapes = [BlendShape {
            name: "Smile".into(),
            frames: vec![(50., vec![]), (100., vec![])],
        }];
        let w = morph_weights(&shapes, &[75.]).unwrap();
        assert_eq!(w["unity-shape-0-0"], 0.5);
        assert_eq!(w["unity-shape-0-1"], 0.5);
        assert_eq!(
            morph_weights(&shapes, &[25.]).unwrap()["unity-shape-0-0"],
            0.5
        );
        assert!(morph_weights(&shapes, &[0.]).unwrap().is_empty());
    }
}

/// Object space used when the actual draw publishes a skinned palette.
pub(super) fn draw_space(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    has_bones: bool,
    renderer_world: glam::Mat4,
) -> Result<glam::Mat4> {
    Ok(match props::object_id(e, vm, id, "m_RootBone")? {
        Some(root) if has_bones => e.world()?.world_matrix(root)?,
        _ => renderer_world,
    })
}

/// The bone palette of a renderer into the space of `root` (world matrix):
/// `root⁻¹ · bone · bindpose`, zero for a missing bone.
pub(super) fn palette(e: &Engine, rig: &Rig, skin: &MeshSkin, root: glam::Mat4) -> Result<Vec<[f32; 16]>> {
    let w = e.world()?;
    let from_root = root.inverse();
    ensure!(from_root.is_finite(), "singular skinned renderer root");
    rig.bones
        .iter()
        .zip(&skin.bind_poses)
        .map(|(joint, bind)| {
            Ok(match joint {
                Some(id) => (from_root * w.world_matrix(*id)? * glam::Mat4::from_cols_array(bind)).to_cols_array(),
                None => [0.; 16],
            })
        })
        .collect()
}

/// BakeMesh always removes the renderer's world translation and rotation.
/// Only useScale=true compensates for its scale. Internal local-space
/// consumers (cloth, bounds) need the fully compensated frame.
pub(crate) fn bake_mesh(
    e: &Engine,
    vm: &mut Runtime,
    renderer: i32,
    data: crate::native::gfx::MeshData,
    compensate_scale: bool,
) -> Result<crate::native::gfx::MeshData> {
    let tr = {
        let w = e.world()?;
        w.transform_of(w.owner(renderer)?)?
    };
    bake_snapshot(e, vm, renderer, data, tr, compensate_scale)
}

pub(crate) fn bake_in_frame(
    e: &Engine,
    vm: &mut Runtime,
    renderer: i32,
    data: crate::native::gfx::MeshData,
    tr: i32,
) -> Result<crate::native::gfx::MeshData> {
    bake_snapshot(e, vm, renderer, data, tr, true)
}

fn bake_snapshot(
    e: &Engine,
    vm: &mut Runtime,
    renderer: i32,
    mut data: crate::native::gfx::MeshData,
    tr: i32,
    compensate_scale: bool,
) -> Result<crate::native::gfx::MeshData> {
    let Some(skin) = data.skin.take() else {
        bail!("BakeMesh source has no skin or blend shapes")
    };
    let (fields, file) = props::component_fields(e, renderer)?;
    let (rig, pose) = capture_retained(e, vm, &fields, file, &skin, None)?;
    let w = e.world()?;
    let world = w.world_matrix(tr)?;
    let from_world = if compensate_scale {
        world.inverse()
    } else {
        glam::Mat4::from_rotation_translation(
            w.world_rotation(tr)?.normalize(), world.w_axis.truncate(),
        ).inverse()
    };
    ensure!(from_world.is_finite(), "BakeMesh singular transform");
    let mut palette = Vec::with_capacity(rig.bones.len());
    for (joint, bind) in rig.bones.iter().zip(&skin.bind_poses) {
        palette.push(match joint {
            Some(id) => from_world * w.world_matrix(*id)? * glam::Mat4::from_cols_array(bind),
            None => glam::Mat4::ZERO,
        });
    }
    drop(w);
    bake_pose(&mut data, &skin, &rig, &pose, &palette)?;
    if palette.is_empty() && !compensate_scale {
        // Morph-only meshes have no bone transforms to supply the renderer
        // basis. Apply it once, after the local-space morphs.
        let basis = glam::Mat3::from_mat4(from_world * world);
        for p in &mut data.positions {
            *p = basis * *p;
        }
        for n in &mut data.normals {
            *n = (basis * *n).normalize_or_zero();
        }
        for t in &mut data.tangents {
            *t = (basis * t.truncate()).normalize_or_zero().extend(t.w);
        }
    }
    data.recalculate_bounds();
    Ok(data)
}

fn bake_pose(
    data: &mut crate::native::gfx::MeshData,
    skin: &MeshSkin,
    rig: &Rig,
    pose: &AnimationState,
    palette: &[glam::Mat4],
) -> Result<()> {
    for (i, s) in skin.shapes.iter().enumerate() {
        for (j, (_, deltas)) in s.frames.iter().enumerate() {
            let Some(&w) = pose.morphs.get(&morph_name(i, j)) else {
                continue;
            };
            for delta in deltas {
                let k = delta.index as usize;
                *data
                    .positions
                    .get_mut(k)
                    .context("blend shape vertex out of range")? +=
                    glam::Vec3::from(delta.position) * w;
                if let Some(n) = data.normals.get_mut(k) {
                    *n += glam::Vec3::from(delta.normal) * w;
                }
                if let Some(t) = data.tangents.get_mut(k) {
                    *t += glam::Vec3::from(delta.tangent).extend(0.) * w;
                }
            }
        }
    }
    if !palette.is_empty() {
        ensure!(
            data.positions.len() == skin.joints.len() && data.positions.len() == skin.weights.len(),
            "BakeMesh influence count mismatch"
        );
        for (i, (indices, weights)) in rig.influences.rows(skin).enumerate() {
            ensure!(
                indices
                    .iter()
                    .zip(&weights)
                    .all(|(&j, &w)| w == 0.
                        || rig.bones.get(j as usize).is_some_and(Option::is_some)),
                "missing weighted bone"
            );
            let k = crysirror_asset::anim::skin_matrix(palette, indices, weights)
                .context("invalid mesh skin influences")?;
            // The blended matrix need not be affine for imperfectly
            // normalized weights. Use the shader's homogeneous multiply.
            data.positions[i] = (k * data.positions[i].extend(1.)).truncate();
            if let Some(n) = data.normals.get_mut(i) {
                *n = (k * n.extend(0.)).truncate();
            }
            if let Some(t) = data.tangents.get_mut(i) {
                *t = (k * t.truncate().extend(0.))
                    .truncate()
                    .normalize_or_zero()
                    .extend(t.w);
            }
        }
    }
    for n in &mut data.normals {
        *n = n.normalize_or_zero();
    }
    Ok(())
}

#[cfg(test)]
mod pose_tests {
    use super::super::{Geometry, UnityMaterial, model};
    use super::*;
    use crate::native::gfx::{MeshData, SubMesh};
    use glam::{Mat4, Vec3};
    use std::sync::Arc;

    // Distinct renderer, root and child positions catch accidental bind-pose
    // copies, palette index swaps, and applying the renderer transform twice.
    fn fixture() -> (MeshData, Geometry, AnimationState) {
        let mut p = MeshData {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
            normals: vec![Vec3::Z; 3],
            submeshes: vec![SubMesh {
                indices: vec![0, 1, 2],
                ..Default::default()
            }],
            ..Default::default()
        };
        p.skin = Some(Arc::new(MeshSkin {
            weight_layout: None,
            packed_weights: Default::default(),
            joints: vec![[0, 0, 0, 0], [1, 0, 0, 0], [0, 1, 0, 0]],
            weights: vec![[1., 0., 0., 0.], [1., 0., 0., 0.], [0.25, 0.75, 0., 0.]],
            bind_poses: vec![
                Mat4::IDENTITY.to_cols_array(),
                Mat4::from_translation(Vec3::NEG_X).to_cols_array(),
            ],
            shapes: vec![BlendShape {
                name: "Test".into(),
                frames: vec![(
                    100.,
                    vec![crate::unity6::BlendDelta {
                        index: 1,
                        position: [0., 0., 2.],
                        normal: [0., 0.5, 0.],
                        ..Default::default()
                    }],
                )],
            }],
        }));
        let rig = Rig {
            nodes: vec![(10, None), (20, Some(10))],
            bones: vec![Some(10), Some(20)],
            influences: Default::default(),
        };
        let mut a = AnimationState::default();
        for (id, v) in [(10, Vec3::new(0., 0., 4.)), (20, Vec3::new(1., 2., 0.))] {
            a.nodes.insert(
                name(id),
                NodePose {
                    translation: Some(gltf::mirror_point(v.to_array())),
                    rotation: Some([0., 0., 0., 1.]),
                    scale: Some([1.; 3]),
                },
            );
        }
        a.morphs.insert(morph_name(0, 0), 0.5);
        let g = Geometry {
            atlas: None,
            mesh: 1,
            revision: 1,
            level: 0,
            batch: None,
            materials: vec![Some(UnityMaterial {
                shader: "Unlit/Color".into(),
                ..Default::default()
            })],
            rig: Some(rig),
            textures: Vec::new(),
            residual: Mat4::IDENTITY,
            flip_winding: false,
        };
        (p, g, a)
    }

    #[test]
    fn morph_only_sheared_parent_matches_bake_mesh_in_world_space() -> Result<()> {
        use crate::unity6::BlendDelta;
        let (mut data, mut geometry, _) = fixture();
        let unity = Mat4::from_translation(Vec3::new(3., 4., 5.))
            * Mat4::from_scale(Vec3::new(2., 1., 1.))
            * Mat4::from_rotation_z(0.5);
        let (entity, residual, flip_winding) = super::super::split_transform(unity).unwrap();
        assert_ne!(residual, Mat4::IDENTITY);
        geometry.residual = residual;
        geometry.flip_winding = flip_winding;
        geometry.rig = Some(Rig::default());
        data.normals.fill(Vec3::new(1., 1., 1.).normalize());
        data.tangents = vec![Vec3::new(1., -1., 0.).normalize().extend(-1.); 3];
        data.skin = Some(Arc::new(MeshSkin {
            shapes: vec![BlendShape {
                name: "offset".into(),
                frames: vec![(100., vec![
                    BlendDelta::default(),
                    BlendDelta {
                        index: 1,
                        position: [0.5, 1., -0.25],
                        normal: [-0.25, 0.75, 0.125],
                        tangent: [0.25, 0.5, 0.125],
                        ..Default::default()
                    },
                ])],
            }],
            ..Default::default()
        }));
        let skin = data.skin.as_deref().unwrap();
        let bytes = model::build("morph", &data, &geometry, Some(&AnimationState::default()),
            |_| unreachable!(), &mut model::ModelImages::embedded(&mut Default::default()))?.unwrap();
        let model = crysirror_asset::pbr::load_pbr(&bytes, |_| unreachable!())?;
        let primitive = &model.meshes[0][0];
        assert!(primitive.skin_attrs.is_none());
        assert_eq!(primitive.morphs[0].indices, [1]);
        let mirror = |v: Vec3| Vec3::from(gltf::mirror_point(v.to_array()));
        let object = entity.matrix();
        let normal_matrix = |m: Mat4| glam::Mat3::from_mat4(m).inverse().transpose();
        for weight in [0., 25., 100.] {
            let mut pose = AnimationState::default();
            pose.morphs = morph_weights(&skin.shapes, &[weight])?;
            let mut baked = data.clone();
            bake_pose(&mut baked, skin, geometry.rig.as_ref().unwrap(), &pose, &[])?;
            let morphed = primitive.morphed(|k| pose.morphs.get(k).copied().unwrap_or(0.));
            assert_eq!(morphed.is_some(), weight != 0.);
            let vertices = morphed.as_deref().unwrap_or(&primitive.vertices);
            for (i, v) in vertices.iter().enumerate() {
                let got = object.transform_point3(v.position.into());
                let expected = mirror(unity.transform_point3(baked.positions[i]));
                assert!(got.abs_diff_eq(expected, 1e-5), "position {i} at {weight}: {got} vs {expected}");
                let got = (normal_matrix(object) * Vec3::from(v.normal)).normalize();
                let expected = mirror((normal_matrix(unity) * baked.normals[i]).normalize());
                assert!(got.abs_diff_eq(expected, 1e-5), "normal {i} at {weight}: {got} vs {expected}");
                let got = object.transform_vector3(Vec3::from_slice(&v.tangent)).normalize();
                let expected = mirror(unity.transform_vector3(baked.tangents[i].truncate()).normalize());
                assert!(got.abs_diff_eq(expected, 1e-5), "tangent {i} at {weight}: {got} vs {expected}");
                assert_eq!(v.tangent[3], -1.);
            }
        }
        Ok(())
    }

    #[test]
    fn morph_residual_preserves_zero_deltas_and_direction_scales() {
        use crate::unity6::BlendDelta;
        let data = MeshData {
            normals: vec![Vec3::X, Vec3::ZERO],
            tangents: vec![Vec3::Y.extend(-1.), glam::Vec4::ZERO],
            ..Default::default()
        };
        let mut deltas = [
            BlendDelta::default(),
            BlendDelta {
                normal: [0., 0.5, 0.],
                tangent: [0.25, 0., 0.],
                ..Default::default()
            },
            BlendDelta { index: 1, ..Default::default() },
        ];
        let linear = glam::Mat3::from_diagonal(Vec3::new(2., 4., 1.));
        transform_deltas(&mut deltas, &data, linear, linear.inverse().transpose());
        assert_eq!(deltas[0], BlendDelta::default());
        assert_eq!(deltas[1].position, [0.; 3]);
        assert_eq!(deltas[1].normal, [0., 0.25, 0.]);
        assert_eq!(deltas[1].tangent, [0.125, 0., 0.]);
        assert_eq!(deltas[2], BlendDelta { index: 1, ..Default::default() });
    }

    #[test]
    fn skinned_tangent_only_target_survives_vertex_remap_and_preserves_sign() -> Result<()> {
        use crate::unity6::BlendDelta;
        let (mut data, geometry, pose) = fixture();
        data.submeshes[0].indices = vec![2, 0, 1];
        data.tangents = vec![Vec3::X.extend(1.), Vec3::Y.extend(-1.), Vec3::NEG_X.extend(1.)];
        Arc::make_mut(data.skin.as_mut().unwrap()).shapes[0].frames[0].1 = vec![BlendDelta {
            index: 1,
            tangent: [1., -1., 0.],
            ..Default::default()
        }];
        let bytes = model::build("tangent", &data, &geometry, Some(&pose), |_| unreachable!(),
            &mut model::ModelImages::embedded(&mut Default::default()))?.unwrap();
        let model = crysirror_asset::pbr::load_pbr(&bytes, |_| unreachable!())?;
        let primitive = &model.meshes[0][0];
        assert!(primitive.skin_attrs.is_some());
        assert_eq!(primitive.vertices[0].tangent, [1., 0., 0., 1.]);
        assert_eq!(primitive.vertices[2].tangent, [0., 1., 0., -1.]);
        assert_eq!(primitive.morphs[0].indices, [2]);
        assert_eq!(primitive.morphs[0].tangents, [[-1., -1., 0.]]);
        let vertices = primitive.morphed(|k| pose.morphs[k]).unwrap();
        assert_eq!(vertices[..2], primitive.vertices[..2]);
        let v = vertices[2];
        assert_eq!(v.position, primitive.vertices[2].position);
        assert_eq!(v.normal, primitive.vertices[2].normal);
        assert_eq!(v.tangent[3], -1.);
        assert!(Vec3::from_slice(&v.tangent).abs_diff_eq(Vec3::new(-1., 1., 0.).normalize(), 1e-6));
        Ok(())
    }

    #[test]
    #[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
    fn desktop_gpu_tangent_only_morph_changes_normal_mapped_lighting() -> Result<()> {
        use crate::native::render::static_world::tests::{
            geometry, gpu_sun_frame, pixel, serialized_triangle,
        };
        let mut data = crate::native::bind::mesh::from_mesh6(
            &crate::unity6::mesh(&serialized_triangle(), &|_| None)?,
        );
        data.normals = vec![Vec3::NEG_Z; 3];
        data.uv[0] = data.positions.iter().map(|p| p.extend(0.)).collect();
        // UV reconstruction would give an X tangent. Author +Y, then
        // change only the tangent to -Y, without moving any vertex.
        data.tangents = vec![Vec3::Y.extend(-1.); 3];
        let deltas = (0..3).map(|index| crate::unity6::BlendDelta {
            index, tangent: [0., -2., 0.], ..Default::default()
        }).collect();
        data.skin = Some(Arc::new(MeshSkin {
            shapes: vec![BlendShape { name: "turn".into(), frames: vec![(100., deltas)] }],
            ..Default::default()
        }));
        let mut geometry = geometry();
        geometry.rig = Some(Rig::default());
        let material = geometry.materials[0].as_mut().unwrap();
        material.shader = "Standard".into();
        let texture = material.textures.remove("_MainTex").unwrap();
        material.textures.insert("_BumpMap".into(), texture);
        let mut pose = AnimationState::default();
        let bytes = model::build("tangent", &data, &geometry, Some(&pose), |_| {
            Ok(Some(crate::native::gfx::Pixels {
                width: 1, height: 1, rgba: Arc::from([230, 128, 0, 255]), revision: 1,
            }))
        }, &mut model::ModelImages::embedded(&mut Default::default()))?.unwrap();
        let render = |pose: &AnimationState| -> Result<u8> {
            let transform = super::super::split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0;
            let sun = serde_json::json!({
                "direction": [0., -0.8, 0.6], "intensity": 2., "shadows": false,
                "filter": {"diffuse": true, "specular": false}
            });
            let frame = gpu_sun_frame(&bytes, transform, Some(pose), &[], Some([[0.; 3]; 9]),
                Some([1, 1]), None, Some(sun))?;
            Ok(pixel(&frame, 64, 64)[1])
        };
        let lit = render(&pose)?;
        pose.morphs.insert(morph_name(0, 0), 1.);
        let dark = render(&pose)?;
        assert!(lit > dark.saturating_add(60), "tangent-only morph: {lit} -> {dark}");
        Ok(())
    }

    #[test]
    fn skinned_glb_palette_and_morph_match_cpu_bake_and_respond_to_pose_changes() {
        for (limit, expected_y) in [(Influences::One, 6.), (Influences::Two, 4.75), (Influences::Four, 4.75)] {
            compare_palette_and_bake(limit, expected_y);
        }
    }

    fn compare_palette_and_bake(limit: Influences, expected_y: f32) {
        let (mut d, mut g, a) = fixture();
        g.rig.as_mut().unwrap().influences = limit;
        let bytes = model::build("mesh", &d, &g, Some(&a), |_| unreachable!(), &mut model::ModelImages::embedded(&mut Default::default()))
            .unwrap()
            .unwrap();
        let pbr = crysirror_asset::pbr::load_pbr(&bytes, |_| unreachable!()).unwrap();
        let node = pbr.nodes.iter().position(|n| n.mesh.is_some()).unwrap();
        let s = pbr.nodes[node].skin.unwrap();
        let glb_primitive = &pbr.meshes[0][0];
        let bind = pbr.rest_world();
        let mut current = pbr.nodes.iter().map(|n| n.rest).collect::<Vec<_>>();
        let mut moved = a.clone();
        moved.nodes.get_mut(&name(20)).unwrap().translation = Some([-1., 5., 0.]);
        crysirror_asset::anim::override_nodes(
            &pbr,
            &mut current,
            moved.nodes.iter().map(|(k, v)| (k.as_str(), v)),
        );
        let animated = crysirror_asset::anim::global_pose(&pbr, &current);
        let original_palette = crysirror_asset::anim::palette(&pbr, s, node, &bind);
        let animated_palette = crysirror_asset::anim::palette(&pbr, s, node, &animated);
        assert_ne!(original_palette[1], animated_palette[1]);
        let cpu_palette = [
            Mat4::from_translation(Vec3::Z * 4.),
            Mat4::from_translation(Vec3::new(0., 5., 4.)),
        ];
        let skin = d.skin.take().unwrap();
        bake_pose(&mut d, &skin, g.rig.as_ref().unwrap(), &moved, &cpu_palette).unwrap();
        assert_eq!(
            d.positions,
            [
                Vec3::new(0., 0., 4.),
                Vec3::new(1., 5., 5.),
                Vec3::new(0., expected_y, 4.)
            ]
        );
        let morphed = glb_primitive
            .morphed(|n| moved.morphs.get(n).copied().unwrap_or(0.))
            .unwrap();
        let weights = glb_primitive.skin_attrs.as_ref().unwrap();
        for (idx, (attr, v)) in weights.iter().zip(&morphed).enumerate() {
            let sk = crysirror_asset::anim::skin_matrix(&animated_palette, attr.0, attr.1).unwrap();
            assert!(
                sk.transform_point3(v.position.into())
                    .abs_diff_eq(gltf::mirror_point(d.positions[idx].to_array()).into(), 1e-5)
            );
            assert!(
                Vec3::from_array(v.normal)
                    .abs_diff_eq(gltf::mirror_point(d.normals[idx].to_array()).into(), 1e-5)
            );
        }
    }

    #[test]
    #[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
    fn desktop_gpu_moves_pixels_when_only_the_bone_pose_changes() -> anyhow::Result<()> {
        use crate::native::render::static_world::tests::{
            geometry, gpu_frame, pixel, serialized_triangle, textured_triangle,
        };
        let mut d = crate::native::bind::mesh::from_mesh6(&crate::unity6::mesh(
            &serialized_triangle(),
            &|_| None,
        )?);
        for p in &mut d.positions {
            *p *= 0.5;
        }
        d.skin = Some(Arc::new(MeshSkin {
            weight_layout: None,
            packed_weights: Default::default(),
            joints: vec![[0, 60000, 60000, 60000]; 3],
            weights: vec![[1., 0., 0., 0.]; 3],
            bind_poses: vec![Mat4::IDENTITY.to_cols_array()],
            shapes: vec![],
        }));
        let mut g = geometry();
        g.rig = Some(Rig {
            nodes: vec![(10, None)],
            bones: vec![Some(10)],
            influences: Default::default(),
        });
        let mut a = AnimationState::default();
        a.nodes.insert(
            name(10),
            NodePose {
                translation: Some([0.8, 0., 4.]),
                rotation: Some([0., 0., 0., 1.]),
                scale: Some([1.; 3]),
            },
        );
        let glb = textured_triangle(&d, &g, Some(&a))?;
        let image1 = gpu_frame(&glb, Default::default(), Some(&a))?;
        a.nodes.get_mut(&name(10)).unwrap().translation = Some([-0.8, 0., 4.]);
        let image2 = gpu_frame(&glb, Default::default(), Some(&a))?;
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        let a1 = pixel(&image1, 41, 64);
        let b1 = pixel(&image1, 87, 64);
        assert!(
            (a1 == red && b1 == blue) || (a1 == blue && b1 == red),
            "{a1:?}, {b1:?}"
        );
        assert_eq!(a1, pixel(&image2, 87, 64));
        assert_eq!(b1, pixel(&image2, 41, 64));
        Ok(())
    }

    #[test]
    fn missing_weighted_joint_is_never_drawn_as_a_rigid_model() {
        let (d, mut g, a) = fixture();
        g.rig.as_mut().unwrap().bones[1] = None;
        assert!(
            model::build("missing-joint", &d, &g, Some(&a), |_| unreachable!(), &mut model::ModelImages::embedded(&mut Default::default()))
                .unwrap_err()
                .to_string()
                .contains("missing bone")
        );
    }
}
