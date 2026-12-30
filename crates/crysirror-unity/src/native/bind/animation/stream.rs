// SPDX-License-Identifier: MPL-2.0
//! Animation C# jobs and script-built animation graphs (2018.2
//! `UnityEngine.Experimental.Animations`, 2019 `UnityEngine.Animations`).
//!
//! Each Animator keeps a binding table: stream/scene transforms and
//! properties bound through `AnimatorJobExtensions`, under a version that
//! unbinding bumps. An `AnimationStream` value names a native stream: the
//! animated local TRS of transforms and float property values (with read
//! masks: present entries were written), root velocities, delta time,
//! weighted input streams and, for humanoid animators, a human pose record.
//! Entries absent from a stream read as the scene's current values.
//!
//! Graph evaluation (each frame for playing graphs, and `Evaluate`) walks
//! every AnimationPlayableOutput from its source: clip playables sample
//! their generic curves, mixers blend inputs by weight with the remainder
//! on the default pose, layer mixers override or add layers, and script
//! playables run their motion and pose stages. Controller nodes feed the
//! same mixers as clips, including explicit motion tracks. Only the output
//! writes to the Animator hierarchy at the output weight.
//!
//! Authored humanoid clips use the same checked skeleton solver as pose
//! handlers. Job edits feed local bones before the next mixer or scene write.
//! Limb IK acts on stream bones. Avatar masks and body-derived trajectory are separate paths.
//! Object-reference job channels require
//! the EntityId ABI (Linux Mono 6000.2–7).
use super::{on, pose};
use crate::animator::{Binding, crc32};
use crate::native::{
    Engine, R, Shared, host,
    bind::{extras::{get_field, put_fields}, props},
    math::{f32_arg, put},
    world::{Kind, World},
};
use crysirror_dotnet::clr::{Runtime, Value};
use glam::{Mat4, Quat, Vec3};
use std::collections::HashMap;

mod human_stream;
pub(crate) mod mask;
mod limbs;
pub(super) use limbs::channel as foot_channel;
pub(super) mod controller_ik;
#[cfg(test)]
pub(super) use human_stream::verify_human_job;

mod entities;
mod binding_lifetime;
mod weights;
mod property_lanes;

const NAMESPACES: [&str; 2] = ["UnityEngine.Animations", "UnityEngine.Experimental.Animations"];
const STREAM_BASE: isize = 0x5354_0000_0000;
const ANIMATOR_BASE: isize = 0x414e_0000_0000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Trs {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    /// Written channels: 1 position, 2 rotation, 4 scale.
    pub mask: u8,
}

/// A float property: GameObject, class id (114 for scripts, -1 for custom
/// stream properties) and attribute hash.
type PropKey = (i32, i32, u32);
impl Stream {
    fn is_reference(&self, k: &PropKey) -> bool {
        self.clip_bindings.get(k).is_some_and(|(b, _)| b.pptr)
    }
}

#[derive(Clone, Debug)]
struct PropBind {
    resolved: Option<i32>,
    reference: bool,
    go: i32,
    class: i32,
    property: String,
    /// The script type of a MonoBehaviour property.
    script: Option<String>,
}

impl PropBind {
    fn key(&self) -> PropKey {
        (self.go, self.class, crc32(&self.property))
    }
}

#[derive(Default)]
struct Bindings {
    version: u32,
    // Handles can survive unbinding in a job's copied data. Never let a
    // stale index address the next transform/property allocated at slot 0.
    stream_base: usize,
    scene_base: usize,
    transforms: Vec<i32>,
    // Stream handles read the Animator's bound pose each evaluation.
    // Scene handles continue to read the current hierarchy.
    defaults: HashMap<i32, Trs>,
    rest: weights::Rest,
    props: Vec<PropBind>,
    scene_transforms: Vec<i32>,
    scene_props: Vec<PropBind>,
}

impl Bindings {
    fn base(&self, scene: bool) -> usize {
        if scene { self.scene_base } else { self.stream_base }
    }

    fn handle(&self, scene: bool, slot: usize) -> R<(u32, i32)> {
        let index = self.base(scene).checked_add(slot)
            .and_then(|i| i32::try_from(i).ok())
            .ok_or_else(|| host("Animator binding index exhausted"))?;
        Ok((self.version, index))
    }

    fn transform(&self, scene: bool, index: usize) -> Option<i32> {
        let list = if scene { &self.scene_transforms } else { &self.transforms };
        list.get(index.checked_sub(self.base(scene))?).copied()
    }

    fn property(&self, scene: bool, index: usize) -> Option<&PropBind> {
        let list = if scene { &self.scene_props } else { &self.props };
        list.get(index.checked_sub(self.base(scene))?)
    }

