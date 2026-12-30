// SPDX-License-Identifier: MPL-2.0
//! Convert a sampled humanoid pose to local joints for the existing pose
//! writer and Playable mixers. Do not reinterpret MotionT/Q as the body.
use super::*;
use crate::native::bind::animation::pose_trace;
use crate::native::bind::animation::slots;
use std::sync::{Arc, Weak};

mod generic;

#[derive(Clone)]
enum TargetRig {
    Human(Arc<BindingTable>),
    Generic(Arc<generic::Chain>),
}

pub(in crate::native::bind::animation) struct CachedRig {
    source: Source,
    file: Weak<crate::SerializedFile>,
    binding: Option<TargetRig>,
}

struct BindingTable {
    paths: Vec<u32>,
    rig: Rig,
}

fn table(source: &Fields) -> Option<TargetRig> {
    if !crate::native::bind::animation::runtime_state::is_human(source) {
        return generic::Chain::read(source)
            .map(Arc::new)
            .map(TargetRig::Generic);
    }
    let keys = field_array(source, "m_Avatar.m_AvatarSkeleton.data.m_ID")?;
    let mapping = SetMapping::from_authored(source, keys.len())?;
    let rig = Rig::read(source, &mapping).ok()?;
    let paths = mapping
        .human_to_local
        .iter()
        .map(|&slot| {
            if let F::Int(id) = keys[slot] {
                Some(id as u32)
            } else {
                None
            }
        })
        .collect::<Option<Vec<_>>>()?;
    if paths.len() != rig.parents.len() || paths.is_empty() {
        return None;
    }
    Some(TargetRig::Human(Arc::new(BindingTable { paths, rig })))
}

// Never retain a bundle for animation. Immutable file mappings, including
// generic rigs, can be reused until the file or avatar changes. Live
// avatar data may be edited and must be read again.
fn binding(e: &Engine, animator: i32) -> R<Option<TargetRig>> {
    let (file, p) = {
        let world = e.world()?;
        let obj = world.obj(animator)?;
        let Kind::Component(c) = &obj.kind else {
            return Ok(None);
        };
        if obj.class != 95 {
            return Ok(None);
        }
        let Some(p) = c.fields.pptr("m_Avatar").filter(|p| !p.is_null()) else {
            return Ok(None);
        };
        if p.file_id == props::INSTANCE_FILE {
            let live = world.objects.get(&(p.path_id as i32));
            return Ok(live.and_then(|o| match &o.kind {
                Kind::Asset(a) if o.class == 90 => a.fields.as_ref().and_then(table),
                _ => None,
            }));
        }
        let Some(file) = c.file else { return Ok(None) };
        (file, p)
    };
    let mut files = e.files()?;
    let Some(source) = resolve(&mut files, file, p)? else {
        return Ok(None);
    };
    if files.unavailable_after_patch.contains(&source) {
        return Ok(None);
    }
    let file = Arc::downgrade(&files.files[source.file].file);
    if let Some(cached) = e.animators()?.clip_rigs.get(&animator)
        && cached.source == source
        && cached.file.ptr_eq(&file)
    {
        return Ok(cached.binding.clone());
    }
    let binding = table(&files.decode(source).map_err(anyhow_err)?);
    drop(files);
    e.animators()?.clip_rigs.insert(
        animator,
        CachedRig {
            source,
            file,
            binding: binding.clone(),
        },
    );
    Ok(binding)
}
use crate::animator::Binding;

type Sample = (Binding, usize, f32);
const CHANNELS: usize = 7 + crate::humanoid::MUSCLES;

