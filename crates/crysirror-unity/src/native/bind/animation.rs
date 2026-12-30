// SPDX-License-Identifier: MPL-2.0
//! Bind an Animator to its own controller, clips and target hierarchy.
//! Controller parameters and Humanoid retargeting are separate capabilities.
mod blend;
mod clip_batch;
mod sampled;
pub(crate) use sampled::Samples;
mod avatar;
mod human_pose;
mod clips;
mod constraints;
pub(crate) mod pose_trace;

pub(crate) fn constraints_frame(e: &Engine, vm: &mut Runtime) -> R<()> {
    pose_trace::stage(e, "before_constraints", 0);
    constraints::evaluate(e, vm)?;
    pose_trace::stage(e, "after_constraints", 0);
    Ok(())
}
mod human_trait;
mod director;
pub(super) mod disable;
mod info;
mod commands_mono;
mod evaluation_mono;
pub(super) fn install_modern_queries(vm: &mut Runtime, e: &Shared, spans: Option<super::binding_spans::Allocator>) {
    if let Some(allocator) = &spans {
        legacy::install_event_info(vm, e, allocator.clone());
    }
    info::install_modern_queries(vm, e, spans);
}
mod layers;
mod legacy;
pub(super) use legacy::play_clip;
mod native_event;
mod overrides;
mod parameters;
mod pose;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use pose::verify_raycast_target;
mod runtime_state;
mod root_match;
mod offset;
mod root_motion;
mod slots;
pub(crate) use slots::{ObjectTable, generic::BoundProperties};
/// Resolved bindings by animated root GameObject.
pub(crate) type BoundRoots = HashMap<i32, slots::Bound>;
pub(crate) mod stream;

use super::{on, props};
use crate::PPtr;
use crate::animator::{Clip, Controller, Playback, crc32};
use crate::native::{
    Engine, R, Shared, anyhow_err, assets::Source, host, loader, math::f32_arg, text, world::Kind,
};
use crysirror_dotnet::clr::{Runtime, Value};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Animators {
    legacy: legacy::Registry,
    constraints: constraints::Registry,
    poses: HashMap<isize, Arc<human_pose::Handler>>,
    poses_2017: HashMap<isize, human_pose::lifetime2017::Resources>,
    next_pose: isize,
    overrides: HashMap<overrides::Asset, overrides::Config>,
    instances: HashMap<i32, Instance>,
    // Also used by graph outputs without a RuntimeAnimatorController.
    root_outputs: HashMap<i32, root_motion::Output>,
    // Evaluated world pose while a script owns root motion.
    root_targets: HashMap<i32, (glam::Vec3, glam::Quat)>,
    clip_rigs: HashMap<i32, human_pose::lifetime2017::CachedRig>,
    directors: HashMap<i32, director::play::Player>,
    enabled_directors: std::collections::HashSet<i32>,
    controllers: HashMap<Source, Result<Arc<Motion>, String>>,
    reported: HashMap<i32, Source>,
    reported_curves: std::collections::HashSet<clips::AnimatorCurve>,
    extras: HashMap<i32, runtime_state::Extras>,
    behaviours: runtime_state::callbacks::Registry,
}

struct Motion {
    controller: Controller,
    defaults: blend::Values,
    // Float curves are scoped to the states and blend trees of each layer.
    curve_parameters: Vec<Vec<crate::animator::Binding>>,
    parameters: parameters::Table,
    trees: Vec<blend::Tree>,
    layers: Vec<info::LayerData>,
    clips: Vec<Option<Clip>>,
    trajectories: Vec<Option<root_motion::Track>>,
    clip_assets: Vec<Option<overrides::Asset>>,
    /// MonoScript identities belong to the clip's serialized file.
    script_types: Vec<String>,
    /// All instances sharing this motion use one immutable binding order.
    channels: std::sync::OnceLock<layers::Channels>,
}
struct Instance {
    source: Source,
    override_version: Option<(overrides::Asset, u64)>,
    // Animator.SetTarget is controller state, separate from OnAnimatorMove.
    root_query: Option<root_motion::RootQuery>,
    motion: Arc<Motion>,
    playback: Playback,
    params: blend::Values,
    scalars: parameters::Scalars,
    mixer: layers::Mixer,
    pending_play: std::collections::BTreeMap<usize, commands_mono::Pending>,
}