    fn unbind(&mut self, scene: bool) {
        if scene {
            self.scene_base = self.scene_base.saturating_add(self.scene_transforms.len().max(self.scene_props.len()));
            self.scene_transforms = Vec::new();
            self.scene_props = Vec::new();
        } else {
            self.stream_base = self.stream_base.saturating_add(self.transforms.len().max(self.props.len()));
            self.transforms = Vec::new();
            self.props = Vec::new();
            self.defaults = HashMap::new();
            self.rest = Default::default();
            self.version = self.version.wrapping_add(1).max(2);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Human {
    pose: Option<super::human_pose::lifetime2017::HumanoidPose>,
    edited: bool,
    goals: [limbs::Goal; 4],
    pub hints: [(Vec3, f32); 4],
    hint_set: [bool; 4],
    pub look_at: (Vec3, [f32; 4]),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Stream {
    pub animator: i32,
    pub root: i32,
    ik_layers: Vec<usize>,
    pub trs: HashMap<i32, Trs>,
    pub props: HashMap<PropKey, f32>,
    // Job-written EntityIds are not floating-point clip table indices.
    entities: HashMap<PropKey, u64>,
    entity_inputs: std::collections::HashSet<PropKey>,
    /// Clip bindings of sampled non-transform properties, for writing.
    // Every property from a sampled clip shares one script table, also
    // when streams are cloned for mixing or passed on to another output.
    clip_bindings: HashMap<PropKey, (Binding, std::sync::Arc<[String]>)>,
    pub velocity: Vec3,
    pub angular_velocity: Vec3,
    foot_delta: [Vec3; 2],
    gravity_weight: f32,
    pub delta: f32,
    pub inputs: Vec<(isize, f32)>,
    pub human: Option<Box<Human>>,
}

#[derive(Default)]
pub(crate) struct State {
    jobs: HashMap<isize, usize>,
    animators: HashMap<i32, Bindings>,
    streams: HashMap<isize, Stream>,
    next: isize,
    reported: std::collections::HashSet<&'static str>,
}

fn with<T>(e: &Engine, f: impl FnOnce(&mut State) -> T) -> R<T> {
    let mut state = e.animation_streams.lock().map_err(|_| host("animation stream lock"))?;
    Ok(f(&mut state))
}

// Guest addresses are local to a CLR domain. Only the owning engine can
// resolve them, even when other players have active graphs.
pub(crate) fn allocate_job(e: &Engine, vm: &mut Runtime, h: isize, size: usize) -> R<()> {
    with(e, |s| {
        if s.jobs.contains_key(&h) { return Err(host("duplicate animation job handle")); }
        let data = vm.allocate_domain_storage(size.max(1), 16)?;
        s.jobs.insert(h, data);
        Ok(())
    })?
}

pub(crate) fn job_data(e: &Engine, h: isize) -> R<isize> {
    with(e, |s| s.jobs.get(&h).copied().unwrap_or_default() as isize)
}

pub(crate) fn release_jobs(e: &Engine, vm: &mut Runtime, live: impl Fn(isize) -> bool) -> R<()> {
    with(e, |s| -> R<()> {
        for (_, base) in s.jobs.extract_if(|&id, _| !live(id)) {
            vm.release_domain_storage(base)?;
        }
        Ok(())
    })?
}

fn report(e: &Engine, what: &'static str) -> R<()> {
    if with(e, |s| s.reported.insert(what))? {
        e.warn(format!("animation jobs: {what}"));
    }
    Ok(())
}

fn bindings<T>(e: &Engine, animator: i32, f: impl FnOnce(&mut Bindings) -> T) -> R<T> {
    with(e, |s| {
        let b = s.animators.entry(animator).or_insert_with(|| Bindings { version: 2, ..Default::default() });
        f(b)
    })
}

// ------------------------------------------------------------ streams

fn new_stream(e: &Engine, animator: i32, delta: f32) -> R<isize> {
    let root = e.world()?.owner(animator)?;
    let human = super::runtime_state::animator_is_human(e, animator)?.then(Box::<Human>::default);
    with(e, |s| {
        s.next += 1;
        let id = STREAM_BASE + s.next * 16;
        s.streams.insert(id, Stream { animator, root, delta, human, ..Default::default() });
        id
    })
}

fn free_stream(e: &Engine, id: isize) -> R<()> {
    with(e, |s| s.streams.remove(&id))?;
    Ok(())
}

fn stream<T>(e: &Engine, id: isize, f: impl FnOnce(&mut Stream) -> T) -> R<T> {
    with(e, |s| s.streams.get_mut(&id).map(f))?.ok_or_else(|| host("invalid AnimationStream"))
}

fn stream_type(e: &Engine, vm: &Runtime, name: &str) -> R<String> {
    for ns in NAMESPACES {
        let full = format!("{ns}.{name}");
        if e.managed_type(vm, &full).is_ok() {
            return Ok(full);
        }
    }
    Err(host(format!("{name} is not loaded")))
}

/// The managed AnimationStream value naming stream `id`.
fn stream_value(e: &Engine, vm: &mut Runtime, id: isize) -> R<Value> {
    let animator = stream(e, id, |s| s.animator)?;
    let version = bindings(e, animator, |b| b.version)?;
    let ty = stream_type(e, vm, "AnimationStream")?;
    let token = Value::NativeInt(ANIMATOR_BASE + animator as isize);
    let p = Value::NativeInt(id);
    super::super::text::make_struct(e, vm, &ty, &[
        ("m_AnimatorBindingsVersion", Value::I32(version as i32)),
        ("constant", token.clone()),
        ("input", p.clone()),
        ("output", p.clone()),
        ("workspace", p.clone()),
        ("inputStreamAccessor", p),
        ("animationHandleBinder", token),
    ])
}

fn stream_of(vm: &Runtime, v: &Value) -> R<isize> {
    let id = get_field(vm, v, "output")?.as_native_int()?;
    if id == 0 {
        return Err(host("The AnimationStream is invalid."));
    }
    Ok(id)
}

fn human_of(vm: &Runtime, v: &Value) -> R<isize> {
    let id = get_field(vm, v, "stream")?.as_native_int()?;
    if id == 0 {
        return Err(host("The AnimationHumanStream is invalid."));
    }
    Ok(id)
}

// -------------------------------------------------------- scene values

fn scene_local(e: &Engine, t: i32) -> R<Trs> {
    let w = e.world()?;
    let tr = w.tr(t)?;
    Ok(Trs { position: w.local_position(t)?, rotation: tr.rotation, scale: tr.scale, mask: 0 })
}

/// A rebind changes the default stream input. Keep handle indices stable
/// for jobs already registered with this Animator. Never hold the stream
/// lock while querying scene transforms.
pub(super) fn refresh_bound_pose(e: &Engine, animator: i32) -> R<()> {
    let Some(transforms) = with(e, |s| s.animators.get(&animator).map(|b| b.transforms.clone()))?
        else { return Ok(()) };
    let mut defaults = HashMap::with_capacity(transforms.len());
    for id in transforms {
        let live = e.world()?.objects.contains_key(&id);
        if live {
            defaults.insert(id, scene_local(e, id)?);
        }
    }
    with(e, |s| {
        if let Some(b) = s.animators.get_mut(&animator) {
            b.defaults = defaults;
            b.rest = Default::default();
            b.version = b.version.wrapping_add(1).max(2);
        }
    })
}

fn local_of(e: &Engine, s: &Stream, t: i32) -> R<Trs> {
    match s.trs.get(&t) {
        Some(v) => Ok(*v),
        None => scene_local(e, t),
    }
}

/// World matrix of `t` with the stream's local values below the root.
fn stream_world(e: &Engine, s: &Stream, t: i32) -> R<Mat4> {
    Ok(stream_frame(e, s, t)?.0)
}

fn stream_frame(e: &Engine, s: &Stream, t: i32) -> R<(Mat4, Quat)> {
    let (m, q, _) = stream_basis(e, s, t)?;
    Ok((m, q))
}

fn stream_basis(e: &Engine, s: &Stream, t: i32) -> R<(Mat4, Quat, Vec3)> {
    let (chain, above) = {
        let w = e.world()?;
        let root = w.transform_of(s.root)?;
        let mut chain = vec![t];
        let mut cur = t;
        let mut above = None;
        while cur != root {
            match w.tr(cur)?.parent {
                Some(p) => {
                    chain.push(p);
                    cur = p;
                }
                None => break,
            }
        }
        if cur == root {
            above = w.tr(root)?.parent;
        }
        (chain, above)
    };
    let (mut m, mut rotation, mut signs) = match above {
        Some(p) => {
            let w = e.world()?;
            (w.world_matrix(p)?, w.world_rotation(p)?, w.axis_signs(Some(p))?)
        }
        None => (Mat4::IDENTITY, Quat::IDENTITY, Vec3::ONE),
    };
    for &id in chain.iter().rev() {
        let l = local_of(e, s, id)?;
        m *= Mat4::from_scale_rotation_translation(l.scale, l.rotation, l.position);
        rotation *= World::reflect_rotation(l.rotation, signs);
        signs *= l.scale.signum();
    }
    Ok((m, rotation, signs))
}

// UnityPlayer 2020.3 Win64 155660 -> 154da0. Transform the point
// through each sampled ancestor separately. Inverting the composed matrix
// loses *all* channels when just one scale component collapses.
fn parent_local_point(e: &Engine, s: &Stream, mut t: i32, mut point: Vec3) -> R<Vec3> {
    let mut chain = Vec::new();
    {
        let w = e.world()?;
        let root = w.transform_of(s.root)?;
        while let Some(parent) = w.tr(t)?.parent {
            if t == root {
                point = w.world_to_local(parent)?.transform_point3(point);
                break;
            }
            chain.push(parent);
            t = parent;
        }
    }
    for ancestor in chain.into_iter().rev() {
        let a = local_of(e, s, ancestor)?;
        point = (a.rotation.inverse() * (point - a.position)) * World::inverse_scale_axes(a.scale);
    }
    Ok(point)
}

// TransformStreamHandle.SetLocalTRS and SetGlobalTR only fill unread
// channels when useMask is set. Win64 2020.3 11e645/11d8eb, Linux x64
// 6000.7 1bf60f0/1bf6865. A single-channel setter always overwrites.
fn writable(mask: u8, channels: u8, use_mask: bool) -> u8 {
    if use_mask { channels & !mask } else { channels }
}

fn parent_frame(e: &Engine, s: &Stream, t: i32) -> R<(Mat4, Quat, Vec3)> {
    let parent = e.world()?.tr(t)?.parent;
    match parent {
        Some(p) => stream_basis(e, s, p),
        None => Ok((Mat4::IDENTITY, Quat::IDENTITY, Vec3::ONE)),
    }
}

/// A scene property value.
fn scene_prop(e: &Engine, vm: &mut Runtime, b: &PropBind) -> R<f32> {
    if b.class == 4 {
        let transform = e.world()?.transform_of(b.go)?;
        let l = scene_local(e, transform)?;
        return property_lanes::Lane::parse(&b.property).map(|lane| lane.get(&l))
            .ok_or_else(|| host(format!("unsupported Transform scene property {}", b.property)));
    }
    let comp = component(e, vm, b)?;
    let Some((id, script)) = comp else { return Ok(0.0) };
    if let Some(obj) = script {
        let v = vm.get_field(obj, &b.property)?;
        return Ok(match v {
            Value::F32(f) => f,
            Value::F64(f) => f as f32,
            Value::I32(i) => i as f32,
            Value::I64(i) => i as f32,
            _ => 0.0,
        });
    }
    Ok(props::get_num(e, id, &b.property, 0.0)? as f32)
}

/// The component (and script object) a property binds to.
fn component(e: &Engine, vm: &mut Runtime, b: &PropBind) -> R<Option<(i32, Option<crysirror_dotnet::clr::ObjectRef>)>> {
    let comps = {
        let w = e.world()?;
        let go = w.go(b.go)?;
        if let Some(id) = b.resolved
            && let Some(obj) = w.objects.get(&id)
            && go.components.contains(&id)
        {
            return Ok(Some((id, matches!(&obj.kind, Kind::Script(_)).then(|| obj.wrapper.object()))));
        }
        go.components.clone()
    };
    for c in comps {
        let (class, kind_script, ty, wrapper) = {
            let w = e.world()?;
            let o = w.obj(c)?;
            (o.class, matches!(o.kind, Kind::Script(_)), o.ty.clone(), o.wrapper.object())
        };
        if kind_script {
            if let Some(name) = &b.script
                && e.derives(vm, &ty, name)?
            {
                return Ok(Some((c, Some(wrapper))));
            }
        } else if class == b.class {
            return Ok(Some((c, None)));
        }
    }
    Ok(None)
}

fn write_prop(e: &Engine, vm: &mut Runtime, b: &PropBind, v: f32) -> R<()> {
    if b.class == 4 {
        return property_lanes::write_scene(e, b, v);
    }
    let Some((id, script)) = component(e, vm, b)? else { return Ok(()) };
    match script {
        Some(obj) => {
            let old = vm.get_field(obj, &b.property)?;
            let new = match old {
                Value::F64(_) => Value::F64(f64::from(v)),
                Value::I32(_) => Value::I32(v.round() as i32),
                Value::I64(_) => Value::I64(v.round() as i64),
                _ => Value::F32(v),
            };
            vm.set_field(obj, &b.property, new)?;
        }
        None => props::update_fields(e, id, |f| props::set_field(f, &b.property, crate::managed::Value::Float(f64::from(v))))?,
    }
    Ok(())
}

fn class_of(vm: &Runtime, e: &Engine, ty: &Value) -> R<(i32, Option<String>)> {
    let t = vm.type_of_object(ty)?.ok_or_else(|| host("BindStreamProperty requires a type"))?;
    let name = vm.type_name(&t)?;
    for id in 0..2000 {
        if crate::native::classes::is_component(id) && crate::native::classes::managed(id).as_deref() == Some(name.as_str()) {
            return Ok((id, None));
        }
    }
    let _ = e;
    Ok((114, Some(name)))
}

// --------------------------------------------------------- evaluation

/// Sample `clip` at `time` into a stream of `animator`.
fn sample_clip(e: &Engine, id: isize, clip: i32, node: &crate::native::bind::playables::NodeView) -> R<()> {
    let sample = super::sampled::for_sample(e, clip)?;
    let looping = node.clip_loop.unwrap_or(sample.clip.looping);
    let mut samples = sample.clip.sample_with_loop(node.time as f32, looping);
    if node.remove_start {
        sample.start().inverse().apply(&sample.clip, &mut samples);
    }
    let values = sample.clip.bind_samples(samples);
    let (start, end) = node.motion_interval;
    let trajectory = sample.track.as_ref()
        .map(|track| track.displacement_with_loop(&sample.clip, start, end, looping)).transpose()?;
    write_sample(e, id, values, &sample.types, trajectory)
}

fn write_sample(e: &Engine, id: isize, mut values: Vec<(Binding, usize, f32)>, types: &[String],
    mut trajectory: Option<super::root_motion::Step>) -> R<()> {
    let (root, animator) = stream(e, id, |s| (s.root, s.animator))?;
    let authored = super::human_pose::lifetime2017::retarget_motion(e, animator, root, &mut values, trajectory.as_mut())?;
    let goals = if stream(e, id, |s| s.human.is_some())? {
        limbs::sample(&mut values)
    } else {
        [None; 4]
    };
    // Use the same Animator binding lifetime as the controller and mask.
    // Rebuilding every path string per clip also resolved renamed objects
    // differently between the controller and the playable in one frame.
    let mut paths = super::slots::Root::open(e, root)?;
    let mut last = None;
    let mut trs: HashMap<i32, Trs> = HashMap::new();
    let mut floats = Vec::new();
    for (b, channel, v) in values {
        let (go, t) = match last {
            Some((path, go, t)) if path == b.path => (go, t),
            _ => {
                let Some(go) = paths.target(b.path)? else { continue };
                let t = e.world()?.transform_of(go)?;
                last = Some((b.path, go, t));
                (go, t)
            }
        };
        if b.class_id == 4 && matches!(b.attribute, 1..=3) {
            let entry = match trs.get(&t) {
                Some(x) => *x,
                None => stream(e, id, |s| s.trs.get(&t).copied())?.map_or_else(|| weights::local(e, animator, t), Ok)?,
            };
            let mut x = entry;
            match b.attribute {
                1 => {
                    x.position[channel] = v;
                    x.mask |= 1;
                }
                2 => {
                    let mut q = x.rotation.to_array();
                    q[channel] = v;
                    x.rotation = Quat::from_array(q);
                    x.mask |= 2;
                }
                _ => {
                    x.scale[channel] = v;
                    x.mask |= 4;
                }
            }
            trs.insert(t, x);
        } else if b.class_id == 95 {
            if super::root_motion::lane(&b).is_none() {
                super::clips::AnimatorCurve::classify(b.custom, b.attribute).report(e)?;
            }
        } else {
            floats.push(((go, b.class_id, b.attribute), b, v));
        }
    }
    stream(e, id, |s| {
        if let Some(h) = &mut s.human {
            for (g, raw) in h.goals.iter_mut().zip(goals) {
                if raw.is_some() { g.sample = raw; g.target = None; }
            }
        }
        if let (Some(pose), Some(h)) = (authored, &mut s.human) {
            h.pose = Some(pose);
            h.edited = false;
        }
        if let Some(delta) = trajectory {
            let output = super::root_motion::Output { delta, seconds: s.delta };
            s.velocity = output.velocity(false);
            s.angular_velocity = output.velocity(true);
            s.foot_delta = delta.feet;
            s.gravity_weight = delta.gravity;
        }
        for (t, mut x) in trs {
            x.rotation = crate::native::world::unit_rotation(x.rotation);
            s.trs.insert(t, x);
        }
        if !floats.is_empty() {
            let types: std::sync::Arc<[String]> = types.into();
            for (k, b, v) in floats {
                s.props.insert(k, v);
                s.clip_bindings.insert(k, (b, types.clone()));
            }
        }
    })?;
    Ok(())
}

fn blend_into(e: &Engine, out: &mut Stream, inputs: &[(Stream, f32)], normalize: bool) -> R<()> {
    let total: f32 = inputs.iter().map(|(_, w)| w.max(0.0)).sum();
    if total == 0. { return Ok(()); }
    let scale = if normalize && total > 0.0 { 1.0 / total } else { 1.0 };
    let rest = (1.0 - total * scale).max(0.0);
    out.gravity_weight *= rest;
    out.velocity *= rest;
    out.angular_velocity *= rest;
    for delta in &mut out.foot_delta { *delta *= rest; }
    for (input, weight) in inputs {
        if !(*weight > 0.) { continue; }
        let w = weight.max(0.) * scale;
        out.gravity_weight += input.gravity_weight * w;
        out.velocity += input.velocity * w;
        out.angular_velocity += input.angular_velocity * w;
        for (dst, d) in out.foot_delta.iter_mut().zip(input.foot_delta) { *dst += d * w; }
    }
    let mut keys: Vec<i32> = inputs.iter().filter(|(_, w)| *w > 0.)
        .flat_map(|(s, _)| s.trs.iter().filter_map(|(&t,v)| (v.mask != 0).then_some(t))).collect();
    keys.sort_unstable();
    keys.dedup();
    for t in keys {
        let base = weights::base(e, out, t)?;
        let (mut p, mut sc) = (base.position * rest, base.scale * rest);
        let mut q = base.rotation * rest;
        let mut mask = base.mask;
        for (s, w) in inputs {
            if !(*w > 0.) { continue; }
            let w = *w * scale;
            let v = s.trs.get(&t).copied().unwrap_or(base);
            mask |= v.mask;
            p += (if v.mask & 1 != 0 { v.position } else { base.position }) * w;
            sc += (if v.mask & 4 != 0 { v.scale } else { base.scale }) * w;
            let r = if v.mask & 2 != 0 { v.rotation } else { base.rotation };
            let r = if q.dot(r) < 0.0 { -r } else { r };
            q = q + r * w;
        }
        out.trs.insert(t, Trs { position: p, rotation: q.normalize(), scale: sc, mask });
    }
    human_stream::mix(e, out, inputs, scale, rest)?;
    let mut pkeys: Vec<PropKey> = inputs.iter().filter(|(_, w)| *w > 0.)
        .flat_map(|(s, _)| s.props.keys().chain(s.entities.keys()).copied()).collect();
    pkeys.sort_unstable();
    pkeys.dedup();
    for k in pkeys {
        if weights::mix_reference(e, out, k, inputs, scale, rest)? { continue; }
        let base = out.props.get(&k).copied().or(weights::value(e, out.animator, &k)?).unwrap_or_else(|| inputs.iter().filter(|(_, w)| *w > 0.).find_map(|(s, _)| s.props.get(&k).copied()).unwrap_or(0.0));
        let mut v = base * rest;
        for (s, w) in inputs {
            if !(*w > 0.) { continue; }
            v += s.props.get(&k).copied().unwrap_or(base) * *w * scale;
        }
        out.props.insert(k, v);
        if let Some(b) = inputs.iter().filter(|(_, w)| *w > 0.).find_map(|(s, _)| s.clip_bindings.get(&k).cloned()) {
            out.clip_bindings.insert(k, b);
        }
    }
    Ok(())
}

fn mix_channels(mut cur: Trs, v: Trs, rest: Option<Trs>, w: f32) -> Trs {
    if v.mask & 1 != 0 {
        cur.position = match rest {
            Some(r) => cur.position + (v.position - r.position) * w,
            None => cur.position.lerp(v.position, w),
        };
    }
    if v.mask & 2 != 0 {
        let rotation = crate::native::world::unit_rotation(v.rotation);
        cur.rotation = match rest {
            Some(r) => (Quat::IDENTITY.slerp(rotation * r.rotation.inverse(), w) * cur.rotation).normalize(),
            None => cur.rotation.slerp(rotation, w).normalize(),
        };
    }
    if v.mask & 4 != 0 {
        cur.scale = match rest {
            Some(r) => cur.scale + (v.scale - r.scale) * w,
            None => cur.scale.lerp(v.scale, w),
        };
    }
    cur.mask |= v.mask;
    cur
}

#[cfg(test)]
fn layer_into(e: &Engine, out: &mut Stream, layers: &[(Stream, f32, bool)]) -> R<()> {
    layer_into_masked(e, out, layers, &[])
}

fn layer_into_masked(e: &Engine, out: &mut Stream, layers: &[(Stream, f32, bool)], masks: &[mask::Weights]) -> R<()> {
    human_stream::layers(e, out, layers, masks)?;
    let unmasked = mask::Weights::default();
    for (i, (layer, weight, additive)) in layers.iter().enumerate() {
        let w = weight.clamp(0., 1.);
        if !(w > 0.) { continue; }
        let mask = masks.get(i).unwrap_or(&unmasked);
        let motion = w * mask.root(out);
        let add = *additive && i > 0;
        if motion > 0. {
            if add {
                out.gravity_weight = (out.gravity_weight + layer.gravity_weight * motion).min(1.);
                out.velocity += layer.velocity * motion;
                out.angular_velocity += layer.angular_velocity * motion;
            } else {
                out.gravity_weight += (layer.gravity_weight - out.gravity_weight) * motion;
                out.velocity = out.velocity.lerp(layer.velocity, motion);
                out.angular_velocity = out.angular_velocity.lerp(layer.angular_velocity, motion);
            }
        }
        for (foot, (dst, d)) in out.foot_delta.iter_mut().zip(layer.foot_delta).enumerate() {
            if mask.part(9 + foot) {
                *dst = if add { *dst + d * w } else { dst.lerp(d, w) };
            }
        }
        for (&t, v) in &layer.trs {
            // An unanimated node can still be present in the input's
            // default pose. A rotation curve must not reset its position.
            if v.mask == 0 { continue; }
            let weight = if mask.unrestricted() { w } else {
                let go = e.world()?.tr(t)?.go;
                w * if go == out.root { mask.root(out) } else { mask.transform(go) }
            };
            if weight <= 0. { continue; }
            let cur = weights::base(e, out, t)?;
            let rest = if add { Some(weights::local(e, out.animator, t)?) } else { None };
            out.trs.insert(t, mix_channels(cur, *v, rest, weight));
        }
        if !add {
            for &k in layer.entities.keys() {
                let influence = w * mask.path(k.0);
                if influence > 0. {
                    weights::discrete(e, out, k, layer, influence >= 0.5)?;
                }
            }
        }
        for (&k, &v) in &layer.props {
            let w = w * mask.path(k.0);
            if w <= 0. { continue; }
            if layer.is_reference(&k) {
                if !add { weights::discrete(e, out, k, layer, w >= 0.5)?; }
                continue;
            }
            let rest = weights::value(e, out.animator, &k)?;
            let cur = out.props.get(&k).copied().or(rest).unwrap_or(v);
            let from = if add { rest.unwrap_or(0.) } else { cur };
            out.props.insert(k, cur + (v - from) * w);
            if let Some(b) = layer.clip_bindings.get(&k) {
                out.clip_bindings.insert(k, b.clone());
            }
        }
    }
    Ok(())
}

fn snapshot(e: &Engine, id: isize) -> R<Stream> {
    stream(e, id, |s| s.clone())
}

/// One output evaluation may encounter the same upstream node repeatedly.
/// Keep input streams alive through both job stages, then release all
/// intermediates even when a producer or asset decode fails.
#[cfg(test)]
fn eval(e: &Engine, vm: &mut Runtime, h: isize, animator: i32, delta: f32) -> R<isize> {
    eval_output(e, vm, h, animator, delta, None)
}

fn eval_output(e: &Engine, vm: &mut Runtime, h: isize, animator: i32, delta: f32, initial: Option<&Stream>) -> R<isize> {
    let mut cache = HashMap::new();
    let result = eval_seeded(e, vm, h, animator, delta, 0, &mut cache, initial);
    let keep = result.as_ref().ok().copied();
    with(e, |state| {
        for (id, _) in cache.into_values() {
            if Some(id) != keep { state.streams.remove(&id); }
        }
    })?;
    result
}

#[cfg(test)]
fn eval_node(e: &Engine, vm: &mut Runtime, h: isize, animator: i32, delta: f32,
    depth: u8, cache: &mut HashMap<isize, (isize, bool)>) -> R<isize> {
    eval_seeded(e, vm, h, animator, delta, depth, cache, None)
}

fn eval_seeded(e: &Engine, vm: &mut Runtime, h: isize, animator: i32, delta: f32,
    depth: u8, cache: &mut HashMap<isize, (isize, bool)>, initial: Option<&Stream>) -> R<isize> {
    if let Some(&(id, ready)) = cache.get(&h) {
        return if ready { Ok(id) } else { Err(host("cycle in animation playable inputs")) };
    }
    if depth > 64 {
        return Err(host("animation playable depth limit"));
    }
    let out = new_stream(e, animator, delta)?;
    cache.insert(h, (out, true));
    if let Some(base) = initial {
        stream(e, out, |s| {
            *s = base.clone();
            s.delta = delta;
        })?;
    } else {
        with(e, |state| {
            if let Some(b) = state.animators.get(&animator)
                && let Some(s) = state.streams.get_mut(&out)
            {
                s.trs.clone_from(&b.defaults);
            }
        })?;
    }
    if h == 0 { return Ok(out); }
    let Some(node) = crate::native::bind::playables::node(h)? else { return Ok(out) };
    cache.insert(h, (out, false));
    let kind = node.kind.unwrap_or("");
    let short = kind.rsplit('.').next().unwrap_or(kind);
    let mut children = Vec::new();
    for &(input, w) in &node.inputs {
        let s = eval_seeded(e, vm, input, animator, delta, depth + 1, cache, initial)?;
        children.push((s, w));
    }
    let snapshots = children.iter().map(|(s, w)| Ok((snapshot(e, *s)?, *w))).collect::<R<Vec<_>>>()?;
    match short {
        "AnimationClipPlayable" => {
            // Drop the world guard before sample_clip looks up the clip asset.
            let clip_id = match &node.clip {
                Some(clip) => e.world()?.try_id(&Value::Object(clip.object())),
                None => None,
            };
            if let Some(id) = clip_id {
                sample_clip(e, out, id, &node)?;
                // Solve in this clip's stream, before parent mixers and
                // output weights. Playable IK requests a separate callback.
                if node.foot_ik { limbs::solve_clip_feet(e, out)?; }
                if node.playable_ik { stream(e, out, |s| s.ik_layers.push(0))?; }
            }
        }
        "AnimationMixerPlayable" | "AnimationScriptPlayable" if short != "AnimationScriptPlayable" || node.process_inputs => {
            let mut s = snapshot(e, out)?;
            blend_into(e, &mut s, &snapshots, node.normalize)?;
            stream(e, out, |o| *o = Stream { inputs: Vec::new(), ..s })?;
        }
        "AnimationLayerMixerPlayable" => {
            let mut s = snapshot(e, out)?;
            let mut layers: Vec<_> = snapshots.into_iter().enumerate().map(|(i, (st, w))| (st, w, node.additive.get(i).copied().unwrap_or(false))).collect();
            let weights = node.masks.iter().map(|m| mask::Weights::resolve(e, &s, m.as_ref())).collect::<R<Vec<_>>>()?;
            for ((st, _, _), mask) in layers.iter_mut().zip(&weights) {
                if let Some(h) = st.human.as_mut() {
                    for (i, goal) in h.goals.iter_mut().enumerate() {
                        if !mask.part(9 + i) { *goal = Default::default(); }
                    }
                }
            }
            layer_into_masked(e, &mut s, &layers, &weights)?;
            stream(e, out, |o| *o = s)?;
        }
        "AnimatorControllerPlayable" => {
            let subject = super::controller_playables()?.by_handle.get(&h).copied()
                .ok_or_else(|| host("released AnimatorControllerPlayable"))?;
            if super::prepare(e, subject)? {
                let go = stream(e, out, |s| s.root)?;
                let (from, to) = node.motion_interval;
                let (motion, values, step) = super::sample_controller(e, vm, subject, go, to - from)?;
                write_sample(e, out, values, &motion.script_types, Some(step))?;
                controller_ik::playable(e, subject, &motion, out)?;
            }
        }
        "AnimationOffsetPlayable" => {
            if let Some((mut input, _)) = snapshots.into_iter().next() {
                let (p, q) = node.offset.ok_or_else(|| host("missing AnimationOffsetPlayable frame"))?;
                let offset = super::offset::Frame::new(p, q);
                let t = e.world()?.transform_of(input.root)?;
                if let Some(root) = input.trs.get_mut(&t) {
                    if root.mask & 1 != 0 {
                        root.position = offset.position + offset.rotation * root.position;
                    }
                    if root.mask & 2 != 0 {
                        root.rotation = crate::native::world::unit_rotation(offset.rotation * root.rotation);
                    }
                }
                input.inputs.clear();
                stream(e, out, |s| *s = input)?;
            }
        }
        _ => {
            // Pass-through kinds use their first input.
            if !short.contains("Script")
                && let Some((first, _)) = snapshots.into_iter().next()
            {
                stream(e, out, |o| {
                    o.human = first.human;
                    o.ik_layers = first.ik_layers;
                    o.velocity = first.velocity;
                    o.angular_velocity = first.angular_velocity;
                    o.foot_delta = first.foot_delta;
                    o.gravity_weight = first.gravity_weight;
                    o.trs = first.trs;
                    o.props = first.props;
                    o.entities = first.entities;
                    o.clip_bindings = first.clip_bindings;
                })?;
            }
        }
    }
    if short == "AnimationScriptPlayable" {
        let data = job_data(e, h)?;
        if data == 0 { return Err(host("animation job belongs to a different domain or was released")); }
        stream(e, out, |o| {
            o.inputs = children.clone();
            entities::capture_inputs(o);
        })?;
        run_job(e, vm, out, node.job, data)?;
        human_stream::flush(e, out)?;
    }
    if matches!(short, "AnimationClipPlayable" | "AnimatorControllerPlayable" | "AnimationScriptPlayable") {
        weights::capture(e, vm, out)?;
    }
    cache.insert(h, (out, true));
    Ok(out)
}

/// Both producer stages share job data and the same native stream. The
/// second stage must see any mutations made by ProcessRootMotion.
fn run_job(e: &Engine, vm: &mut Runtime, id: isize, job: isize, data: isize) -> R<()> {
    let value = stream_value(e, vm, id)?;
    let ty = e.managed_type(vm, &stream_type(e, vm, "AnimationStream")?)?;
    let size = vm.unmanaged_size(&ty)?.unwrap_or(64).max(8);
    let buf = vm.allocate_domain_storage(size, 16)?;
    let result = (|| {
        vm.write_byref(&crysirror_dotnet::clr::value::ManagedByRef::Native { address: buf, element: ty.clone().into(), read_only: false }, value)?;
        for (pose, what) in [(false, "IAnimationJob.ProcessRootMotion"), (true, "IAnimationJob.ProcessAnimation")] {
            crate::native::lifecycle::guarded(e, vm, what, |vm| {
                crate::native::bind::jobs::run_animation(e, vm, job, data as usize, buf as isize, pose)
                    .map(|_| None)
            })?;
        }
        Ok(())
    })();
    vm.release_domain_storage(buf)?;
    result
}

/// Write stream `id` to its Animator hierarchy at `weight`.
fn apply(e: &Engine, vm: &mut Runtime, id: isize, weight: f32, output: bool) -> R<()> {
    human_stream::flush(e, id)?;
    let mut s = snapshot(e, id)?;
    let w = weight.clamp(0.0, 1.0);
    if w <= 0.0 {
        return Ok(());
    }
    weights::output(e, &mut s, w)?;
    {
        let mut world = e.world()?;
        for (&t, v) in &s.trs {
            if v.mask == 0 || world.tr(t).is_err() {
                continue;
            }
            let tr = world.tr_mut(t)?;
            if v.mask & 2 != 0 {
                tr.rotation = crate::native::world::unit_rotation(v.rotation);
            }
            if v.mask & 4 != 0 {
                tr.scale = v.scale;
            }
            if v.mask & 1 != 0 {
                world.set_local_position(t, v.position)?;
            }
            world.mark_animated(t, v.mask);
        }
    }
    let bound = bindings(e, s.animator, |b| b.props.clone())?;
    for b in bound.iter().filter(|b| b.reference) {
        if let Some(&raw) = s.entities.get(&b.key()) {
            entities::apply_value(e, vm, b, raw)?;
        }
    }
    for (k, v) in &s.props {
        if let Some(b) = bound.iter().find(|b| !b.reference && b.key() == *k) {
            write_prop(e, vm, b, *v)?;
        } else if let Some((binding, types)) = s.clip_bindings.get(k) {
            pose::apply(e, vm, s.root, types, &[(binding.clone(), 0, *v)])?;
        }
    }
    // Closing an animation stream writes its handles without evaluating a graph.
    if !output { return Ok(()); }
    let auto = props::get_num(e, s.animator, "m_ApplyRootMotion", 0.)? != 0.;
    let step = super::root_motion::Step {
        position: s.velocity * (s.delta * w),
        rotation: Quat::from_scaled_axis(s.angular_velocity * (s.delta * w)),
        feet: s.foot_delta.map(|d| d * w),
        gravity: (s.gravity_weight * w).clamp(0., 1.),
        ..Default::default()
    };
    super::root_motion::finish(e, vm, s.animator, s.root, step, s.delta, auto)?;
    if let Some(h) = s.human.filter(|_| !s.ik_layers.is_empty()) {
        controller_ik::run(e, vm, s.animator, &s.ik_layers, h.goals.map(|g|g.sample))?;
    }
    Ok(())
}

/// Evaluate the animation outputs of `graph` (all playing graphs when
/// `None`) and write them to their Animators.
pub(crate) fn evaluate(e: &Engine, vm: &mut Runtime, graph: Option<isize>, delta: f32) -> R<()> {
    let graphs = match graph {
        Some(g) => vec![g],
        None => crate::native::bind::playables::playing_graphs()?,
    };
    let mut ordered = Vec::new();
    for g in graphs {
        let delta = match graph {
            Some(_) => delta, // Explicit Evaluate overrides even a manual time mode.
            None => {
                let Some(step) = crate::native::bind::playables::output_step(g)? else { continue };
                step
            }
        };
        for out in crate::native::bind::playables::animation_outputs(Some(g))? {
            if out.source == 0 { continue; }
            let Some(target) = out.target.as_ref() else { continue };
            let Some(animator) = e.world()?.try_id(&Value::Object(target.object())) else { continue };
            ordered.push((out, animator, delta));
        }
    }
    // A second output must not implicitly read the first through the
    // scene. Commit once per Animator, sharing only in this evaluation.
    ordered.sort_unstable_by_key(|(out, _, _)| out.order);
    let mut last = HashMap::new();
    for (i, (out, animator, _)) in ordered.iter().enumerate() {
        if out.weight > 0. { last.insert(*animator, i); }
    }
    let mut previous = HashMap::<i32, Stream>::new();
    for (i, (out, animator, delta)) in ordered.into_iter().enumerate() {
        let _ = out.port;
        let initial = if out.previous_inputs { previous.get(&animator) } else { None };
        let id = eval_output(e, vm, out.source, animator, delta, initial)?;
        let result = (|| -> R<Option<Stream>> {
            if out.weight <= 0. { return Ok(None); }
            let final_output = last.get(&animator) == Some(&i);
            let mut weight = out.weight;
            if let Some(base) = initial.filter(|_| weight < 1.) {
                let mut blended = base.clone();
                blended.delta = delta;
                blend_into(e, &mut blended, &[(snapshot(e, id)?, weight)], false)?;
                stream(e, id, |s| *s = blended)?;
                weight = 1.;
            }
            if final_output {
                apply(e, vm, id, weight, true)?;
                return Ok(None);
            }
            human_stream::flush(e, id)?;
            let mut pose = snapshot(e, id)?;
            if weight < 1. {
                let mut base = Stream { animator, root: pose.root, delta, ..Default::default() };
                blend_into(e, &mut base, &[(pose, weight)], false)?;
                pose = base;
            }
            // Input handles belonged to the producing graph and have
            // already been released. They are not pose data.
            pose.inputs.clear();
            pose.entity_inputs.clear();
            Ok(Some(pose))
        })();
        free_stream(e, id)?;
        if let Some(pose) = result? { previous.insert(animator, pose); }
    }
    Ok(())
}

/// Per-frame evaluation of playing graphs.
// Destroyed owners can leave open streams and job bindings behind even
// without an active PlayableGraph. Disabled owners keep their handles.
fn collect_destroyed(e: &Engine) -> R<()> {
    with(e, |s| -> R<()> {
        if !s.animators.is_empty() || !s.streams.is_empty() {
            let w = e.world()?;
            s.animators.retain(|id, _| w.objects.contains_key(id));
            s.streams.retain(|_, stream| w.objects.contains_key(&stream.animator));
        }
        Ok(())
    })?
}

pub(crate) fn frame(e: &Engine, vm: &mut Runtime) -> R<()> {
    collect_destroyed(e)?;
    let delta = e.clock()?.delta;
    evaluate(e, vm, None, delta)
}

// ------------------------------------------------------------ handles

fn handle_index(vm: &Runtime, v: &Value) -> R<usize> {
    let i = get_field(vm, v, "handleIndex")?.as_i32()?;
    usize::try_from(i).map_err(|_| host("The handle is invalid."))
}

fn bound_transform(e: &Engine, vm: &Runtime, stream_id: isize, h: &Value, scene: bool) -> R<i32> {
    let i = if scene { usize::try_from(get_field(vm, h, "transformSceneHandleDefinitionIndex")?.as_i32()?).map_err(|_| host("The handle is invalid."))? } else { handle_index(vm, h)? };
    let animator = stream(e, stream_id, |s| s.animator)?;
    bindings(e, animator, |b| b.transform(scene, i))?.ok_or_else(|| host("The handle is invalid."))
}

fn bound_prop(e: &Engine, vm: &Runtime, stream_id: isize, h: &Value, scene: bool) -> R<PropBind> {
    let i = handle_index(vm, h)?;
    let animator = stream(e, stream_id, |s| s.animator)?;
    bindings(e, animator, |b| b.property(scene, i).cloned())?.ok_or_else(|| host("The handle is invalid."))
}

fn vec3_out(e: &Engine, vm: &mut Runtime, out: &Value, v: Vec3) -> R<()> {
    let value = e.layouts.new_vec3(vm, v)?;
    put(vm, out, value)
}

fn quat_out(e: &Engine, vm: &mut Runtime, out: &Value, q: Quat) -> R<()> {
    let value = e.layouts.make(vm, "UnityEngine.Quaternion", &q.to_array())?;
    put(vm, out, value)
}

fn quat_in(e: &Engine, vm: &mut Runtime, v: &Value) -> R<Quat> {
    let q = e.layouts.read(vm, "UnityEngine.Quaternion", v)?;
    Ok(Quat::from_xyzw(q[0], q[1], q[2], q[3]))
}

fn handle_stream(vm: &mut Runtime, a: &[Value]) -> R<isize> {
    let v = crate::native::math::deref(vm, &a[1])?;
    stream_of(vm, &v)
}

fn new_handle(e: &Engine, vm: &mut Runtime, ns: &str, name: &str, fields: &[(&str, Value)]) -> R<Value> {
    super::super::text::make_struct(e, vm, &format!("{ns}.{name}"), fields)
}

fn transform_handles(vm: &mut Runtime, e: &Shared, ns: &'static str) {
    let ty: &'static str = Box::leak(format!("{ns}.TransformStreamHandle").into_boxed_str());
    on(vm, e, ty, &["ResolveInternal_Injected"], 2, true, |e, vm, a| {
        binding_lifetime::resolve_stream_handle(e, vm, a, true)?;
        Ok(None)
    });
    // Getters: (local?, kind) with kind 0 position, 1 rotation, 2 scale.
    for (name, local, kind) in [
        ("GetPositionInternal_Injected", false, 0u8),
        ("GetRotationInternal_Injected", false, 1),
        ("GetLocalPositionInternal_Injected", true, 0),
        ("GetLocalRotationInternal_Injected", true, 1),
        ("GetLocalScaleInternal_Injected", true, 2),
    ] {
        on(vm, e, ty, &[name], 3, true, move |e, vm, a| {
            let sid = handle_stream(vm, a)?;
            let t = bound_transform(e, vm, sid, &a[0], false)?;
            if local {
                let l = stream(e, sid, |s| local_of(e, s, t))??;
                match kind {
                    0 => vec3_out(e, vm, &a[2], l.position)?,
                    1 => quat_out(e, vm, &a[2], l.rotation)?,
                    _ => vec3_out(e, vm, &a[2], l.scale)?,
                }
            } else {
                let (matrix, r) = stream(e, sid, |s| stream_frame(e, s, t))??;
                let p = matrix.w_axis.truncate();
                if kind == 0 { vec3_out(e, vm, &a[2], p)? } else { quat_out(e, vm, &a[2], r)? }
            }
            Ok(None)
        });
    }
    for (name, local, kind) in [
        ("SetPositionInternal_Injected", false, 0u8),
        ("SetRotationInternal_Injected", false, 1),
        ("SetLocalPositionInternal_Injected", true, 0),
        ("SetLocalRotationInternal_Injected", true, 1),
        ("SetLocalScaleInternal_Injected", true, 2),
    ] {
        on(vm, e, ty, &[name], 3, true, move |e, vm, a| {
            let sid = handle_stream(vm, a)?;
            let t = bound_transform(e, vm, sid, &a[0], false)?;
            let mut l = stream(e, sid, |s| local_of(e, s, t))??;
            match (local, kind) {
                (true, 0) => {
                    l.position = e.layouts.vec3(vm, &a[2])?;
                    l.mask |= 1;
                }
                (true, 1) => {
                    l.rotation = quat_in(e, vm, &a[2])?;
                    l.mask |= 2;
                }
                (true, _) => {
                    l.scale = e.layouts.vec3(vm, &a[2])?;
                    l.mask |= 4;
                }
                (false, 0) => {
                    let point = e.layouts.vec3(vm, &a[2])?;
                    l.position = stream(e, sid, |s| parent_local_point(e, s, t, point))??;
                    l.mask |= 1;
                }
                (false, _) => {
                    let (_, pr, signs) = stream(e, sid, |s| parent_frame(e, s, t))??;
                    l.rotation = World::reflect_rotation(pr.inverse() * quat_in(e, vm, &a[2])?, signs).normalize();
                    l.mask |= 2;
                }
            }
            stream(e, sid, |s| s.trs.insert(t, l))?;
            Ok(None)
        });
    }
    for (name, bit) in [("GetPositionReadMaskInternal_Injected", 1u8), ("GetRotationReadMaskInternal_Injected", 2), ("GetScaleReadMaskInternal_Injected", 4)] {
        on(vm, e, ty, &[name], 2, true, move |e, vm, a| {
            let sid = handle_stream(vm, a)?;
            let t = bound_transform(e, vm, sid, &a[0], false)?;
            Ok(crate::native::math::boolean(stream(e, sid, |s| s.trs.get(&t).is_some_and(|x| x.mask & bit != 0))?))
        });
    }
    on(vm, e, ty, &["GetLocalTRSInternal_Injected"], 5, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        let t = bound_transform(e, vm, sid, &a[0], false)?;
        let l = stream(e, sid, |s| local_of(e, s, t))??;
        vec3_out(e, vm, &a[2], l.position)?;
        quat_out(e, vm, &a[3], l.rotation)?;
        vec3_out(e, vm, &a[4], l.scale)?;
        Ok(None)
    });
    on(vm, e, ty, &["SetLocalTRSInternal_Injected"], 6, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        let t = bound_transform(e, vm, sid, &a[0], false)?;
        let mut l = stream(e, sid, |s| local_of(e, s, t))??;
        let write = writable(l.mask, 7, crate::native::math::bool_arg(&a[5])?);
        if write == 0 { return Ok(None); }
        if write & 1 != 0 { l.position = e.layouts.vec3(vm, &a[2])?; }
        if write & 2 != 0 { l.rotation = quat_in(e, vm, &a[3])?; }
        if write & 4 != 0 { l.scale = e.layouts.vec3(vm, &a[4])?; }
        l.mask |= write;
        stream(e, sid, |st| st.trs.insert(t, l))?;
        Ok(None)
    });
    on(vm, e, ty, &["GetGlobalTRInternal_Injected"], 4, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        let t = bound_transform(e, vm, sid, &a[0], false)?;
        let (matrix, r) = stream(e, sid, |s| stream_frame(e, s, t))??;
        let p = matrix.w_axis.truncate();
        vec3_out(e, vm, &a[2], p)?;
        quat_out(e, vm, &a[3], r)?;
        Ok(None)
    });
    on(vm, e, ty, &["SetGlobalTRInternal_Injected"], 5, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        let t = bound_transform(e, vm, sid, &a[0], false)?;
        let mut l = stream(e, sid, |s| local_of(e, s, t))??;
        let write = writable(l.mask, 3, crate::native::math::bool_arg(&a[4])?);
        if write == 0 { return Ok(None); }
        if write & 1 != 0 {
            let point = e.layouts.vec3(vm, &a[2])?;
            l.position = stream(e, sid, |s| parent_local_point(e, s, t, point))??;
        }
        if write & 2 != 0 {
            let (_, pr, signs) = stream(e, sid, |s| parent_frame(e, s, t))??;
            l.rotation = World::reflect_rotation(pr.inverse() * quat_in(e, vm, &a[3])?, signs).normalize();
        }
        l.mask |= write;
        stream(e, sid, |st| st.trs.insert(t, l))?;
        Ok(None)
    });

