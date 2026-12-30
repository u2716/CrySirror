// SPDX-License-Identifier: MPL-2.0
//! Three-argument StateMachineBehaviour callbacks on an Animator. Playables
//! have a separate four-argument ABI and are not Animator world objects.
use super::*;
use crate::{animator::Cursor, native::{bind::core, lifecycle}};
use crysirror_dotnet::clr::{MethodHandle, TypeHandle};
use std::collections::HashSet;

const BASE: &str = "UnityEngine.StateMachineBehaviour";
type Visits = [Option<Cursor>; 3];

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(in crate::native::bind::animation) struct Registry {
    tables: HashMap<Source, Arc<BehaviourTable>>,
    retired: Vec<i32>,
}

impl Registry {
    pub(in crate::native::bind::animation) fn register(&mut self, source: Source, fields: &managed::Fields) {
        if fields.array("m_StateMachineBehaviours").is_some_and(|items| !items.is_empty()) {
            self.tables.entry(source).or_insert_with(|| Arc::new(BehaviourTable::decode(source, fields)));
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Owner {
    // Reentrant Awake, OnEnable or state callbacks can replace this binding.
    token: Arc<()>,
    // None reserves the entry while cloning, before Awake can query the Animator.
    instances: HashMap<i32, Option<i32>>,
    visits: Vec<Visits>,
}

fn retire(registry: &mut Registry, extra: &mut Extras) {
    if let Some(owner) = extra.callbacks.take() {
        registry.retired.extend(owner.instances.into_values().flatten());
    }
}

pub(in crate::native::bind::animation) fn bind(a: &mut Animators, id: i32, source: Option<Source>) {
    let table = source.and_then(|s| a.behaviours.tables.get(&s)).cloned();
    if table.is_none() && !a.extras.contains_key(&id) {
        return;
    }
    let extra = a.extras.entry(id).or_default();
    if extra.cached_behaviours(source).is_none() {
        retire(&mut a.behaviours, extra);
        extra.behaviours = table;
    }
    if extra.behaviours.is_some() {
        // A rebind of the same asset restarts state visits, but references
        // already handed out by Animator.GetBehaviour stay valid.
        let owner = extra.callbacks.get_or_insert_with(Default::default);
        owner.token = Arc::new(());
        owner.instances.retain(|_, instance| instance.is_some());
        owner.visits.clear();
    }
}

pub(in crate::native::bind::animation) fn collect(
    e: &Engine, vm: &mut Runtime, alive: &HashSet<Source>,
) -> R<()> {
    let retired = {
        let world = e.world()?;
        let mut a = e.animators()?;
        // A decoded override may still refer to its base even with no active cursor.
        if a.overrides.is_empty() {
            a.behaviours.tables.retain(|source, _| alive.contains(source));
        }
        let Animators { extras, behaviours, .. } = &mut *a;
        extras.retain(|&id, extra| {
            if world.objects.contains_key(&id) || is_playable_subject(id) {
                return true;
            }
            retire(behaviours, extra);
            false
        });
        std::mem::take(&mut behaviours.retired)
    };
    for id in retired {
        lifecycle::destroy_now(e, vm, id)?;
    }
    Ok(())
}

// The attribute is inherited. Do not accidentally treat a missing script
// (or a different ScriptableObject) as a state machine behaviour.
fn sharing(vm: &mut Runtime, mut ty: TypeHandle, base: &TypeHandle) -> R<Option<bool>> {
    let mut shared = false;
    for _ in 0..128 {
        if &ty == base {
            return Ok(Some(shared));
        }
        if ty.is_builtin() {
            return Ok(None);
        }
        let assembly = vm.assembly(ty.assembly)?;
        shared |= assembly.has_custom_attribute(ty.token, "UnityEngine.SharedBetweenAnimatorsAttribute")?;
        let Some(parent) = assembly.type_def(ty.token)?.extends else { return Ok(None) };
        ty = vm.resolve_type(ty.assembly, parent, &ty.generic_args, &[])?;
    }
    Err(host("invalid StateMachineBehaviour inheritance"))
}

fn same_owner(extra: &Extras, token: &Arc<()>) -> bool {
    extra.callbacks.as_ref().is_some_and(|o| Arc::ptr_eq(&o.token, token))
}

pub(super) fn receivers(
    e: &Engine, vm: &mut Runtime, id: i32, table: &BehaviourTable, key: Option<StateKey>,
) -> R<Vec<i32>> {
    let token = extras(e, id, |x| x.callbacks.get_or_insert_with(Default::default).token.clone())?;
    let scripts = table.resolve(e, vm, key)?;
    if scripts.is_empty() {
        return Ok(Vec::new());
    }
    let base = e.managed_type(vm, BASE)?;
    let mut result = Vec::with_capacity(scripts.len());
    for script in scripts {
        let (ty, wrapper) = {
            let w = e.world()?;
            let Some(o) = w.objects.get(&script) else { continue };
            (o.ty.clone(), Value::Object(o.wrapper.object()))
        };
        let Some(shared) = sharing(vm, ty, &base)? else { continue };
        if !extras(e, id, |x| same_owner(x, &token))? {
            return Ok(Vec::new());
        }
        if shared {
            result.push(script);
            continue;
        }
        let cached = extras(e, id, |x| x.callbacks.as_ref()?.instances.get(&script).copied())?;
        match cached {
            Some(Some(live)) if e.world()?.objects.contains_key(&live) => {
                result.push(live);
                continue;
            }
            Some(None) => continue,
            _ => {}
        }
        extras(e, id, |x| {
            if let Some(o) = &mut x.callbacks {
                o.instances.insert(script, None);
            }
        })?;
        let cloned = core::clone_object(e, vm, &wrapper, None)
            .and_then(|v| e.world()?.id(&v));
        let mut a = e.animators()?;
        let Some(owner) = a.extras.get_mut(&id).and_then(|x| x.callbacks.as_mut())
            .filter(|o| Arc::ptr_eq(&o.token, &token)) else {
            a.behaviours.retired.push(cloned?);
            return Ok(Vec::new());
        };
        owner.instances.remove(&script);
        let live = cloned?;
        owner.instances.insert(script, Some(live));
        result.push(live);
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Event { Enter, Update, Exit }

impl Event {
    fn method(self) -> &'static str {
        match self {
            Self::Enter => "OnStateEnter",
            Self::Update => "OnStateUpdate",
            Self::Exit => "OnStateExit",
        }
    }
}

// Entries retain their identity when next becomes interrupted or current.
// Emit one message per visit, never Update on the first or last evaluation.
fn changes(previous: Visits, now: Visits, mut send: impl FnMut(Event, Cursor)) {
    for old in previous.into_iter().flatten() {
        if let Some(current) = now.iter().flatten().find(|c| c.entry == old.entry) {
            send(Event::Update, *current);
        } else {
            send(Event::Exit, old);
        }
    }
    for current in now.into_iter().flatten() {
        if !previous.iter().flatten().any(|c| c.entry == current.entry) {
            send(Event::Enter, current);
        }
    }
}

struct Message {
    event: Event,
    key: StateKey,
    info: Value,
}

struct PassCall {
    id: i32,
    method: MethodHandle,
    layer: i32,
    info: Value,
}

/// Owned by the evaluating call, never stored on the controller. Even the
/// last evaluation of an exiting state participates in Move and IK. Nested
/// Animator.Update must not overwrite the outer frame's state snapshots.
#[derive(Default)]
pub(in crate::native::bind::animation) struct Frame {
    binding: Option<(Source, Arc<()>)>,
    moves: Vec<PassCall>,
    ik: Vec<PassCall>,
}

impl Frame {
    pub(in crate::native::bind::animation) fn attached(&self, e: &Engine, animator: i32) -> R<bool> {
        match &self.binding {
            Some((source, token)) => attached(e, animator, *source, token),
            None => Ok(true),
        }
    }

    pub(in crate::native::bind::animation) fn handles_motion(&self) -> bool {
        !self.moves.is_empty()
    }

    pub(in crate::native::bind::animation) fn pass(
        &self, e: &Engine, vm: &mut Runtime, animator: i32, ik_layer: Option<usize>,
    ) -> R<bool> {
        let (calls, name) = match ik_layer {
            Some(_) => (&self.ik, "OnStateIK"),
            None => (&self.moves, "OnStateMove"),
        };
        for call in calls {
            if ik_layer.is_some_and(|layer| layer != call.layer as usize) { continue; }
            if !self.attached(e, animator)? { return Ok(false); }
            let args = {
                let w = e.world()?;
                if !w.objects.contains_key(&call.id) { continue; }
                [w.wrapper(call.id)?, w.wrapper(animator)?, call.info.clone(), Value::I32(call.layer)]
            };
            lifecycle::guarded(e, vm, name, |vm| vm.invoke(call.method.clone(), &args))?;
        }
        self.attached(e, animator)
    }
}

fn implementation(
    vm: &mut Runtime, base: &TypeHandle, name: &str, behaviour: &Value,
) -> R<Option<MethodHandle>> {
    let method = vm.find_method(base.assembly, BASE, name, 3)?;
    let target = vm.virtual_method(method.clone(), behaviour)?;
    Ok((target.assembly != method.assembly || target.token != method.token).then_some(target))
}

fn attached(e: &Engine, id: i32, source: Source, token: &Arc<()>) -> R<bool> {
    if !e.world()?.objects.contains_key(&id) {
        return Ok(false);
    }
    {
        let a = e.animators()?;
        if !a.instances.contains_key(&id) || !a.extras.get(&id).is_some_and(|x| same_owner(x, token)) {
            return Ok(false);
        }
    }
    Ok(controller_asset(e, id)?.map(|key| overrides::binding(e, key))
        .transpose()?.flatten().is_some_and(|(s, _)| s == source))
}

/// Snapshot before dispatch. Calling guest code under the Animator registry
/// lock would reject even an ordinary GetCurrentAnimatorStateInfo callback.
pub(in crate::native::bind::animation) fn dispatch(
    e: &Engine, vm: &mut Runtime, id: i32, dt: f32, frame: &mut Frame,
) -> R<bool> {
    let mut messages = Vec::new();
    let (table, token) = {
        let mut a = e.animators()?;
        let Animators { instances, extras, .. } = &mut *a;
        let Some(extra) = extras.get_mut(&id) else { return Ok(true) };
        let (Some(table), Some(owner)) = (&extra.behaviours, &mut extra.callbacks) else {
            return Ok(true);
        };
        if table.ranges.is_empty() {
            return Ok(true);
        }
        let inst = &instances[&id];
        let layers = &inst.motion.controller.layers;
        owner.visits.resize(layers.len(), [None; 3]);
        let mut events = Vec::new();
        for (li, layer) in layers.iter().enumerate() {
            let now = inst.playback.visits(li);
            changes(owner.visits[li], now, |event, mut cursor| {
                let Some(state) = layer.states.get(cursor.state) else { return };
                let key = (state.full_path_id, li as i32);
                if table.pointers(Some(key)).is_empty() { return; }
                if event == Event::Exit {
                    cursor.time += dt * state.speed;
                }
                events.push((event, key, cursor));
            });
            owner.visits[li] = now;
        }
        if events.is_empty() { return Ok(true); }
        let layout = e.layouts.get(vm, "UnityEngine.AnimatorStateInfo")?;
        for (event, key, cursor) in events {
            if let Some(info) = info::state_at(
                vm, inst, key.1 as usize, cursor.state, cursor.time, &layout, false,
            )? {
                messages.push(Message { event, key, info });
            }
        }
        (table.clone(), owner.token.clone())
    };
    let base = e.managed_type(vm, BASE)?;
    let animator = e.world()?.wrapper(id)?;
    frame.binding = Some((table.source, token.clone()));
    for msg in messages {
        let receivers = receivers(e, vm, id, &table, Some(msg.key))?;
        if !attached(e, id, table.source, &token)? { return Ok(false); }
        for script in receivers {
            let behaviour = {
                let w = e.world()?;
                let Some(o) = w.objects.get(&script) else { continue };
                Value::Object(o.wrapper.object())
            };
            for (name, calls) in [("OnStateMove", &mut frame.moves), ("OnStateIK", &mut frame.ik)] {
                if let Some(method) = implementation(vm, &base, name, &behaviour)? {
                    calls.push(PassCall { id: script, method, layer: msg.key.1, info: msg.info.clone() });
                }
            }
            let name = msg.event.method();
            let Some(target) = implementation(vm, &base, name, &behaviour)? else { continue };
            let args = [behaviour, animator.clone(), msg.info.clone(), Value::I32(msg.key.1)];
            lifecycle::guarded(e, vm, name, |vm| vm.invoke(target, &args))?;
            if !attached(e, id, table.source, &token)? { return Ok(false); }
        }
    }
    Ok(true)
}