impl Instance {
    fn change_state(&mut self, change: crate::animator::StateChange) -> R<bool> {
        let motion = &self.motion;
        self.playback.change_state_sampled(
            &motion.controller,
            &|i| motion.length(i, &self.params),
            change,
            Some(&|layer, state, slot, time| {
                let mut pose = motion.pose(slot, time, &self.params, layer);
                if layer == 0 {
                    self.mixer.write_defaults(motion, state, &mut pose);
                }
                pose
            }),
        ).map_err(anyhow_err)
    }
}

impl Engine {
    fn animators(&self) -> R<std::sync::MutexGuard<'_, Animators>> {
        super::super::lock(&self.animators, "animators")
    }
}

fn resolve(files: &mut crate::native::assets::Files, file: usize, ptr: PPtr) -> R<Option<Source>> {
    if ptr.is_null() {
        return Ok(None);
    }
    let target = files.resolve(file, ptr.file_id).map_err(anyhow_err)?;
    Ok(target.map(|file| Source {
        file,
        path_id: ptr.path_id,
    }))
}

/// Runtime-created and legacy clips keep their original curve arrays.
/// Serialized Mecanim clips only need expanded fields for descriptor queries;
/// sampling already decodes directly from the CAB, even after Unload(false).
fn clip_fields(e: &Engine, id: i32) -> R<(crate::managed::Fields, Option<usize>)> {
    let (mut fields, file) = props::component_fields(e, id)?;
    if file.is_some() && fields.bool("m_Legacy") == Some(false)
        && fields.get("m_ClipBindingConstant").is_none()
        && fields.fields("m_MuscleClip").is_some_and(|m| m.get("m_Clip").is_none())
    {
        let source = match &e.world()?.obj(id)?.kind {
            Kind::Asset(a) => a.source,
            _ => None,
        };
        if let Some(src) = source {
            e.files()?.restore_clip_payload(src, &mut fields).map_err(anyhow_err)?;
        }
    }
    Ok((fields, file))
}

fn read_clip(
    files: &mut crate::native::assets::Files,
    src: Source,
    script_slots: &mut HashMap<Source, usize>,
    script_types: &mut Vec<String>,
) -> R<Clip> {
    let clip = clip_batch::decode(files, src).map_err(anyhow_err)?;
    bind_clip(files, src, clip, script_slots, script_types)
}

fn bind_clip(
    files: &mut crate::native::assets::Files,
    src: Source,
    mut clip: Clip,
    script_slots: &mut HashMap<Source, usize>,
    script_types: &mut Vec<String>,
) -> R<Clip> {
    slots::intern(files, Some(src.file), &mut clip);
    for b in &mut clip.bindings {
        if b.script.is_null() {
            continue;
        }
        let script = resolve(files, src.file, b.script)?
            .ok_or_else(|| host("unresolved animation MonoScript"))?;
        let slot = match script_slots.get(&script) {
            Some(&slot) => slot,
            None => {
                let fields = files.decode(script).map_err(anyhow_err)?;
                let class = fields
                    .string("m_ClassName")
                    .ok_or_else(|| host("animation binding without MonoScript class"))?;
                let ns = fields.string("m_Namespace").unwrap_or_default();
                let full = if ns.is_empty() {
                    class.to_owned()
                } else {
                    format!("{ns}.{class}")
                };
                let slot = script_types.len();
                script_types.push(full);
                script_slots.insert(script, slot);
                slot
            }
        };
        // Canonicalize file-local script references before clip poses blend.
        b.script = PPtr {
            file_id: 0,
            path_id: (slot + 1) as i64,
        };
    }
    Ok(clip)
}