    let scene: &'static str = Box::leak(format!("{ns}.TransformSceneHandle").into_boxed_str());
    on(vm, e, scene, &["HasValidTransform_Injected"], 2, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        Ok(crate::native::math::boolean(bound_transform(e, vm, sid, &a[0], true).is_ok_and(|t| e.world().is_ok_and(|w| w.tr(t).is_ok()))))
    });
    for (name, local, kind) in [
        ("GetPositionInternal_Injected", false, 0u8),
        ("GetRotationInternal_Injected", false, 1),
        ("GetLocalPositionInternal_Injected", true, 0),
        ("GetLocalRotationInternal_Injected", true, 1),
        ("GetLocalScaleInternal_Injected", true, 2),
    ] {
        on(vm, e, scene, &[name], 3, true, move |e, vm, a| {
            let sid = handle_stream(vm, a)?;
            let t = bound_transform(e, vm, sid, &a[0], true)?;
            if local {
                let l = scene_local(e, t)?;
                match kind {
                    0 => vec3_out(e, vm, &a[2], l.position)?,
                    1 => quat_out(e, vm, &a[2], l.rotation)?,
                    _ => vec3_out(e, vm, &a[2], l.scale)?,
                }
            } else {
                if kind == 0 {
                    let p = e.world()?.world_position(t)?;
                    vec3_out(e, vm, &a[2], p)?;
                } else {
                    let r = e.world()?.world_rotation(t)?;
                    quat_out(e, vm, &a[2], r)?;
                }
            }
            Ok(None)
        });
    }
    for (name, local) in [("GetLocalToParentMatrixInternal_Injected", true), ("GetLocalToWorldMatrixInternal_Injected", false)] {
        on(vm, e, scene, &[name], 3, true, move |e, vm, a| {
            let sid = handle_stream(vm, a)?;
            let t = bound_transform(e, vm, sid, &a[0], true)?;
            let m = if local {
                let l = scene_local(e, t)?;
                glam::Mat4::from_scale_rotation_translation(l.scale, l.rotation, l.position)
            } else {
                e.world()?.world_matrix(t)?
            };
            e.layouts.put_mat4(vm, &a[2], m)?;
            Ok(None)
        });
        on(vm, e, ty, &[name], 3, true, move |e, vm, a| {
            let sid = handle_stream(vm, a)?;
            let t = bound_transform(e, vm, sid, &a[0], false)?;
            let m = if local {
                let l = stream(e, sid, |s| local_of(e, s, t))??;
                glam::Mat4::from_scale_rotation_translation(l.scale, l.rotation, l.position)
            } else {
                stream(e, sid, |s| stream_world(e, s, t))??
            };
            e.layouts.put_mat4(vm, &a[2], m)?;
            Ok(None)
        });
    }
    on(vm, e, scene, &["GetLocalTRSInternal_Injected"], 5, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        let t = bound_transform(e, vm, sid, &a[0], true)?;
        let l = scene_local(e, t)?;
        vec3_out(e, vm, &a[2], l.position)?;
        quat_out(e, vm, &a[3], l.rotation)?;
        vec3_out(e, vm, &a[4], l.scale)?;
        Ok(None)
    });
    on(vm, e, scene, &["GetGlobalTRInternal_Injected"], 4, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        let t = bound_transform(e, vm, sid, &a[0], true)?;
        let (p, r) = {
            let w = e.world()?;
            (w.world_position(t)?, w.world_rotation(t)?)
        };
        vec3_out(e, vm, &a[2], p)?;
        quat_out(e, vm, &a[3], r)?;
        Ok(None)
    });
}