pub(in crate::native::bind::animation) fn lane(b: &Binding) -> Option<usize> {
    if b.class_id != 95 || b.pptr || b.path != 0 || b.curves != 1 {
        return None;
    }
    match b.custom {
        8 => match b.attribute {
            7..=13 => Some(b.attribute as usize - 7),
            42..=136 => Some(b.attribute as usize - 42 + 7),
            _ => None,
        },
        0 => {
            static NAMES: std::sync::LazyLock<HashMap<u32, usize>> =
                std::sync::LazyLock::new(|| {
                    let mut names = HashMap::new();
                    for (i, name) in [
                        "RootT.x", "RootT.y", "RootT.z", "RootQ.x", "RootQ.y", "RootQ.z", "RootQ.w",
                    ]
                    .iter()
                    .enumerate()
                    {
                        names.insert(crc32(name), i);
                    }
                    for i in 0..crate::humanoid::MUSCLES {
                        if let Some(name) = crate::humanoid::muscle_name(i) {
                            names.insert(crc32(&name), i + 7);
                        }
                    }
                    names
                });
            NAMES.get(&b.attribute).copied()
        }
        _ => None,
    }
}

/// Center of mass relative to the root in human-scale units. Muscle values retain
/// the clip's normalized units through mixers and user animation jobs.
#[derive(Debug, Clone)]
pub(in crate::native::bind::animation) struct HumanoidPose {
    pub position: Vec3,
    pub rotation: Quat,
    pub muscles: [f32; crate::humanoid::MUSCLES],
    pub scale: f32,
}

impl HumanoidPose {
    pub(in crate::native::bind::animation) fn channels(&self) -> Vec<Sample> {
        self.position
            .to_array()
            .into_iter()
            .chain(self.rotation.to_array())
            .chain(self.muscles)
            .enumerate()
            .map(|(i, v)| {
                (
                    Binding {
                        path: 0,
                        class_id: 95,
                        custom: 8,
                        attribute: if i < 7 {
                            7 + i as u32
                        } else {
                            42 + (i - 7) as u32
                        },
                        curves: 1,
                        pptr: false,
                        script: Default::default(),
                    },
                    0,
                    v,
                )
            })
            .collect()
    }
}

fn targets(e: &Engine, table: &BindingTable, go: i32) -> R<Option<Vec<i32>>> {
    let targets = {
        let mut bound = slots::Root::open(e, go)?;
        let mut rows = vec![go];
        for &path in &table.paths[1..] {
            let Some(target) = bound.target(path)? else {
                return Ok(None);
            };
            rows.push(target);
        }
        rows
    };
    Ok(Some(targets))
}

// A retargeted pose also carries local transforms. Apply body masks to
// those same skeleton nodes, using the rig's compact role indices.
pub(in crate::native::bind::animation) fn mask_roles(
    e: &Engine,
    animator: i32,
    go: i32,
) -> R<Vec<(i32, usize)>> {
    let Some(TargetRig::Human(table)) = binding(e, animator)? else {
        return Ok(Vec::new());
    };
    let Some(nodes) = targets(e, &table, go)? else {
        return Ok(Vec::new());
    };
    let roles = table.rig.roles.iter().chain(table.rig.hands.iter().flatten().flatten());
    Ok(roles.enumerate().filter_map(|(role, &idx)| {
        let node = usize::try_from(idx).ok()?;
        Some((*nodes.get(node)?, role))
    }).collect())
}

pub(in crate::native::bind::animation) fn incoming(
    e: &Engine,
    animator: i32,
    go: i32,
) -> R<Option<HumanoidPose>> {
    let Some(TargetRig::Human(table)) = binding(e, animator)? else {
        return Ok(None);
    };
    let Some(targets) = targets(e, &table, go)? else {
        return Ok(None);
    };
    let world = e.world()?;
    Ok(sample_pose(&world, &targets, &table, &[]))
}

/// Reject unsupported layouts before changing any lanes. Generic avatars
/// bind the aggregate root pose to their authored root motion bone.
pub(in crate::native::bind::animation) fn retarget(
    e: &Engine,
    animator: i32,
    go: i32,
    values: &mut Vec<Sample>,
) -> R<Option<HumanoidPose>> {
    retarget_motion(e, animator, go, values, None)
}