fn read_motion(
    e: &Engine,
    source: Source,
    replacements: &HashMap<overrides::Asset, overrides::Asset>,
) -> R<Motion> {
    let mut files = e.files()?;
    let fields = files.decode(source).map_err(anyhow_err)?;
    let mut controller = Controller::decode(&fields).map_err(anyhow_err)?;
    let mut clips = Vec::new();
    let mut clip_assets = Vec::new();
    let mut script_slots = HashMap::new();
    let mut script_types = Vec::new();
    for &ptr in &controller.clips {
        let asset = resolve(&mut files, source.file, ptr)?.map(|src| {
            let original = overrides::Asset::File(src);
            replacements.get(&original).copied().unwrap_or(original)
        });
        clip_assets.push(asset);
    }
    while clips.len() < clip_assets.len() {
        let pending = &clip_assets[clips.len()..];
        match pending[0] {
            None => clips.push(None),
            Some(overrides::Asset::File(_)) => {
                for (src, clip) in clip_batch::prefix(&files, pending) {
                    let clip = bind_clip(&mut files, src, clip.map_err(anyhow_err)?, &mut script_slots, &mut script_types)?;
                    clips.push(Some(clip));
                }
            }
            Some(overrides::Asset::Live(id)) => {
                let (f, _) = props::component_fields(e, id)?;
                let mut clip = Clip::decode(&f).map_err(anyhow_err)?;
                slots::intern(&mut files, None, &mut clip);
                if clip.bindings.iter().any(|b| !b.script.is_null()) {
                    return Err(host("runtime clip requires live script bindings"));
                }
                clips.push(Some(clip));
            }
        }
    }
    let (defaults, trees) = blend::decode(&fields, &mut controller)?;
    let parameters = parameters::Table::decode(&fields, &controller, &defaults)?;
    let layers = info::layers(&fields, &controller)?;
    let mut motion = Motion {
        channels: Default::default(),
        curve_parameters: Vec::new(),
        controller,
        defaults,
        parameters,
        trees,
        layers,
        trajectories: clips.iter().map(|clip| clip.as_ref().and_then(root_motion::Track::read)).collect(),
        clips,
        clip_assets,
        script_types,
    };
    motion.curve_parameters = motion.parameter_channels();
    drop(files);
    e.animators()?.behaviours.register(source, &fields);
    Ok(motion)
}

/// AnimatorControllerPlayable instances: playable handle -> (subject id,
/// controller). Subject ids sit far below world ids so the Animator
/// bindings can key controller state by them.
#[derive(Default)]
struct ControllerPlayables {
    by_handle: HashMap<isize, i32>,
    controllers: HashMap<i32, Option<overrides::Asset>>,
    next: i32,
}

fn controller_playables() -> R<std::sync::MutexGuard<'static, ControllerPlayables>> {
    static P: std::sync::OnceLock<std::sync::Mutex<ControllerPlayables>> = std::sync::OnceLock::new();
    P.get_or_init(Default::default).lock().map_err(|_| host("controller playables lock"))
}

const PLAYABLE_SUBJECT_BASE: i32 = i32::MIN / 2;

pub(super) const ANIMATOR: &str = "UnityEngine.Animator";
pub(super) const ACP: &str = "UnityEngine.Animations.AnimatorControllerPlayable";

pub(super) fn create_controller_node(e: &Engine, graph: isize, value: &Value) -> R<isize> {
    let controller = if value.is_null() {
        None
    } else {
        let id = e.world()?.id(value)?;
        Some(overrides::Asset::id(e, id)?)
    };
    let h = super::playables::create_playable(graph)?;
    super::playables::controller_kind(h, ACP)?;
    {
        let mut p = controller_playables()?;
        if p.next >= 1 << 24 {
            return Err(host("AnimatorControllerPlayable limit"));
        }
        let id = PLAYABLE_SUBJECT_BASE + p.next;
        p.next += 1;
        p.by_handle.insert(h, id);
        p.controllers.insert(id, controller);
    }
    Ok(h)
}