fn property_handles(vm: &mut Runtime, e: &Shared, ns: &'static str) {
    let ty: &'static str = Box::leak(format!("{ns}.PropertyStreamHandle").into_boxed_str());
    on(vm, e, ty, &["ResolveInternal_Injected"], 2, true, |e, vm, a| {
        binding_lifetime::resolve_stream_handle(e, vm, a, false)?;
        Ok(None)
    });
    fn read(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<f32> {
        let sid = handle_stream(vm, a)?;
        let b = bound_prop(e, vm, sid, &a[0], false)?;
        property_lanes::read(e, vm, sid, &b)
    }
    fn write(e: &Engine, vm: &mut Runtime, a: &[Value], v: f32) -> R<()> {
        let sid = handle_stream(vm, a)?;
        let b = bound_prop(e, vm, sid, &a[0], false)?;
        property_lanes::write(e, sid, &b, v)
    }
    on(vm, e, ty, &["GetFloatInternal_Injected"], 2, true, |e, vm, a| Ok(Some(Value::F32(read(e, vm, a)?))));
    on(vm, e, ty, &["GetIntInternal_Injected"], 2, true, |e, vm, a| Ok(Some(Value::I32(read(e, vm, a)?.round() as i32))));
    on(vm, e, ty, &["GetBoolInternal_Injected"], 2, true, |e, vm, a| Ok(crate::native::math::boolean(read(e, vm, a)? != 0.0)));
    on(vm, e, ty, &["SetFloatInternal_Injected"], 3, true, |e, vm, a| {
        write(e, vm, a, f32_arg(&a[2])?)?;
        Ok(None)
    });
    on(vm, e, ty, &["SetIntInternal_Injected"], 3, true, |e, vm, a| {
        write(e, vm, a, a[2].as_i32()? as f32)?;
        Ok(None)
    });
    on(vm, e, ty, &["SetBoolInternal_Injected"], 3, true, |e, vm, a| {
        write(e, vm, a, f32::from(u8::from(a[2].as_i32()? != 0)))?;
        Ok(None)
    });
    on(vm, e, ty, &["GetReadMaskInternal_Injected"], 2, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        let b = bound_prop(e, vm, sid, &a[0], false)?;
        Ok(crate::native::math::boolean(property_lanes::masked(e, sid, &b)?))
    });

    let scene: &'static str = Box::leak(format!("{ns}.PropertySceneHandle").into_boxed_str());
    on(vm, e, scene, &["ResolveInternal_Injected"], 2, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        let animator = stream(e, sid, |s| s.animator)?;
        let index = handle_index(vm, &a[0])?;
        binding_lifetime::resolve(e, vm, animator, true, Some(index))?;
        Ok(None)
    });
    on(vm, e, scene, &["IsBound_Injected"], 2, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        let valid = bound_prop(e, vm, sid, &a[0], true).ok().and_then(|b| b.resolved)
            .is_some_and(|id| e.world().is_ok_and(|w| w.objects.contains_key(&id)));
        Ok(crate::native::math::boolean(valid))
    });
    on(vm, e, scene, &["HasValidTransform_Injected"], 2, true, |e, vm, a| {
        let sid = handle_stream(vm, a)?;
        Ok(crate::native::math::boolean(bound_prop(e, vm, sid, &a[0], true).is_ok_and(|b| e.world().is_ok_and(|w| w.go(b.go).is_ok()))))
    });
    fn scene_read(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<f32> {
        let sid = handle_stream(vm, a)?;
        let b = bound_prop(e, vm, sid, &a[0], true)?;
        scene_prop(e, vm, &b)
    }
    on(vm, e, scene, &["GetFloatInternal_Injected"], 2, true, |e, vm, a| Ok(Some(Value::F32(scene_read(e, vm, a)?))));
    on(vm, e, scene, &["GetIntInternal_Injected"], 2, true, |e, vm, a| Ok(Some(Value::I32(scene_read(e, vm, a)?.round() as i32))));
    on(vm, e, scene, &["GetBoolInternal_Injected"], 2, true, |e, vm, a| Ok(crate::native::math::boolean(scene_read(e, vm, a)? != 0.0)));

    // Batched reads/writes over native arrays of PropertyStreamHandle
    // (version, handleIndex, valueArrayIndex, bindType: 16 bytes each).
    let util: &'static str = Box::leak(format!("{ns}.AnimationStreamHandleUtility").into_boxed_str());
    for (name, ints, write) in [("ReadStreamFloatsInternal", false, false), ("ReadStreamIntsInternal", true, false), ("WriteStreamFloatsInternal", false, true), ("WriteStreamIntsInternal", true, true)] {
        let arity = if write { 5 } else { 4 };
        on(vm, e, util, &[name], arity, true, move |e, vm, a| {
            let v = crate::native::math::deref(vm, &a[0])?;
            let sid = stream_of(vm, &v)?;
            let (handles, buffer) = (a[1].as_native_int()? as usize, a[2].as_native_int()? as usize);
            let count = a[3].as_i32()?.max(0) as usize;
            let masked = write && crate::native::math::bool_arg(&a[4])?;
            if count == 0 { return Ok(None); }
            let len = count.checked_mul(16).ok_or_else(|| host("property handle count overflow"))?;
            vm.check_owned_guest_range(handles, len)?;
            vm.check_owned_guest_range(buffer, count * 4)?;
            let raw = vm.read_native(handles, len)?;
            let animator = stream(e, sid, |s| s.animator)?;
            let (base, table) = bindings(e, animator, |b| (b.stream_base, b.props.clone()))?;
            for i in 0..count {
                let index = i32::from_le_bytes(raw[i * 16 + 4..i * 16 + 8].try_into().unwrap_or_default());
                let Some(b) = usize::try_from(index).ok().and_then(|k| k.checked_sub(base)).and_then(|k| table.get(k)) else { continue };
                if write {
                    if masked && property_lanes::masked(e, sid, b)? {
                        continue;
                    }
                    let bytes = vm.read_native(buffer + i * 4, 4)?;
                    let x = if ints { i32::from_le_bytes(bytes[..4].try_into().unwrap_or_default()) as f32 } else { f32::from_le_bytes(bytes[..4].try_into().unwrap_or_default()) };
                    property_lanes::write(e, sid, b, x)?;
                } else {
                    let x = property_lanes::read(e, vm, sid, b)?;
                    let bytes = if ints { (x.round() as i32).to_le_bytes() } else { x.to_le_bytes() };
                    vm.write_native(buffer + i * 4, &bytes)?;
                }
            }
            Ok(None)
        });
    }
}