pub(in crate::native::bind::animation) fn retarget_motion(
    e: &Engine,
    animator: i32,
    go: i32,
    values: &mut Vec<Sample>,
    step: Option<&mut crate::native::bind::animation::root_motion::Step>,
) -> R<Option<HumanoidPose>> {
    if !values.iter().any(|(b, _, _)| lane(b).is_some()) {
        if pose_trace::active() {
            pose_trace::rig(e, format_args!("animator={animator} go={go} binding=not_requested reason=no_body_lanes"));
        }
        return Ok(None);
    }
    let table = match binding(e, animator)? {
        Some(TargetRig::Generic(chain)) => {
            if pose_trace::active() {
                pose_trace::rig(e, format_args!("animator={animator} go={go} binding=Generic"));
            }
            chain.apply(e, go, values, step)?;
            return Ok(None);
        }
        Some(TargetRig::Human(t)) => t,
        None => {
            if pose_trace::active() {
                pose_trace::rig(e, format_args!("animator={animator} go={go} binding=unbound"));
            }
            return Ok(None);
        }
    };
    if pose_trace::active() {
        pose_trace::rig(e, format_args!("animator={animator} go={go} binding=Human human_scale={}", table.rig.scale));
    }
    let Some(targets) = targets(e, &table, go)? else {
        return Ok(None);
    };
    let world = e.world()?;
    if pose_trace::active() {
        // The validated human role table indexes into the compact rig, not
        // into the full Avatar skeleton or renderer bone order.
        for role in [0, 5, 6] {
            let Ok(i) = usize::try_from(table.rig.roles[role]) else { continue };
            let Some((&target, rest)) = targets.get(i).zip(table.rig.authored.get(i)) else { continue };
            let tr = world.transform_of(target).ok();
            pose_trace::rig(e, format_args!("animator={animator} role={role} tr={tr:?} path={} authored_local={:?}",
                table.paths[i], (rest.translation, rest.rotation, rest.scale)));
        }
    }
    let Some(sample) = sample_pose(&world, &targets, &table, values) else {
        return Ok(None);
    };
    let root = world.transform_of(go)?;
    let Some(local) = solve_clip(&world, root, &table, &sample) else {
        return Ok(None);
    };
    if pose_trace::active() {
        pose_trace::rig(e, format_args!("animator={animator} go={go} human_solved=true position={:?} rotation={:?}",
            sample.position, sample.rotation));
    }
    values.retain(|(b, _, _)| lane(b).is_none());
    values.extend(local);
    Ok(Some(sample))
}

fn sample_pose(
    w: &World,
    targets: &[i32],
    table: &BindingTable,
    values: &[Sample],
) -> Option<HumanoidPose> {
    let mut channels = [None; CHANNELS];
    for (b, k, v) in values {
        if let Some(i) = lane(b) {
            if *k != 0 || !v.is_finite() || channels[i].replace(*v).is_some() {
                return None;
            }
        }
    }
    let BindingTable { paths, rig } = table;

    let mut ids = Vec::with_capacity(paths.len());
    let mut locals = Vec::with_capacity(paths.len());
    for (index, &target) in targets.iter().enumerate() {
        let id = w.transform_of(target).ok()?;
        let tr = w.tr(id).ok()?;
        if tr.rect.is_some() || ids.contains(&id) {
            return None;
        }
        if index != 0 && tr.parent != Some(*ids.get(usize::try_from(rig.parents[index]).ok()?)?) {
            return None;
        }
        ids.push(id);
        // The body is local to the animator. Its transform (including
        // navigation or root motion) is applied once by the hierarchy.
        locals.push(if index == 0 {
            GatheredLocal::default()
        } else {
            GatheredLocal {
                translation: tr.position,
                rotation: tr.rotation,
                scale: Vec3::ONE,
            }
        });
    }
    let mut lanes = [0.; CHANNELS];
    if channels.iter().any(Option::is_none) {
        // A sparse clip inherits the incoming pose. Never synthesize rest
        // angles if this rig has no verified inverse transform.
        let (p, q, m) = rig.inverse_pose(&locals)?;
        lanes[..3].copy_from_slice(&p.to_array());
        lanes[3..7].copy_from_slice(&q.to_array());
        lanes[7..].copy_from_slice(&m);
    }
    for (v, value) in lanes.iter_mut().zip(channels) {
        if let Some(next) = value {
            *v = next;
        }
    }
    let rotation = Quat::from_slice(&lanes[3..7]);
    if rotation.length_squared() < 1e-10 || !rotation.length_squared().is_finite() {
        return None;
    }
    Some(HumanoidPose {
        position: Vec3::from_slice(&lanes),
        rotation: rotation.normalize(),
        scale: rig.scale,
        muscles: lanes[7..].try_into().ok()?,
    })
}