/// The controller-state key of an Animator wrapper or a controller playable.
pub(super) fn subject(e: &Engine, vm: &Runtime, v: &Value) -> R<i32> {
    if let Value::Object(_) = v && let Some(id) = e.world()?.try_id(v) {
        return Ok(id);
    }
    let h = super::playables::handle_value(vm, v)?;
    controller_playables()?.by_handle.get(&h).copied().ok_or_else(|| host("invalid AnimatorControllerPlayable"))
}

pub(super) fn release_controller_node(handle: isize) {
    if let Ok(mut p) = controller_playables()
        && let Some(id) = p.by_handle.remove(&handle)
    {
        p.controllers.remove(&id);
    }
}

fn is_playable_subject(id: i32) -> bool {
    (PLAYABLE_SUBJECT_BASE..PLAYABLE_SUBJECT_BASE + (1 << 24)).contains(&id)
}

/// Register an Animator instance binding and, under `twin`, the
/// AnimatorControllerPlayable static form taking the handle first.
pub(super) fn on_twin(
    vm: &mut Runtime,
    e: &Shared,
    animator: &[&str],
    arity: usize,
    twin: &[&str],
    f: impl Fn(&Engine, &mut Runtime, &[Value]) -> R<Option<Value>> + Send + Sync + Clone + 'static,
) {
    on(vm, e, ANIMATOR, animator, arity, false, f.clone());
    on(vm, e, ACP, twin, arity + 1, true, f);
}

fn controller_asset(e: &Engine, id: i32) -> R<Option<overrides::Asset>> {
    if is_playable_subject(id) {
        return Ok(controller_playables()?.controllers.get(&id).cloned().flatten());
    }
    let (file, ptr) = {
        let w = e.world()?;
        let Kind::Component(c) = &w.obj(id)?.kind else {
            return Err(host("expected Animator component"));
        };
        (c.file, c.fields.pptr("m_Controller").unwrap_or_default())
    };
    overrides::Asset::pointer(e, file, ptr)
}
fn controlled(e: &Engine, id: i32, hash: u32) -> R<bool> {
    // Only float parameter bindings in the controller's clips count. Other
    // tracks can have the same attribute hash without driving a parameter.
    Ok(prepare(e, id)? && e.animators()?.instances[&id].motion.curve_parameters
        .iter().flatten().any(|b| b.attribute == hash))
}

fn prepare(e: &Engine, id: i32) -> R<bool> {
    let Some((source, override_version)) = controller_asset(e, id)?
        .map(|key| overrides::binding(e, key))
        .transpose()?
        .flatten()
    else {
        let mut animators = e.animators()?;
        animators.instances.remove(&id);
        runtime_state::callbacks::bind(&mut animators, id, None);
        return Ok(false);
    };
    if e.animators()?
        .instances
        .get(&id)
        .is_some_and(|v| v.source == source && v.override_version == override_version)
    {
        return Ok(true);
    }
    let cached = {
        let a = e.animators()?;
        if let Some((key, _)) = override_version {
            a.overrides[&key].decoded.clone().map(Ok)
        } else {
            a.controllers.get(&source).cloned()
        }
    };
    let motion = match cached {
        Some(c) => c,
        None => {
            let replacements = if let Some((key, _)) = override_version {
                overrides::edits(e, key)?
            } else {
                HashMap::new()
            };
            let c = read_motion(e, source, &replacements)
                .map(Arc::new)
                .map_err(|err| {
                    format!(
                        "Animator controller {}:{}: {err}",
                        source.file, source.path_id
                    )
                });
            if let Some((key, _)) = override_version {
                e.animators()?.overrides.get_mut(&key).unwrap().decoded = c.as_ref().ok().cloned();
            } else {
                e.animators()?.controllers.insert(source, c.clone());
            }
            c
        }
    }
    .map_err(host)?;
    if let Some(instance) = e.animators()?.instances.get_mut(&id)
        && instance.source == source
    {
        instance
            .mixer
            .rebind(&instance.motion, &motion);
        instance.motion = motion;
        instance.override_version = override_version;
        return Ok(true);
    }
    let playback = Playback::new(&motion.controller);
    let mut animators = e.animators()?;
    runtime_state::callbacks::bind(&mut animators, id, Some(source));
    animators.instances.insert(
        id,
        Instance {
            source,
            override_version,
            root_query: None,
            params: motion.defaults.clone(),
            scalars: motion.parameters.initial(),
            mixer: layers::Mixer::new(&motion.controller),
            motion,
            playback,
            pending_play: Default::default(),
        },
    );
    Ok(true)
}