/// Batched scene reads over native arrays of PropertySceneHandle (valid,
/// handleIndex: 8 bytes each), resolved against the stream's scene bindings
/// like the single-handle reads (2019.4 10C450/10C290). Unbound entries
/// leave their buffer slot unchanged.
fn scene_batch(vm: &mut Runtime, e: &Shared, ns: &'static str) {
    let util: &'static str = Box::leak(format!("{ns}.AnimationSceneHandleUtility").into_boxed_str());
    for (name, ints) in [("ReadSceneFloatsInternal", false), ("ReadSceneIntsInternal", true)] {
        on(vm, e, util, &[name], 4, true, move |e, vm, a| {
            let v = crate::native::math::deref(vm, &a[0])?;
            let sid = stream_of(vm, &v)?;
            let (handles, buffer) = (a[1].as_native_int()? as usize, a[2].as_native_int()? as usize);
            let count = a[3].as_i32()?.max(0) as usize;
            if count == 0 { return Ok(None); }
            let len = count.checked_mul(8).ok_or_else(|| host("scene handle count overflow"))?;
            vm.check_owned_guest_range(handles, len)?;
            vm.check_owned_guest_range(buffer, count * 4)?;
            let raw = vm.read_native(handles, len)?;
            let animator = stream(e, sid, |s| s.animator)?;
            let (base, table) = bindings(e, animator, |b| (b.scene_base, b.scene_props.clone()))?;
            for i in 0..count {
                let index = i32::from_le_bytes(raw[i * 8 + 4..i * 8 + 8].try_into().unwrap_or_default());
                let Some(b) = usize::try_from(index).ok().and_then(|k| k.checked_sub(base)).and_then(|k| table.get(k)) else { continue };
                let x = scene_prop(e, vm, b)?;
                let bytes = if ints { (x.round() as i32).to_le_bytes() } else { x.to_le_bytes() };
                vm.write_native(buffer + i * 4, &bytes)?;
            }
            Ok(None)
        });
    }
}