fn solve_clip(
    w: &World,
    root: i32,
    table: &BindingTable,
    sample: &HumanoidPose,
) -> Option<Vec<Sample>> {
    let BindingTable { paths, rig } = table;
    let body = GatheredLocal {
        translation: sample.position,
        rotation: sample.rotation,
        scale: Vec3::ONE,
    };
    let pose = rig.solve(world_root(w, root).ok()?, body, &sample.muscles)?;
    let mut result = Vec::with_capacity((pose.len() - 1) * 7);
    for (path, local) in paths.iter().copied().zip(pose).skip(1) {
        let mut emit = |attribute, data: &[f32]| {
            let b = Binding {
                path,
                attribute,
                class_id: 4,
                script: Default::default(),
                pptr: false,
                custom: 0,
                curves: data.len(),
            };
            result.extend(data.iter().enumerate().map(|(k, &v)| (b.clone(), k, v)));
        };
        emit(1, &local.translation.to_array());
        emit(2, &stock_rotation(local.rotation).to_array());
    }
    Some(result)
}

// Unity 2019.4 Win64 GetFootHeight and Animator's feet bottom getters
// converge on the same lookup. Human bone -> compact node -> axis length.
// This is a bind measurement, not the animated transform's world Y.
pub(in crate::native::bind::animation) fn foot_height(avatar: &Fields, left: bool) -> Option<f32> {
    let h = props::field(avatar, HUMAN).and_then(fields)?;
    let role = if left { 5 } else { 6 };
    let F::Int(idx) = field_array(h, "m_HumanBoneIndex")?.get(role)? else {
        return None;
    };
    let node = fields(field_array(h, "m_Skeleton.data.m_Node")?.get(usize::try_from(*idx).ok()?)?)?;
    let axis = usize::try_from(node.int("m_AxesId")?).ok()?;
    let a = fields(field_array(h, "m_Skeleton.data.m_AxesArray")?.get(axis)?)?;
    let len = a.float("m_Length")? as f32;
    len.is_finite().then_some(len)
}

// ResetToStancePose copies the avatar's skeleton pose. An all-zero
// muscle vector is not equivalent when the authored rest axes differ.
pub(in crate::native::bind::animation) fn stance(
    e: &Engine,
    animator: i32,
    go: i32,
) -> R<Option<(Vec<(i32, Vec3, Quat, Vec3)>, Option<HumanoidPose>)>> {
    let Some(TargetRig::Human(table)) = binding(e, animator)? else {
        return Ok(None);
    };
    let Some(targets) = targets(e, &table, go)? else {
        return Ok(None);
    };
    let rig = &table.rig;
    let mut rows = Vec::new();
    let mut ids = Vec::new();
    let world = e.world()?;
    for (i, target) in targets.into_iter().enumerate() {
        let id = world.transform_of(target)?;
        let tr = world.tr(id)?;
        if tr.rect.is_some()
            || ids.contains(&id)
            || (i != 0 && tr.parent != Some(ids[rig.parents[i] as usize]))
        {
            return Ok(None);
        }
        ids.push(id);
        if i != 0 {
            let t = rig.authored[i];
            rows.push((id, t.translation, t.rotation, t.scale));
        }
    }
    let mut locals = rig.authored.clone();
    locals[0] = GatheredLocal::default();
    let pose = rig
        .inverse_pose(&locals)
        .map(|(position, rotation, muscles)| HumanoidPose {
            position,
            rotation,
            muscles,
            scale: rig.scale,
        });
    Ok(Some((rows, pose)))
}