/// Reset the binding and controller cursor separately from the values in
/// the scene. Restore through the old path map before resolving any new
/// children with the same names. No animation clock or callback is stepped.
fn rebind(e: &Engine, vm: &mut Runtime, id: i32, write: bool) -> R<()> {
    let root = e.world()?.owner(id)?;
    let previous = {
        let mut a = e.animators()?;
        a.root_outputs.remove(&id);
        a.clip_rigs.remove(&id);
        a.instances.remove(&id)
    };
    if write && let Some(instance) = previous {
        let pose = instance.mixer.bound_defaults(&instance.motion);
        pose::apply(e, vm, root, &instance.motion.script_types, &pose)?;
    }
    crate::native::lock(&e.animated, "animated")?.remove(&root);
    stream::refresh_bound_pose(e, id)
}

fn update(e: &Engine, vm: &mut Runtime, id: i32, delta: f32) -> R<()> {
    if !prepare(e, id)? {
        return Ok(());
    }
    let (speed, go, auto) = {
        let w = e.world()?;
        let Kind::Component(c) = &w.obj(id)?.kind else {
            return Err(host("expected Animator component"));
        };
        (c.fields.float("m_Speed").unwrap_or(1.) as f32, c.go, c.fields.bool("m_ApplyRootMotion").unwrap_or(false))
    };
    pose_trace::stage(e, "before_sample", id);
    let (motion, mut values, mut step) = sample_controller(e, vm, id, go, delta * speed)?;
    let mut states = runtime_state::callbacks::Frame::default();
    if !runtime_state::callbacks::dispatch(e, vm, id, delta * speed, &mut states)? {
        // Script code destroyed the Animator or replaced its controller.
        return Ok(());
    }
    pose_trace::stage(e, "after_state_callbacks", id);
    human_pose::lifetime2017::retarget_motion(e, id, go, &mut values, Some(&mut step))?;
    let ik = stream::controller_ik::requests(e, id, &motion, &mut values)?;
    pose::apply(e, vm, go, &motion.script_types, &values)?;
    pose_trace::stage(e, "after_pose", id);
    if states.attached(e, id)? {
        root_motion::finish_with_states(e, vm, id, go, step, delta, auto, &states)?;
        pose_trace::stage(e, "after_move", id);
    }
    if states.attached(e, id)? {
        stream::controller_ik::finish_with_states(e, vm, id, ik, &states)?;
        pose_trace::stage(e, "after_ik", id);
    }
    Ok(())
}

type ControllerSample = (Arc<Motion>, Vec<(crate::animator::Binding, usize, f32)>, root_motion::Step);