fn stream_api(vm: &mut Runtime, e: &Shared, ns: &'static str) {
    let ty: &'static str = Box::leak(format!("{ns}.AnimationStream").into_boxed_str());
    fn sid(vm: &mut Runtime, a: &[Value]) -> R<isize> {
        let v = crate::native::math::deref(vm, &a[0])?;
        stream_of(vm, &v)
    }
    // Linux 2023.2.22f1 0x100b020 and 6000.7.0f1 0x1bf40c0
    // both test the destination stream input flag / human rig before
    // transferring output motion. No changes to input weights or pose.
    // The motion-copy ABI also gates reads and writes of motion channels.
    // Detect the injected method in the current module, not the build label.
    let has_motion_copy = e.managed_type(vm, ty).is_ok_and(|t|
        vm.find_method(t.assembly, ty, "CopyAnimationStreamMotionInternal_Injected", 2).is_ok()
    );
    let motion_enabled = move |e: &Engine, id: isize| -> R<bool> {
        if !has_motion_copy { return Ok(true); }
        let (animator, human) = stream(e, id, |s| (s.animator, s.human.is_some()))?;
        if !human && props::get_num(e, animator, "m_ApplyRootMotion", 0.)? == 0. {
            report(e, "Root Motion is OFF")?;
            return Ok(false);
        }
        Ok(true)
    };
    // Linux Mono 2020.3.49f1/2021.3.45f2/2022.3.62f3 at
    // 843d70/1094de0/10a4860: only the output motion block transfers.
    // Keep the receiving stream's input time step, channels and pose.
    if has_motion_copy {
        on(vm, e, ty, &["CopyAnimationStreamMotionInternal_Injected"], 2, true, move |e, vm, a| {
            let dst = sid(vm, a)?;
            let src = sid(vm, &a[1..])?;
            if !motion_enabled(e, dst)? {
                return Ok(None);
            }
            let motion = stream(e, src, |s| (s.velocity, s.angular_velocity, s.foot_delta))?;
            stream(e, dst, |s| (s.velocity, s.angular_velocity, s.foot_delta) = motion)?;
            Ok(None)
        });
    }
    on(vm, e, ty, &["GetDeltaTime_Injected"], 1, true, |e, vm, a| {
        let id = sid(vm, a)?;
        Ok(Some(Value::F32(stream(e, id, |s| s.delta)?)))
    });
    on(vm, e, ty, &["GetIsHumanStream_Injected"], 1, true, |e, vm, a| {
        let id = sid(vm, a)?;
        Ok(crate::native::math::boolean(stream(e, id, |s| s.human.is_some())?))
    });
    on(vm, e, ty, &["GetVelocity_Injected"], 2, true, move |e, vm, a| {
        let id = sid(vm, a)?;
        let v = if motion_enabled(e, id)? { stream(e, id, |s| s.velocity)? } else { Vec3::ZERO };
        vec3_out(e, vm, &a[1], v)?;
        Ok(None)
    });
    on(vm, e, ty, &["SetVelocity_Injected"], 2, true, move |e, vm, a| {
        let id = sid(vm, a)?;
        let v = e.layouts.vec3(vm, &a[1])?;
        if motion_enabled(e, id)? { stream(e, id, |s| s.velocity = v)?; }
        Ok(None)
    });
    on(vm, e, ty, &["GetAngularVelocity_Injected"], 2, true, move |e, vm, a| {
        let id = sid(vm, a)?;
        let v = if motion_enabled(e, id)? { stream(e, id, |s| s.angular_velocity)? } else { Vec3::ZERO };
        vec3_out(e, vm, &a[1], v)?;
        Ok(None)
    });
    on(vm, e, ty, &["SetAngularVelocity_Injected"], 2, true, move |e, vm, a| {
        let id = sid(vm, a)?;
        let v = e.layouts.vec3(vm, &a[1])?;
        if motion_enabled(e, id)? { stream(e, id, |s| s.angular_velocity = v)?; }
        Ok(None)
    });
    on(vm, e, ty, &["GetRootMotionPosition_Injected"], 2, true, |e, vm, a| {
        let id = sid(vm, a)?;
        let delta = stream(e, id, |s| s.velocity * s.delta)?;
        vec3_out(e, vm, &a[1], delta)?;
        Ok(None)
    });
    on(vm, e, ty, &["GetRootMotionRotation_Injected"], 2, true, |e, vm, a| {
        let id = sid(vm, a)?;
        let delta = stream(e, id, |s| Quat::from_scaled_axis(s.angular_velocity * s.delta))?;
        quat_out(e, vm, &a[1], delta)?;
        Ok(None)
    });
    on(vm, e, ty, &["GetInputStreamCount_Injected"], 1, true, |e, vm, a| {
        let id = sid(vm, a)?;
        Ok(Some(Value::I32(stream(e, id, |s| s.inputs.len())? as i32)))
    });
    on(vm, e, ty, &["InternalGetInputWeight_Injected"], 2, true, |e, vm, a| {
        let id = sid(vm, a)?;
        let i = a[1].as_i32()?;
        Ok(Some(Value::F32(stream(e, id, |s| usize::try_from(i).ok().and_then(|i| s.inputs.get(i)).map_or(0.0, |x| x.1))?)))
    });
    on(vm, e, ty, &["InternalGetInputStream_Injected"], 3, true, |e, vm, a| {
        let id = sid(vm, a)?;
        let i = a[1].as_i32()?;
        let input = stream(e, id, |s| usize::try_from(i).ok().and_then(|i| s.inputs.get(i)).map(|x| x.0))?;
        let v = match input {
            Some(input) => stream_value(e, vm, input)?,
            None => {
                let ty = e.managed_type(vm, &stream_type(e, vm, "AnimationStream")?)?;
                vm.default_value(&ty)?
            }
        };
        put(vm, &a[2], v)?;
        Ok(None)
    });
    on(vm, e, ty, &["GetHumanStream_Injected"], 2, true, |e, vm, a| {
        let id = sid(vm, a)?;
        let v = new_handle(e, vm, ns, "AnimationHumanStream", &[("stream", Value::NativeInt(id))])?;
        put(vm, &a[1], v)?;
        Ok(None)
    });
    // Scene transforms are read live and written when the stream applies.
    on(vm, e, ty, &["InternalReadSceneTransforms_Injected", "InternalWriteSceneTransforms_Injected"], 1, true, |_, _, _| Ok(None));
}

