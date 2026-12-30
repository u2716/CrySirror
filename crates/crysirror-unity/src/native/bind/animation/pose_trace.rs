// SPDX-License-Identifier: MPL-2.0
//! CRYSIRROR_UNITY_POSE_FRAME=N traces one simulation frame to stderr.
//! Observe the existing controller and live hierarchy only. Never prepare
//! a controller, resolve a new asset, evaluate a graph or invoke guest code.
//! The first row for a transform is absolute. Later rows replace it at the
//! indicated sequence number, including repeated edits by different scripts.
use super::{Engine, Instance, Kind, PPtr, Runtime, Source, crc32, loader, props, root_motion};
use crate::animator::Binding;
use crate::native::{bind::renderer::CLASS_SKINNED_MESH_RENDERER, world::World};
use glam::{Quat, Vec3};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Arguments,
    fmt::Write as _,
    io::Write as _,
    sync::OnceLock,
};

thread_local! {
    static CURRENT: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

#[derive(PartialEq)]
struct Pose {
    parent: Option<i32>,
    local: (Vec3, Quat, Vec3),
    world: (Vec3, Quat, Vec3),
}

struct Trace {
    engine: usize,
    frame: i32,
    seq: u64,
    hierarchy: Option<(u64, u64)>,
    watched: BTreeSet<i32>,
    prior: HashMap<i32, (u64, Pose)>,
}

pub(crate) struct Scope(Option<Trace>);

impl Drop for Scope {
    fn drop(&mut self) {
        CURRENT.with(|c| c.replace(self.0.take()));
    }
}

pub(crate) fn begin(e: &Engine) -> Option<Scope> {
    static FRAME: OnceLock<Option<i32>> = OnceLock::new();
    let frame = (*FRAME.get_or_init(|| {
        std::env::var("CRYSIRROR_UNITY_POSE_FRAME").ok()?.parse().ok()
    }))?;
    if e.clock().ok()?.frame != frame {
        return None;
    }
    let trace = Trace {
        engine: std::ptr::from_ref(e) as usize,
        frame,
        seq: 0,
        hierarchy: None,
        watched: BTreeSet::new(),
        prior: HashMap::new(),
    };
    let scope = Scope(CURRENT.with(|c| c.replace(Some(trace))));
    stage(e, "frame_begin", 0);
    Some(scope)
}

pub(crate) fn active() -> bool {
    CURRENT.with(|c| c.borrow().is_some())
}

fn record(e: &Engine, f: impl FnOnce(&mut Trace, &mut String)) {
    CURRENT.with(|cell| {
        let mut current = cell.borrow_mut();
        let Some(t) = current.as_mut() else { return };
        if t.engine != std::ptr::from_ref(e) as usize { return; }
        t.seq += 1;
        let mut lines = String::new();
        f(t, &mut lines);
        if !lines.is_empty() {
            let _ = std::io::stderr().lock().write_all(lines.as_bytes());
        }
    })
}

fn watch(w: &World, nodes: &mut BTreeSet<i32>, mut tr: i32) {
    while nodes.insert(tr) {
        let Some(parent) = w.tr(tr).ok().and_then(|t| t.parent) else { break };
        tr = parent;
    }
}

impl Trace {
    fn bindings(&mut self, e: &Engine, w: &World, lines: &mut String) {
        let (frame, seq) = (self.frame, self.seq);
        // PPtr resolution via loader::load_pptr can create objects and run
        // scripts. Only reference existing instances, even for external files.
        let (Ok(loaded), Ok(files)) = (e.loaded.try_lock(), e.files.try_lock()) else {
            let _ = writeln!(lines, "UnityPose frame={frame} seq={seq} bindings=busy");
            return;
        };
        let resolve = |origin: Option<usize>, p: PPtr| -> Option<i32> {
            if p.is_null() { return None; }
            if p.file_id == props::INSTANCE_FILE {
                return i32::try_from(p.path_id).ok();
            }
            let file = origin?;
            if p.file_id == 0 {
                return loaded.get(&Source { file, path_id: p.path_id }).copied();
            }
            loaded.iter().find_map(|(&src, &id)| files.references_loaded(file, p, src).then_some(id))
        };
        self.watched.clear();
        for &id in &w.order {
            let Some(o) = w.objects.get(&id) else { continue };
            if !matches!(o.class, 95 | CLASS_SKINNED_MESH_RENDERER) { continue; }
            let Kind::Component(c) = &o.kind else { continue };
            if !w.go(c.go).is_ok_and(|g| g.scene != loader::ASSET_SCENE)
                || !w.active_in_hierarchy(c.go) { continue; }
            let Ok(tr) = w.transform_of(c.go) else { continue };
            watch(w, &mut self.watched, tr);
            if o.class == 95 {
                let avatar = c.fields.pptr("m_Avatar").unwrap_or_default();
                let live = resolve(c.file, avatar);
                let human = live.and_then(|i| match &w.objects.get(&i)?.kind {
                    Kind::Asset(a) => a.fields.as_ref().map(super::runtime_state::is_human),
                    _ => None,
                });
                let _ = writeln!(lines, "UnityPose frame={frame} seq={seq} animator={id} go={} tr={tr} enabled={} file={:?} avatar={avatar:?} live={live:?} human={human:?} controller={:?} apply_root={} mode={} speed={}",
                    c.go, c.enabled, c.file, c.fields.pptr("m_Controller"),
                    c.fields.bool("m_ApplyRootMotion").unwrap_or(false),
                    c.fields.int("m_UpdateMode").unwrap_or(0), c.fields.float("m_Speed").unwrap_or(1.));
                continue;
            }
            let root = c.fields.pptr("m_RootBone").and_then(|p| resolve(c.file, p));
            if let Some(i) = root { watch(w, &mut self.watched, i); }
            let bones = c.fields.array("m_Bones").unwrap_or_default();
            let _ = write!(lines, "UnityPose frame={frame} seq={seq} renderer={id} go={} tr={tr} enabled={} root={root:?} bones=", c.go, c.enabled);
            for b in bones {
                if let crate::managed::Value::PPtr(p) = b
                    && let Some(i) = resolve(c.file, *p)
                {
                    watch(w, &mut self.watched, i);
                    let _ = write!(lines, "{i},");
                } else {
                    lines.push_str("?,");
                }
            }
            lines.push('\n');
        }
        self.hierarchy = Some(w.hierarchy_revision());
    }

    fn capture(
        &mut self, e: &Engine, phase: &str, id: i32, script: Option<&Runtime>,
        detail: Option<Arguments<'_>>, lines: &mut String,
    ) {
        let (frame, seq) = (self.frame, self.seq);
        let Ok(w) = e.world.try_lock() else {
            let _ = writeln!(lines, "UnityPose frame={frame} seq={seq} phase={phase} id={id} world=busy");
            return;
        };
        if self.hierarchy != Some(w.hierarchy_revision())
            || matches!(phase, "before_late" | "frame_end")
        {
            self.bindings(e, &w, lines);
        }
        let mut changed = 0;
        for &tr in &self.watched {
            let Ok(o) = w.obj(tr) else { continue };
            if self.prior.get(&tr).is_some_and(|(rev, _)| *rev == o.rev) { continue; }
            let Kind::Transform(t) = &o.kind else { continue };
            let (Ok(p), Ok(wp), Ok(wq), Ok(ws)) = (
                w.local_position(tr), w.world_position(tr), w.world_rotation(tr), w.lossy_scale(tr)
            ) else { continue };
            let pose = Pose { parent: t.parent, local: (p, t.rotation, t.scale), world: (wp, wq, ws) };
            let previous = self.prior.get(&tr).map(|(_, prev)| prev);
            if previous != Some(&pose) {
                changed += 1;
                let local_change = previous.is_none_or(|prev| prev.local != pose.local || prev.parent != t.parent);
                let hash = w.obj(t.go).map_or(0, |go| crc32(&go.name));
                let _ = writeln!(lines, "UnityPose frame={frame} seq={seq} phase={phase} id={id} tr={tr} go={} hash={hash} parent={:?} local_change={local_change} local={:?} world={:?}",
                    t.go, t.parent, pose.local, pose.world);
            }
            self.prior.insert(tr, (o.rev, pose));
        }
        if (script.is_none() && detail.is_none()) || changed != 0 {
            let _ = write!(lines, "UnityPose frame={frame} seq={seq} phase={phase} id={id} changed={changed} tracked={}", self.watched.len());
            if let Some(vm) = script && let Ok(o) = w.obj(id) {
                let _ = write!(lines, " script={:?} owner={:?}", vm.type_name(&o.ty).ok(), w.owner(id).ok());
            }
            if let Some(detail) = detail {
                let _ = write!(lines, " {detail}");
            }
            lines.push('\n');
        }
    }
}

pub(crate) fn stage(e: &Engine, phase: &str, id: i32) {
    record(e, |t, lines| t.capture(e, phase, id, None, None, lines));
}

pub(crate) fn callback(e: &Engine, vm: &Runtime, phase: &str, id: i32) {
    record(e, |t, lines| t.capture(e, phase, id, Some(vm), None, lines));
}

pub(crate) fn player_step(e: &Engine, index: usize, group: &str, name: &str, delegate: bool) {
    record(e, |t, lines| t.capture(e, "PlayerLoop", 0, None,
        Some(format_args!("index={index} group={group:?} system={name:?} delegate={delegate}")), lines));
}

// Usable while the animation or world lock is held. Call only on data that
// the real sampling path already obtained. Do not resolve more slots here.
pub(super) fn rig(e: &Engine, detail: Arguments<'_>) {
    record(e, |t, lines| {
        let _ = writeln!(lines, "UnityPose frame={} seq={} phase=rig {detail}", t.frame, t.seq);
    });
}

// Use the motion-chain mask convention for all three stages: source clip
// bindings, pre-retarget sample, and actual writes. Bits 0..2 = translation,
// 3..6 = quaternion and 7..9 = scale. Missing channels have no numeric value.
fn lane(binding: &Binding, channel: usize) -> Option<usize> {
    if binding.class_id != 4 {
        return None;
    }
    match (binding.attribute, channel) {
        (1, 0..=2) => Some(channel),
        (2, 0..=3) => Some(3 + channel),
        (3, 0..=2) => Some(7 + channel),
        _ => None,
    }
}

pub(super) fn applied(e: &Engine, go: i32, tr: i32, path: u32, group: &[(Binding, usize, f32)]) {
    record(e, |t, lines| {
        let mut mask = 0u16;
        let mut writes = Vec::with_capacity(group.len());
        for (b, k, v) in group {
            if let Some(slot) = lane(b, *k) {
                mask |= 1 << slot;
                writes.push((slot, *v));
            }
        }
        let _ = writeln!(lines, "UnityPose frame={} seq={} phase=applied go={go} tr={tr} path={path} mask={mask:#05x} writes={writes:?}", t.frame, t.seq);
    });
}

pub(super) fn sample(
    e: &Engine, id: i32, go: i32, instance: &Instance, elapsed: f32,
    values: &[(crate::animator::Binding, usize, f32)], step: &root_motion::Step,
) {
    record(e, |t, lines| {
        let (frame, seq) = (t.frame, t.seq);
        let m = &instance.motion;
        let body: Vec<_> = values.iter().filter_map(|(b, k, x)| {
            (b.class_id == 95 && b.custom == 8 && b.path == 0 && (7..14).contains(&b.attribute))
                .then_some((b.attribute, *k, *x))
        }).collect();
        let _ = writeln!(lines, "UnityPose frame={frame} seq={seq} phase=sample animator={id} go={go} controller={:?} override={:?} elapsed={elapsed} body={body:?} step={step:?}",
            instance.source, instance.override_version);
        let mut paths = BTreeMap::new();
        for (b, k, v) in values {
            if let Some(slot) = lane(b, *k) {
                let (mask, lanes) = paths.entry(b.path).or_insert_with(|| (0u16, Vec::new()));
                *mask |= 1 << slot;
                lanes.push((slot, *v));
            }
        }
        for (path, (mask, lanes)) in paths {
            let _ = writeln!(lines, "UnityPose frame={frame} seq={seq} phase=pre_retarget animator={id} path={path} mask={mask:#05x} lanes={lanes:?}");
        }
        let mut reported = BTreeSet::new();
        for (layer, info) in m.layers.iter().enumerate() {
            let weight = instance.mixer.weights.get(layer).copied().unwrap_or(0.);
            if layer != 0 && weight <= 0. { continue; }
            let p = &instance.playback;
            for (index, cursor) in p.visits(layer).into_iter().enumerate() {
                let Some(cursor) = cursor else { continue };
                let Some(state) = m.controller.layers.get(layer).and_then(|l| l.states.get(cursor.state)) else { continue };
                let mut clips = Vec::new();
                if let Some(slot) = state.clip {
                    m.clip_weights(slot, &instance.params, 1., &mut clips);
                }
                let _ = write!(lines, "UnityPose frame={frame} seq={seq} animator={id} layer={layer} weight={weight} pass={} cursor={} state={} hash={} time={} entry={} fade={:?} foot_ik={} clips=",
                    info.ik_pass, ["current", "interrupted", "next"][index], cursor.state, state.full_path_id,
                    cursor.time, cursor.entry, p.fade(layer), info.foot_ik(cursor.state));
                for &(slot, factor) in &clips {
                    let asset = m.clip_assets.get(slot).copied().flatten();
                    if let Some(Some(c)) = m.clips.get(slot) {
                        let _ = write!(lines, "({slot},{asset:?},crc={},duration={},leaf_weight={factor})", crc32(&c.name), c.duration());
                    }
                }
                lines.push('\n');
                for (slot, _) in clips {
                    if !reported.insert(slot) { continue; }
                    let Some(Some(c)) = m.clips.get(slot) else { continue };
                    let mut masks = BTreeMap::<u32, u16>::new();
                    for b in &c.bindings {
                        for k in 0..b.curves.min(4) {
                            if let Some(i) = lane(b, k) {
                                *masks.entry(b.path).or_default() |= 1 << i;
                            }
                        }
                    }
                    let _ = writeln!(lines, "UnityPose frame={frame} seq={seq} phase=clip animator={id} slot={slot} bake_height={} root_position={:?} path_masks={masks:?}",
                        c.bake_height, c.root_position);
                }
            }
        }
    });
}