/// Evaluate the state machine separately from publishing its result. An
/// AnimatorControllerPlayable feeds its parent mixer before any world write.
fn sample_controller(e: &Engine, vm: &mut Runtime, id: i32, go: i32, elapsed: f32) -> R<ControllerSample> {
    let mut animators = e.animators()?;
    let instance = animators
        .instances
        .get_mut(&id)
        .ok_or_else(|| host("Animator component released"))?;
    let commanded = commands_mono::consume(e, instance)?;
    let motion = &instance.motion;
    instance.mixer.capture(e, vm, go, motion)?;
    let sample = |i: usize, state, slot, t| {
        let mut pose = motion.pose(slot, t, &instance.params, i);
        if i == 0 {
            instance.mixer.write_defaults(motion, state, &mut pose);
        }
        pose
    };
    motion.parameters.evaluate(&instance.params, &mut instance.scalars, |test| {
        instance.playback.advance_without_conditions_on(
            &motion.controller,
            &|i| motion.length(i, &instance.params),
            elapsed,
            &commanded,
            Some(&sample),
            test,
        );
    });
    let poses = instance
        .mixer
        .weights
        .iter()
        .enumerate()
        .filter(|(i, w)| *i == 0 || **w > 0.)
        .map(|(i, _)| {
            (
                i,
                instance
                    .playback
                    .sample_layer(&motion.controller, i, &|state, slot, t| sample(i, state, slot, t)),
            )
        })
        .collect();
    let mut values = instance.mixer.sample(e, vm, go, motion, poses)?;
    // These tracks drive the Animator object, not a Transform property.
    values.retain(|(binding, _, _)| root_motion::lane(binding).is_none());
    let mut step = root_motion::evaluate(instance, elapsed)?;
    if let Some(mut query) = instance.root_query {
        query.pose = root_motion::target_pose(e, id, go, instance, elapsed, &mut query, &mut step)?;
        instance.root_query = Some(query);
    }
    // Publish only after all pose and motion tracks have sampled the
    // same input parameters. Changes can drive the next transition.
    pose_trace::sample(e, id, go, instance, elapsed, &values, &step);
    motion.publish_parameters(&mut values, &mut instance.params);
    Ok((motion.clone(), values, step))
}

pub(crate) fn frame(e: &Engine, vm: &mut Runtime) -> R<()> {
    tick(e, vm, false)?;
    legacy::frame(e, vm, false)?;
    director::play::frame(e, vm)
}

pub(crate) fn fixed_frame(e: &Engine, vm: &mut Runtime) -> R<()> {
    tick(e, vm, true)?;
    legacy::frame(e, vm, true)
}