fn human_api(vm: &mut Runtime, e: &Shared, ns: &'static str) {
    let ty: &'static str = Box::leak(format!("{ns}.AnimationHumanStream").into_boxed_str());
    fn human<T>(e: &Engine, vm: &mut Runtime, a: &[Value], f: impl FnOnce(&mut Human) -> T) -> R<T> {
        let v = crate::native::math::deref(vm, &a[0])?;
        let id = human_of(vm, &v)?;
        stream(e, id, |s| s.human.as_deref_mut().map(f))?.ok_or_else(|| host("Cannot create an AnimationHumanStream for a generic rig."))
    }
    on(vm, e, ty, &["GetHumanScale_Injected"], 1, true, |e, vm, a| {
        let id = human_stream::id(vm, a)?;
        Ok(Some(Value::F32(human_stream::scale(e, id)?)))
    });
    on(vm, e, ty, &["GetFootHeight_Injected"], 2, true, |e, vm, a| {
        let id = human_stream::id(vm, a)?;
        let animator = stream(e, id, |s| s.animator)?;
        let left = a[1].as_i32()? != 0;
        let height = super::runtime_state::foot_height(e, animator, left)?
            .ok_or_else(|| host("AnimationHumanStream requires a humanoid avatar"))?;
        Ok(Some(Value::F32(height)))
    });
    on(vm, e, ty, &["InternalResetToStancePose_Injected"], 1, true, |e, vm, a| {
        human_stream::reset(e, human_stream::id(vm, a)?)?;
        Ok(None)
    });
    on(vm, e, ty, &["InternalSolveIK_Injected"], 1, true, |e, vm, a| {
        limbs::solve(e, human_stream::id(vm, a)?)?;
        Ok(None)
    });
    for (name, global) in [("InternalGetBodyLocalPosition_Injected", false), ("InternalGetBodyPosition_Injected", true)] {
        on(vm, e, ty, &[name], 2, true, move |e, vm, a| {
            let v = human_stream::body(e, human_stream::id(vm, a)?, global)?.0;
            vec3_out(e, vm, &a[1], v)?;
            Ok(None)
        });
    }
    for (name, global) in [("InternalGetBodyLocalRotation_Injected", false), ("InternalGetBodyRotation_Injected", true)] {
        on(vm, e, ty, &[name], 2, true, move |e, vm, a| {
            let v = human_stream::body(e, human_stream::id(vm, a)?, global)?.1;
            quat_out(e, vm, &a[1], v)?;
            Ok(None)
        });
    }
    for (name, global) in [("InternalSetBodyLocalPosition_Injected", false), ("InternalSetBodyPosition_Injected", true)] {
        on(vm, e, ty, &[name], 2, true, move |e, vm, a| {
            let v = e.layouts.vec3(vm, &a[1])?;
            human_stream::set_position(e, human_stream::id(vm, a)?, global, v)?;
            Ok(None)
        });
    }
    for (name, global) in [("InternalSetBodyLocalRotation_Injected", false), ("InternalSetBodyRotation_Injected", true)] {
        on(vm, e, ty, &[name], 2, true, move |e, vm, a| {
            let v = quat_in(e, vm, &a[1])?;
            human_stream::set_rotation(e, human_stream::id(vm, a)?, global, v)?;
            Ok(None)
        });
    }
    fn muscle_key(vm: &mut Runtime, v: &Value) -> R<(i32, i32)> {
        let m = crate::native::math::deref(vm, v)?;
        Ok((get_field(vm, &m, "<humanPartDof>k__BackingField")?.as_i32()?, get_field(vm, &m, "<dof>k__BackingField")?.as_i32()?))
    }
    on(vm, e, ty, &["InternalGetMuscle_Injected"], 2, true, |e, vm, a| {
        let k = muscle_key(vm, &a[1])?;
        let i = human_stream::index(k)?;
        Ok(Some(Value::F32(human_stream::read(e, human_stream::id(vm, a)?, |p| p.muscles[i])?)))
    });
    on(vm, e, ty, &["InternalSetMuscle_Injected"], 3, true, |e, vm, a| {
        let k = muscle_key(vm, &a[1])?;
        let v = f32_arg(&a[2])?;
        let i = human_stream::index(k)?;
        if !v.is_finite() { return Err(host("nonfinite muscle")); }
        human_stream::edit(e, human_stream::id(vm, a)?, |p| p.muscles[i] = v)?;
        Ok(None)
    });
    // Win64 AnimationHumanStream 106C20 / 107310: output motion
    // offsets A0 and D0 use the receiving stream's evaluation interval.
    for (i, name) in ["GetLeftFootVelocity_Injected", "GetRightFootVelocity_Injected"].into_iter().enumerate() {
        on(vm, e, ty, &[name], 2, true, move |e, vm, a| {
            human(e, vm, a, |_| ())?;
            let velocity = stream(e, human_stream::id(vm, a)?, |s| {
                if s.delta == 0. { Vec3::ZERO } else { s.foot_delta[i] / s.delta }
            })?;
            vec3_out(e, vm, &a[1], velocity)?;
            Ok(None)
        });
    }
    let goal = |i: i32| usize::try_from(i).ok().filter(|&i| i < 4).ok_or_else(|| host("invalid AvatarIKGoal"));
    for (name, rotation) in [("InternalGetGoalLocalPosition_Injected", false), ("InternalGetGoalPosition_Injected", false), ("InternalGetGoalPositionFromPose_Injected", false), ("InternalGetGoalLocalRotation_Injected", true), ("InternalGetGoalRotation_Injected", true), ("InternalGetGoalRotationFromPose_Injected", true)] {
        on(vm, e, ty, &[name], 3, true, move |e, vm, a| {
            let i = goal(a[1].as_i32()?)?;
            let id = human_stream::id(vm, a)?;
            let (p, r) = if name.contains("FromPose") {
                limbs::from_pose(e, id, i)?
            } else {
                limbs::get(e, id, i, !name.contains("Local"))?
            };
            if rotation { quat_out(e, vm, &a[2], r)? } else { vec3_out(e, vm, &a[2], p)? }
            Ok(None)
        });
    }
    for (name, rotation) in [("InternalSetGoalLocalPosition_Injected", false), ("InternalSetGoalPosition_Injected", false), ("InternalSetGoalLocalRotation_Injected", true), ("InternalSetGoalRotation_Injected", true)] {
        on(vm, e, ty, &[name], 3, true, move |e, vm, a| {
            let i = goal(a[1].as_i32()?)?;
            let id = human_stream::id(vm, a)?;
            let world = !name.contains("Local");
            if rotation {
                limbs::set(e, id, i, world, None, Some(quat_in(e, vm, &a[2])?))?;
            } else {
                limbs::set(e, id, i, world, Some(e.layouts.vec3(vm, &a[2])?), None)?;
            }
            Ok(None)
        });
    }
    for (name, rotation) in [("InternalSetGoalWeightPosition_Injected", false), ("InternalSetGoalWeightRotation_Injected", true)] {
        on(vm, e, ty, &[name], 3, true, move |e, vm, a| {
            let (i, w) = (goal(a[1].as_i32()?)?, f32_arg(&a[2])?);
            human(e, vm, a, |h| if rotation { h.goals[i].rotation_weight = w } else { h.goals[i].position_weight = w })?;
            Ok(None)
        });
    }
    for (name, rotation) in [("InternalGetGoalWeightPosition_Injected", false), ("InternalGetGoalWeightRotation_Injected", true)] {
        on(vm, e, ty, &[name], 2, true, move |e, vm, a| {
            let i = goal(a[1].as_i32()?)?;
            Ok(Some(Value::F32(human(e, vm, a, |h| if rotation { h.goals[i].rotation_weight } else { h.goals[i].position_weight })?)))
        });
    }
    on(vm, e, ty, &["InternalGetHintPosition_Injected"], 3, true, move |e, vm, a| {
        let i = goal(a[1].as_i32()?)?;
        let p = limbs::hint(e, human_stream::id(vm, a)?, i)?;
        vec3_out(e, vm, &a[2], p)?;
        Ok(None)
    });
    on(vm, e, ty, &["InternalSetHintPosition_Injected"], 3, true, move |e, vm, a| {
        let i = goal(a[1].as_i32()?)?;
        let p = e.layouts.vec3(vm, &a[2])?;
        if !p.is_finite() {return Err(host("nonfinite IK hint"));}
        human(e, vm, a, |h| {h.hints[i].0 = p; h.hint_set[i] = true;})?;
        Ok(None)
    });
    on(vm, e, ty, &["InternalSetHintWeightPosition_Injected"], 3, true, move |e, vm, a| {
        let (i, w) = (goal(a[1].as_i32()?)?, f32_arg(&a[2])?);
        human(e, vm, a, |h| h.hints[i].1 = w)?;
        Ok(None)
    });
    on(vm, e, ty, &["InternalGetHintWeightPosition_Injected"], 2, true, move |e, vm, a| {
        let i = goal(a[1].as_i32()?)?;
        Ok(Some(Value::F32(human(e, vm, a, |h| h.hints[i].1)?)))
    });
    on(vm, e, ty, &["InternalSetLookAtPosition_Injected"], 2, true, |e, vm, a| {
        let p = e.layouts.vec3(vm, &a[1])?;
        human(e, vm, a, |h| h.look_at.0 = p)?;
        Ok(None)
    });
    for (name, k) in [("InternalSetLookAtClampWeight_Injected", 0usize), ("InternalSetLookAtBodyWeight_Injected", 1), ("InternalSetLookAtHeadWeight_Injected", 2), ("InternalSetLookAtEyesWeight_Injected", 3)] {
        on(vm, e, ty, &[name], 2, true, move |e, vm, a| {
            let w = f32_arg(&a[1])?;
            human(e, vm, a, |h| h.look_at.1[k] = w)?;
            Ok(None)
        });
    }
}

fn job_extensions(vm: &mut Runtime, e: &Shared, ns: &'static str) {
    let ty: &'static str = Box::leak(format!("{ns}.AnimatorJobExtensions").into_boxed_str());
    for (name, scene) in [("InternalBindStreamTransform", false), ("InternalBindSceneTransform", true)] {
        on(vm, e, ty, &[name], 3, true, move |e, vm, a| {
            let animator = e.world()?.id(&a[0])?;
            let t = e.world()?.id(&a[1])?;
            let default = if scene { None } else { Some(scene_local(e, t)?) };
            let (version, index) = bindings(e, animator, |b| {
                if let Some(trs) = default { b.defaults.entry(t).or_insert(trs); }
                let list = if scene { &mut b.scene_transforms } else { &mut b.transforms };
                let i = list.iter().position(|&x| x == t).unwrap_or_else(|| {
                    list.push(t);
                    list.len() - 1
                });
                b.handle(scene, i)
            })??;
            let v = if scene {
                new_handle(e, vm, ns, "TransformSceneHandle", &[("valid", Value::I32(version as i32)), ("transformSceneHandleDefinitionIndex", Value::I32(index))])?
            } else {
                new_handle(e, vm, ns, "TransformStreamHandle", &[("m_AnimatorBindingsVersion", Value::I32(version as i32)), ("handleIndex", Value::I32(index)), ("skeletonIndex", Value::I32(-1))])?
            };
            put(vm, &a[2], v)?;
            Ok(None)
        });
    }
    // 2019: (animator, transform, type, property, isObjectReference, out);
    // 2018.2: no isObjectReference.
    let entity_profile = entities::profile(vm, e);
    for (name, scene) in [("InternalBindStreamProperty", false), ("InternalBindSceneProperty", true)] {
        for arity in [6usize, 5] {
            on(vm, e, ty, &[name], arity, true, move |e, vm, a| {
                let animator = e.world()?.id(&a[0])?;
                let go = { let w = e.world()?; w.owner(w.id(&a[1])?)? };
                let (class, script) = class_of(vm, e, &a[2])?;
                let property = crate::native::text(vm, &a[3])?;
                let object = arity == 6 && a[4].as_i32()? != 0;
                let reference = object && entity_profile;
                if object && !reference {
                    report(e, "object-reference stream properties are not animated")?;
                }
                let bind = PropBind { resolved: None, go, class, property, script, reference };
                let (version, index) = bindings(e, animator, |b| {
                    let list = if scene { &mut b.scene_props } else { &mut b.props };
                    let i = list.iter().position(|x| x.key() == bind.key() && x.script == bind.script && x.reference == reference).unwrap_or_else(|| {
                        list.push(bind.clone());
                        list.len() - 1
                    });
                    b.handle(scene, i)
                })??;
                let v = if scene {
                    new_handle(e, vm, ns, "PropertySceneHandle", &[("valid", Value::I32(if reference { 1 } else { version as i32 })), ("handleIndex", Value::I32(index))])?
                } else {
                    new_handle(e, vm, ns, "PropertyStreamHandle", &[("m_AnimatorBindingsVersion", Value::I32(version as i32)), ("handleIndex", Value::I32(index)), ("valueArrayIndex", Value::I32(-1)), ("bindType", Value::I32(if reference { 9 } else { 5 }))])?
                };
                put(vm, &a[arity - 1], v)?;
                Ok(None)
            });
        }
    }
    on(vm, e, ty, &["InternalBindCustomStreamProperty"], 4, true, move |e, vm, a| {
        let animator = e.world()?.id(&a[0])?;
        let go = e.world()?.owner(animator)?;
        let property = crate::native::text(vm, &a[1])?;
        let kind = a[2].as_i32()?;
        let bind = PropBind { resolved: None, go, class: -1, property, script: None, reference: entity_profile && kind == 9 };
        let (version, index) = bindings(e, animator, |b| {
            let i = b.props.iter().position(|x| x.key() == bind.key()).unwrap_or_else(|| {
                b.props.push(bind.clone());
                b.props.len() - 1
            });
            b.handle(false, i)
        })??;
        let v = new_handle(e, vm, ns, "PropertyStreamHandle", &[("m_AnimatorBindingsVersion", Value::I32(version as i32)), ("handleIndex", Value::I32(index)), ("valueArrayIndex", Value::I32(-1)), ("bindType", Value::I32(kind))])?;
        put(vm, &a[3], v)?;
        Ok(None)
    });
    // Open: a stream of the live pose for direct reads/writes; Close
    // writes it back.
    on(vm, e, ty, &["InternalOpenAnimationStream"], 2, true, |e, vm, a| {
        let animator = e.world()?.id(&a[0])?;
        let delta = e.clock()?.delta;
        let id = new_stream(e, animator, delta)?;
        if let Err(err) = stream_value(e, vm, id).and_then(|v| put(vm, &a[1], v)) {
            free_stream(e, id)?;
            return Err(err);
        }
        Ok(crate::native::math::boolean(true))
    });
    on(vm, e, ty, &["InternalCloseAnimationStream"], 2, true, |e, vm, a| {
        let v = crate::native::math::deref(vm, &a[1])?;
        if let Ok(id) = stream_of(vm, &v) {
            let animator = e.world()?.id(&a[0])?;
            if stream(e, id, |s| s.animator)? != animator {
                return Err(host("AnimationStream belongs to another Animator"));
            }
            let result = apply(e, vm, id, 1.0, false);
            free_stream(e, id)?;
            result?;
        }
        let ty = e.managed_type(vm, &stream_type(e, vm, "AnimationStream")?)?;
        let empty = vm.default_value(&ty)?;
        put(vm, &a[1], empty)?;
        Ok(None)
    });
    binding_lifetime::install(vm, e, ty);
    // Scheduled jobs complete before the graph evaluates.
    on(vm, e, ty, &["InternalAddJobDependency_Injected"], 2, true, |e, vm, _| {
        crate::native::bind::jobs::complete_all(e, vm)?;
        Ok(None)
    });
}

/// 2018.2 scene handles also write: transforms and properties change in
/// the scene immediately.
fn scene_writes(vm: &mut Runtime, e: &Shared, ns: &'static str) {
    let ty: &'static str = Box::leak(format!("{ns}.TransformSceneHandle").into_boxed_str());
    for (name, local, kind) in [
        ("SetPositionInternal_Injected", false, 0u8),
        ("SetRotationInternal_Injected", false, 1),
        ("SetLocalPositionInternal_Injected", true, 0),
        ("SetLocalRotationInternal_Injected", true, 1),
        ("SetLocalScaleInternal_Injected", true, 2),
    ] {
        on(vm, e, ty, &[name], 3, true, move |e, vm, a| {
            let sid = handle_stream(vm, a)?;
            let t = bound_transform(e, vm, sid, &a[0], true)?;
            let (p, q) = match kind {
                1 => (Vec3::ZERO, quat_in(e, vm, &a[2])?),
                _ => (e.layouts.vec3(vm, &a[2])?, Quat::IDENTITY),
            };
            let mut w = e.world()?;
            match (local, kind) {
                (true, 0) => w.set_local_position(t, p)?,
                (true, 1) => w.set_local_rotation(t, q)?,
                (true, _) => w.tr_mut(t)?.scale = p,
                (false, 0) => w.set_world_position(t, p)?,
                (false, _) => w.set_world_rotation(t, q)?,
            }
            w.mark_animated(t, 1 << kind);
            Ok(None)
        });
    }
    let prop: &'static str = Box::leak(format!("{ns}.PropertySceneHandle").into_boxed_str());
    for (name, kind) in [("SetFloatInternal_Injected", 0u8), ("SetIntInternal_Injected", 1), ("SetBoolInternal_Injected", 2)] {
        on(vm, e, prop, &[name], 3, true, move |e, vm, a| {
            let sid = handle_stream(vm, a)?;
            let b = bound_prop(e, vm, sid, &a[0], true)?;
            let v = match kind {
                0 => f32_arg(&a[2])?,
                1 => a[2].as_i32()? as f32,
                _ => f32::from(u8::from(a[2].as_i32()? != 0)),
            };
            write_prop(e, vm, &b, v)?;
            Ok(None)
        });
    }
}