fn tick(e: &Engine, vm: &mut Runtime, fixed: bool) -> R<()> {
    let (active, alive) = {
        let w = e.world()?;
        let mut animators = e.animators()?;
        // Playable subjects are handles, never World object IDs. Preserve
        // their cursor until the graph destroys the corresponding handle.
        {
            let playables = controller_playables()?;
            animators.instances.retain(|id, _| {
                if is_playable_subject(*id) { playables.controllers.contains_key(id) }
                else { w.objects.contains_key(id) }
            });
        }
        animators.root_outputs.retain(|id, _| w.objects.contains_key(id));
        animators.clip_rigs.retain(|id, _| w.objects.contains_key(id));
        animators.overrides.retain(|key, _| {
            matches!(key, overrides::Asset::File(_))
                || matches!(key,overrides::Asset::Live(id) if w.objects.contains_key(id))
        });
        animators
            .reported
            .retain(|id, _| w.objects.contains_key(id));
        let mut active = Vec::new();
        let mut alive = std::collections::HashSet::new();
        for id in w.component_ids(95) {
            let Some(obj) = w.objects.get(id) else {
                continue;
            };
            let Kind::Component(c) = &obj.kind else {
                continue;
            };
            if c.file.is_none() && c.fields.pptr("m_Controller").is_none() {
                continue;
            }
            if w.go(c.go)?.scene == loader::ASSET_SCENE {
                continue;
            }
            if c.enabled && w.active_in_hierarchy(c.go) {
                active.push((*id, c.fields.int("m_UpdateMode").unwrap_or(0)));
            } else if !disable::keep_state(&c.fields) {
                animators.instances.remove(id);
                animators.root_outputs.remove(id);
            }
            if let Some(instance) = animators.instances.get(id) {
                alive.insert(instance.source);
            }
        }
        alive.extend(animators.instances.iter().filter_map(|(&id, instance)| {
            is_playable_subject(id).then_some(instance.source)
        }));
        alive.extend(animators.reported.values().copied());
        (active, alive)
    };
    // Drop decoded data when its last cursor or failed component disappears.
    runtime_state::callbacks::collect(e, vm, &alive)?;
    e.animators()?
        .controllers
        .retain(|src, _| alive.contains(src));
    let clock = e.clock()?;
    for (id, mode) in active {
        if fixed != (mode == 1) {
            continue;
        }
        if let Err(err) = update(
            e,
            vm,
            id,
            match mode {
                1 => clock.fixed_delta,
                2 => clock.unscaled_delta,
                _ => clock.delta,
            },
        ) {
            // Automatic Animator evaluation is component-local. Other controllers
            // continue, just as an unsupported component cannot stop the player.
            match err {
                crysirror_dotnet::clr::Error::Host(s)
                    if s.starts_with("Animator controller")
                        || s.starts_with("unsupported animation binding") =>
                {
                    if let Some((src, _)) = controller_asset(e, id)?
                        .map(|key| overrides::binding(e, key))
                        .transpose()?
                        .flatten()
                        && e.animators()?.reported.insert(id, src) != Some(src)
                    {
                        e.warn(s);
                    }
                }
                err => return Err(err),
            }
        }
    }
    Ok(())
}

pub(crate) fn install(vm: &mut Runtime, e: &Shared) {
    director::install(vm, e);
    info::install(vm, e);
    layers::install(vm, e);
    blend::install(vm, e);
    parameters::install(vm, e);
    commands_mono::install(vm, e);
    evaluation_mono::install(vm, e);
    avatar::install(vm, e);
    human_pose::install(vm, e);
    clips::install(vm, e);
    native_event::install(vm, e);
    constraints::install(vm, e);
    human_trait::install(vm, e);
    legacy::install(vm, e);
    overrides::install(vm, e);
    runtime_state::install(vm, e);
    stream::install(vm, e);
    slots::generic::install(vm, e);
    props::table(
        vm,
        e,
        ANIMATOR,
        &[
            ("speed", "m_Speed", props::P::Float(1.0)),
            (
                "runtimeAnimatorController",
                "m_Controller",
                props::P::Object,
            ),
            ("updateMode", "m_UpdateMode", props::P::Int(0)),
        ],
    );
    on(
        vm,
        e,
        ANIMATOR,
        &["get_hasBoundPlayables"],
        0,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let scripted = super::playables::has_animation_output(&a[0])?;
            Ok(Some(Value::I32(i32::from(
                scripted || director::play::has_bound_animator(e, vm, id)?,
            ))))
        },
    );
    // ---- AnimatorControllerPlayable creation and controller ----
    on(vm, e, ACP, &["CreateHandleInternal_Injected"], 3, true, |e, vm, a| {
        let graph = super::playables::handle_value(vm, &a[0])?;
        let h = create_controller_node(e, graph, &a[1])?;
        super::playables::put_handle_value(vm, &a[2], h)?;
        Ok(Some(Value::I32(1)))
    });
    on(vm, e, ACP, &["GetAnimatorControllerInternal"], 1, true, |e, vm, a| {
        let id = subject(e, vm, &a[0])?;
        let asset = controller_playables()?.controllers.get(&id).copied().flatten();
        match asset {
            Some(asset) => asset.wrapper(e, vm).map(Some),
            None => Ok(Some(Value::Null)),
        }
    });
    for (name, by_name) in [("IsParameterControlledByCurveString", true), ("IsParameterControlledByCurveID", false)] {
        on_twin(vm, e, &[name], 1, &[name], move |e, vm, a| {
            let id = subject(e, vm, &a[0])?;
            let hash = if by_name {
                crc32fast::hash(crate::native::text(vm, &a[1])?.as_bytes())
            } else { a[1].as_i32()? as u32 };
            let bound = controlled(e, id, hash)?;
            Ok(Some(Value::I32(i32::from(bound))))
        });
    }
    on(vm, e, ACP, &["StringToHash"], 1, true, |_, vm, a| {
        Ok(Some(Value::I32(crc32(&text(vm, &a[0])?) as i32)))
    });
    on(vm, e, ANIMATOR, &["StringToHash"], 1, true, |_, vm, a| {
        Ok(Some(Value::I32(crc32(&text(vm, &a[0])?) as i32)))
    });
    for (method, fixed_time, transition) in [
        ("Play", false, false),
        ("PlayInFixedTime", true, false),
        ("CrossFade", false, true),
        ("CrossFadeInFixedTime", true, true),
    ] {
        let twin: &'static str = match method {
            "Play" => "PlayInternal",
            "PlayInFixedTime" => "PlayInFixedTimeInternal",
            "CrossFade" => "CrossFadeInternal",
            _ => "CrossFadeInFixedTimeInternal",
        };
        let play = move |e: &Engine, vm: &mut Runtime, a: &[Value]| -> R<Option<Value>> {
                let id = subject(e, vm, &a[0])?;
                let hash = match &a[1] {
                    Value::I32(h) => *h as u32,
                    v => crc32(&text(vm, v)?),
                };
                let layer = a[if transition { 3 } else { 2 }].as_i32()?;
                let time = f32_arg(&a[if transition { 4 } else { 3 }])?;
                // The playable form has no normalizedTransitionTime.
                let fade = if transition {
                    Some((f32_arg(&a[2])?, a.get(5).map(f32_arg).transpose()?.unwrap_or(0.0)))
                } else {
                    None
                };
                let change = crate::animator::StateChange {
                    hash,
                    layer,
                    time,
                    fixed_time,
                    fade,
                };
                if prepare(e, id)? {
                    let mut state = e.animators()?;
                    let inst = state
                        .instances
                        .get_mut(&id)
                        .ok_or_else(|| host("Animator component released"))?;
                    let found = inst.change_state(change)?;
                    if !found {
                        e.warn(format!(
                            "Animator.{method}: state {hash} not found in layer {layer}"
                        ));
                    }
                }
                Ok(None)
        };
        on(vm, e, ANIMATOR, &[method], if transition { 5 } else { 3 }, false, play);
        on(vm, e, ACP, &[twin], if transition { 5 } else { 4 }, true, play);
    }
    on(vm, e, ANIMATOR, &["Update"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        update(e, vm, id, f32_arg(&a[1])?)?;
        Ok(None)
    });
    on_twin(vm, e, &["get_layerCount"], 0, &["GetLayerCountInternal"], |e, vm, a| {
        let id = subject(e, vm, &a[0])?;
        let n = if prepare(e, id)? {
            e.animators()?.instances[&id].motion.controller.layers.len()
        } else {
            0
        };
        Ok(Some(Value::I32(n as i32)))
    });
    on_twin(vm, e, &["HasState"], 2, &["HasStateInternal"], |e, vm, a| {
        let id = subject(e, vm, &a[0])?;
        let layer = a[1].as_i32()?;
        let hash = a[2].as_i32()? as u32;
        let found = prepare(e, id)?
            && e.animators()?.instances[&id]
                .motion
                .controller
                .layers
                .get(layer as usize)
                .is_some_and(|l| {
                    l.states
                        .iter()
                        .any(|s| [s.name_id, s.path_id, s.full_path_id].contains(&hash))
                });
        Ok(Some(Value::I32(i32::from(found))))
    });
}