/// First muscle of each HumanPartDof (body, head, legs, arms, fingers).
const PART_FIRST: [usize; 16] = [0, 9, 21, 29, 37, 46, 55, 59, 63, 67, 71, 75, 79, 83, 87, 91];

fn muscles(vm: &mut Runtime, e: &Shared, ns: &'static str) {
    let ty: &'static str = Box::leak(format!("{ns}.MuscleHandle").into_boxed_str());
    // Both the experimental and stable ABI enumerate the same humanoid
    // degrees of freedom as HumanTrait, in the order used by HumanStream.
    on(vm, e, ty, &["GetMuscleHandleCount"], 0, true, |_, _, _| {
        Ok(Some(Value::I32(crate::humanoid::MUSCLES as i32)))
    });
    on(vm, e, ty, &["GetMuscleHandles"], 1, true, move |e, vm, a| {
        let array = a[0].as_object()?;
        let n = vm.array_values(&a[0])?.len().min(crate::humanoid::MUSCLES);
        for i in 0..n {
            let part = PART_FIRST.iter().rposition(|&f| f <= i).unwrap_or(0);
            let dof = i - PART_FIRST[part];
            let v = new_handle(e, vm, ns, "MuscleHandle", &[("<humanPartDof>k__BackingField", Value::I32(part as i32)), ("<dof>k__BackingField", Value::I32(dof as i32))])?;
            vm.write_byref(&crysirror_dotnet::clr::value::ManagedByRef::ArrayElement { array, index: i }, v)?;
        }
        Ok(None)
    });
    on(vm, e, ty, &["GetName_Injected"], 1, true, |_, vm, a| {
        let m = crate::native::math::deref(vm, &a[0])?;
        let part = get_field(vm, &m, "<humanPartDof>k__BackingField")?.as_i32()?;
        let dof = get_field(vm, &m, "<dof>k__BackingField")?.as_i32()?;
        let index = human_stream::index((part, dof))?;
        let name = crate::humanoid::muscle_name(index).ok_or_else(|| host("unknown muscle"))?;
        Ok(Some(Value::Object(vm.string(&name)?)))
    });
}

pub(crate) fn install(vm: &mut Runtime, e: &Shared) {
    scene_writes(vm, e, "UnityEngine.Experimental.Animations");
    for ns in NAMESPACES {
        muscles(vm, e, ns);
        transform_handles(vm, e, ns);
        property_handles(vm, e, ns);
        stream_api(vm, e, ns);
        scene_batch(vm, e, ns);
        human_api(vm, e, ns);
        job_extensions(vm, e, ns);
    }
    entities::install(vm, e);
}

#[test]
#[ignore = "requires original Unity Core and Animation modules"]
fn original_playable_clip_updates_scene_transform() -> anyhow::Result<()> {
    use crate::managed::{Fields, Value as F};
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::value::ManagedByRef;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for module in [
        "mscorlib", "netstandard", "UnityEngine.SharedInternalsModule",
        "UnityEngine.ManagedKernelModule", "UnityEngine.ScriptingModule",
        "UnityEngine.CoreModule", "UnityEngine.AnimationModule",
    ] {
        let file = dir.join(format!("{module}.dll"));
        if file.is_file() {
            vm.load_assembly(&std::fs::read(file)?)?;
        }
    }
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let e = session::empty_engine_for_target(&version, [320, 180], Some(24));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Clip", "Clip.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Target", false)?;
    let ty = e.managed_type(&vm, "UnityEngine.Animator")?;
    let animator = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let clip_type = e.managed_type(&vm, "UnityEngine.AnimationClip")?;
    let clip = vm.new_object(&clip_type)?;
    let record = |pairs: Vec<(&str, F)>| {
        F::Struct(Fields(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()))
    };
    let constant = record(vec![("data", F::Floats(vec![11., 22., 33.]))]);
    let curves = record(vec![("m_ConstantClip", constant)]);
    let binding = record(vec![("typeID", F::Int(4)), ("attribute", F::Int(1)), ("path", F::Int(0))]);
    let fields = Fields(vec![
        ("m_MuscleClip".into(), record(vec![("m_StopTime", F::Float(4.)), ("m_Clip", curves)])),
        ("m_ClipBindingConstant".into(), record(vec![("genericBindings", F::Array(vec![binding]))])),
    ]);
    bind::material::new_asset(&e, &mut vm, clip, 74, "Move", fields)?;
    let graph_name = "UnityEngine.Playables.PlayableGraph";
    let graph_ty = e.managed_type(&vm, graph_name)?;
    let graph = vm.invoke_static(graph_ty.assembly, graph_name, "Create", &[])?.unwrap();
    let node = vm.invoke_static(
        clip_type.assembly, "UnityEngine.Animations.AnimationClipPlayable", "Create",
        &[graph.clone(), Value::Object(clip)],
    )?.unwrap();
    let handle = get_field(&vm, &node, "m_Handle")?;
    let id = get_field(&vm, &handle, "m_Handle")?.as_native_int()?;
    let x = PropBind { resolved: None, reference: false, go, class: 4, property: "m_LocalPosition.x".into(), script: None };
    assert_eq!(scene_prop(&e, &mut vm, &x)?, 0.);
    let stream = eval(&e, &mut vm, id, animator, 0.016)?;
    apply(&e, &mut vm, stream, 1., true)?;
    free_stream(&e, stream)?;
    assert_eq!(scene_prop(&e, &mut vm, &x)?, 11.);
    let t = e.world()?.transform_of(go)?;
    assert_eq!(e.world()?.local_position(t)?, Vec3::new(11., 22., 33.));
    // A fade after a full-weight sample still starts at the pose bound
    // before the first write. Repeated evaluation must not move it again.
    for _ in 0..2 {
        let sid = eval(&e, &mut vm, id, animator, 0.016)?;
        apply(&e, &mut vm, sid, 0.25, true)?;
        free_stream(&e, sid)?;
        assert_eq!(e.world()?.local_position(t)?, Vec3::new(2.75, 5.5, 8.25));
    }
    e.world()?.write_local_position(t, Vec3::ONE)?;
    refresh_bound_pose(&e, animator)?;
    let sid = eval(&e, &mut vm, id, animator, 0.016)?;
    apply(&e, &mut vm, sid, 0.5, true)?;
    free_stream(&e, sid)?;
    assert_eq!(e.world()?.local_position(t)?, Vec3::new(6., 11.5, 17.));
    let sid = eval(&e, &mut vm, id, animator, 0.016)?;
    assert!(property_lanes::masked(&e, sid, &x)?);
    assert_eq!(property_lanes::read(&e, &mut vm, sid, &x)?, 11.);
    property_lanes::write(&e, sid, &x, -4.)?;
    assert_eq!(snapshot(&e, sid)?.trs[&t].position, Vec3::new(-4., 22., 33.));
    assert_eq!(scene_prop(&e, &mut vm, &x)?, 6.);
    apply(&e, &mut vm, sid, 1., false)?;
    free_stream(&e, sid)?;
    assert_eq!(e.world()?.local_position(t)?, Vec3::new(-4., 22., 33.));
    write_prop(&e, &mut vm, &x, 9.)?;
    assert_eq!(e.world()?.local_position(t)?, Vec3::new(9., 22., 33.));
    let boxed = vm.box_value(graph, &graph_ty)?.as_object()?;
    let destroy = vm.find_method(graph_ty.assembly, graph_name, "Destroy", 0)?;
    vm.invoke(destroy, &[Value::ByRef(ManagedByRef::Boxed(boxed))])?;
    Ok(())
}

#[cfg(test)]
mod motion_tests;

#[cfg(test)]
mod foot_tests;

#[cfg(test)]
pub(crate) use motion_tests::verify_controller_input;

#[test]
#[ignore = "installed UnityEngine.CoreModule"]
fn installed_signed_hierarchy_matches_player_rotation_and_scale() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
    bind::install(&mut vm, &e);
    let outer = bind::core::create_game_object(&e, &mut vm, None, "Outer", false)?;
    let root = bind::core::create_game_object(&e, &mut vm, None, "Root", false)?;
    let child = bind::core::create_game_object(&e, &mut vm, None, "Child", false)?;
    let (a, b, c) = {
        let mut w = e.world()?;
        let (a, b, c) = (w.transform_of(outer)?, w.transform_of(root)?, w.transform_of(child)?);
        w.set_parent(b, Some(a), false)?;
        w.set_parent(c, Some(b), false)?;
        w.tr_mut(c)?.scale = Vec3::new(1., 2., 3.);
        (a, b, c)
    };
    let mut stream = Stream { root, ..Default::default() };
    // Diagonals measured at 0, 45 and 90 degrees. Win64 2019.4.9f1,
    // 2020.3.33f1 and Linux x64 6000.7.0f1 agree on all 15 cases.
    for (scale, expected, sign) in [
        ([2.,3.,4.], [[2.,6.,12.], [2.5,5.,12.], [3.,4.,12.]], 1.),
        ([-2.,3.,4.], [[-2.,6.,12.], [-2.5,5.,12.], [-3.,4.,12.]], -1.),
        ([2.,-3.,4.], [[2.,-6.,12.], [2.5,-5.,12.], [3.,-4.,12.]], -1.),
        ([-2.,-3.,4.], [[-2.,-6.,12.], [-2.5,-5.,12.], [-3.,-4.,12.]], 1.),
        ([0.,3.,-4.], [[0.,6.,-12.], [1.5,3.,-12.], [3.,0.,-12.]], 1.),
    ] {
        e.world()?.tr_mut(b)?.scale = Vec3::from_array(scale);
        for (angle, row) in [0f32, 45., 90.].into_iter().zip(expected) {
            let theta = angle.to_radians();
            let expected_q = Quat::from_rotation_z(theta * sign);
            {
                let mut w = e.world()?;
                w.set_local_rotation(c, Quat::from_rotation_z(theta))?;
                let value = w.lossy_scale(c)?;
                assert!(value.abs_diff_eq(Vec3::from_array(row), 5e-6), "{value:?} {row:?}");
                assert!(w.world_rotation(c)?.abs_diff_eq(expected_q, 2e-6));
            }
            let (_, q) = stream_frame(&e, &stream, c)?;
            assert!(q.abs_diff_eq(expected_q, 2e-6));
        }
    }
    // Distinguish the signs above the animator from an animated scale
    // override. Both must participate, with neither leaking to the scene.
    {
        let mut w = e.world()?;
        w.tr_mut(a)?.scale = Vec3::new(-1., 1., 1.);
        w.set_local_rotation(a, Quat::from_rotation_x(0.71))?;
        w.tr_mut(b)?.scale = Vec3::new(1., -1., 1.);
        w.set_local_rotation(b, Quat::from_rotation_y(0.28))?;
        let desired = Quat::from_rotation_z(-0.35) * Quat::from_rotation_x(0.9);
        w.set_world_rotation(c, desired)?;
        assert!(w.world_rotation(c)?.abs_diff_eq(desired, 2e-6));
    }
    let mut sampled = scene_local(&e, b)?;
    sampled.scale = Vec3::ONE;
    stream.trs.insert(b, sampled);
    let (_, q) = stream_frame(&e, &stream, c)?;
    let mut w = e.world()?;
    assert!(!q.abs_diff_eq(w.world_rotation(c)?, 1e-3));
    w.tr_mut(b)?.scale = sampled.scale;
    assert!(q.abs_diff_eq(w.world_rotation(c)?, 2e-6));
    // Parent above the animator is live. Under it the job has overridden
    // one scale axis to zero; the other two axes still round-trip.
    let mut collapsed = sampled;
    collapsed.scale = Vec3::new(0., -2., 4.);
    collapsed.position = Vec3::new(2., 3., 4.);
    stream.trs.insert(b, collapsed);
    let local = Vec3::new(7., 8., 9.);
    let point = w.world_matrix(a)?.transform_point3(collapsed.position +
        collapsed.rotation * (collapsed.scale * local));
    drop(w);
    let restored = parent_local_point(&e, &stream, c, point)?;
    assert!(restored.abs_diff_eq(Vec3::new(0., 8., 9.), 1e-5), "{restored:?}");
    Ok(())
}
