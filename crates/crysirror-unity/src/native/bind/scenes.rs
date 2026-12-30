// SPDX-License-Identifier: MPL-2.0
//! SceneManager, Scene and AsyncOperation. Loads requested during a frame
//! complete at the start of the next frame, as in the player; Single loads
//! destroy every non-persistent scene first.
mod activation;
mod legacy_application;
mod legacy_loads;
mod managed_operations;
mod queries;
mod retirement;
mod source;
pub(in crate::native::bind) mod handle;
mod modern_mono;
mod modern_mono_metadata;
mod modern_mono_move;
mod modern_mono_operations;
mod roots_607;
#[cfg(test)]
mod modern_mono_tests;
#[cfg(test)]
mod modern_mono_operations_tests;
#[cfg(test)]
mod modern_mono_load_tests;
use source::SceneSource;
use super::on;
use crate::native::{
    Engine, R, Shared, anyhow_err,
    bind::core::scene_value,
    host, lifecycle, loader,
    math::{bool_arg, boolean, put},
    text, world::PERSISTENT_SCENE,
};
use crysirror_dotnet::clr::{ObjectRef, Runtime, Value, heap::RootedObject};

pub(crate) fn release_operation_handle(e: &Engine, ptr: isize) -> R<()> {
    release_owned_operation(e, ptr, None)
}

fn release_owned_operation(e: &Engine, ptr: isize, caller_heap: Option<u64>) -> R<()> {
    if ptr != 0 {
        let mut table = e.ops.lock().map_err(|_| host("operation lock"))?;
        let Some(op) = table.0.get(&ptr) else { return Ok(()) };
        if caller_heap.is_some_and(|heap| heap != op.owner_heap) {
            return Err(host("AsyncOperation belongs to another managed domain"));
        }
        if op.native_pending || (op.native_owner.is_some() && !op.done) {
            return Err(host("cannot destroy a pending AsyncOperation"));
        }
        table.0.remove(&ptr);
    }
    Ok(())
}

fn discard_failed_operation(e: &Engine, id: isize) -> R<()> {
    e.ops.lock().map_err(|_| host("operation lock"))?.0.remove(&id);
    Ok(())
}

#[derive(Default)]
pub(crate) struct Operation {
    pub done: bool,
    pub progress: f32,
    pub allow_activation: bool,
    pub(crate) scene_load: bool,
    pub priority: i32,
    pub result: Option<RootedObject>,
    pub results: Vec<RootedObject>,
    pub wrapper: Option<RootedObject>,
    pub owner_heap: u64,
    pub native_pending: bool,
    pub resource_async: Option<super::assets::resources_async::ResourceLoad>,
    /// Non-rooted managed identity after an original wrapper takes ownership.
    pub native_owner: Option<ObjectRef>,
    /// Completes at the start of the next frame.
    pub deferred: bool,
    pub(super) window_move: Option<(isize, [i32; 2])>,
    pub skip_bundle_checks: bool,
    pub bundle_check_mask: i32,
    pub legacy_2017_bundle: Option<super::assets::request_2017::Pending>,
    pub(crate) local_resources_2017: Option<super::assets::resources_2017::Pending>,
}

#[derive(Clone)]
enum SceneAction {
    Load { source: SceneSource, additive: bool, handle: i32 },
    Unload(i32),
}
#[derive(Clone)]
pub(crate) struct SceneRequest {
    action: SceneAction,
    must_complete_next_frame: bool,
    // The early void LoadLevel API queues a scene with no managed handle.
    op: Option<isize>,
}

impl Engine {
    pub(crate) fn new_operation(&self, vm: &mut Runtime, managed: &str, op: Operation) -> R<(ObjectRef, isize)> {
        let ty = self.managed_type(vm, managed)?;
        let field = operation_pointer_field(self, vm)?;
        let obj = vm.new_object(&ty)?;
        let rooted = vm.root(obj)?;
        let mut t = self.ops.lock().map_err(|_| host("operation lock"))?;
        let id = t.1.checked_add(1).ok_or_else(|| host("operation id exhausted"))?;
        t.1 = id;
        t.0.insert(id, Operation { wrapper: Some(rooted), owner_heap: vm.heap.id(), allow_activation: true, ..op });
        drop(t);
        if let Err(err) = vm.set_field(obj, field, Value::NativeInt(id)) {
            discard_failed_operation(self, id)?;
            return Err(err);
        }
        Ok((obj, id))
    }
    pub(crate) fn with_op<T>(&self, id: isize, f: impl FnOnce(&mut Operation) -> T) -> R<T> {
        let mut t = self.ops.lock().map_err(|_| host("operation lock"))?;
        let op = t.0.get_mut(&id).ok_or_else(|| host("released AsyncOperation"))?;
        Ok(f(op))
    }
    /// Complete an operation on the next frame, as the player completes
    /// asynchronous loads (results are already available to `asset`).
    pub(crate) fn defer_op(&self, id: isize) -> R<()> {
        self.with_op(id, |o| {
            o.deferred = true;
            o.progress = 0.9;
        })
    }
    pub(super) fn move_window(&self, vm: &mut Runtime, target: (isize, [i32; 2]), pointer: bool) -> R<Value> {
        if pointer {
            let id = modern_mono_operations::allocate_operation(self, vm, false, |id| {
                self.with_op(id, |op| op.window_move = Some(target))?;
                self.defer_op(id)
            })?;
            Ok(Value::NativeInt(id))
        } else {
            let op = Operation { window_move: Some(target), ..Default::default() };
            let (obj, id) = self.new_operation(vm, "UnityEngine.AsyncOperation", op)?;
            self.defer_op(id)?;
            Ok(Value::Object(obj))
        }
    }
    /// Complete the operations deferred during the previous frame.
    pub(crate) fn complete_deferred(&self, vm: &mut Runtime) -> R<()> {
        let frame = self.clock()?.frame;
        let ids: Vec<isize> = {
            let t = self.ops.lock().map_err(|_| host("operation lock"))?;
            let mut ids: Vec<isize> = t.0.iter().filter(|(_, o)| {
                o.owner_heap == vm.heap.id() && o.deferred && !o.done
                    && o.resource_async.as_ref().is_none_or(|r| r.created_frame != frame)
            }).map(|(&id, _)| id).collect();
            ids.sort_unstable();
            ids
        };
        for id in ids {
            if super::assets::resources_async::discard_unclaimed(self, id)? {
                continue;
            }
            // An earlier completion callback may have synchronously waited
            // for, or released, a later operation in this frame's snapshot.
            let (movement, unclaimed) = {
                let mut table = self.ops.lock().map_err(|_| host("operation lock"))?;
                let Some(o) = table.0.get_mut(&id) else { continue };
                if !o.deferred || o.done { continue; }
                o.deferred = false;
                (o.window_move.take(), o.native_pending)
            };
            if let Some(target) = movement {
                if unclaimed {
                    self.ops.lock().map_err(|_| host("operation lock"))?.0.remove(&id);
                    continue;
                }
                self.gfx()?.main_window = target;
            }
            self.complete_op(vm, id)?;
        }
        Ok(())
    }
    /// Mark an operation complete and raise its `completed` event.
    pub(crate) fn complete_op(&self, vm: &mut Runtime, id: isize) -> R<()> {
        let (owner, done) = self.with_op(id, |o| (o.owner_heap, o.done))?;
        if owner != vm.heap.id() {
            return Err(host("AsyncOperation belongs to another managed domain"));
        }
        if done { return Ok(()); }
        if super::assets::request_2017::active(self) {
            super::assets::request_2017::finish(self, vm, id)?;
        }
        super::assets::resources_async::publish(self, vm, id)?;
        super::assets::resources_2017::finish(self, vm, id)?;
        let (wrapper, release_root) = self.with_op(id, |o| {
            o.done = true;
            o.deferred = false;
            o.progress = 1.0;
            // A callback may explicitly release its table entry. Retain the
            // wrapper across both completion listeners and await continuations.
            (o.wrapper.clone(), o.native_owner.is_some())
        })?;
        let result: R<()> = (|| {
            if let Some(root) = wrapper.as_ref() {
                let w = root.object();
                let ty = vm.runtime_type(&Value::Object(w))?;
                if let Some(m) = crate::player_scene::message(vm, &ty, "InvokeCompletionEvent").map_err(anyhow_err)? {
                    lifecycle::guarded(self, vm, "AsyncOperation.completed", |vm| vm.invoke(m, &[Value::Object(w)]))?;
                }
            }
            super::tasks::operation_done(self, vm, id)
        })();
        if release_root {
            // Keep the wrapper alive during completion; then let real guest
            // references, not the operation table, decide its lifetime.
            let mut t = self.ops.lock().map_err(|_| host("operation lock"))?;
            if let Some(op) = t.0.get_mut(&id) { op.wrapper = None; }
        }
        result
    }
}

pub(super) fn operation_pointer_field(e: &Engine, vm: &Runtime) -> R<&'static str> {
    use crysirror_dotnet::clr::metadata::TypeSig;
    let operation = e.managed_type(vm, "UnityEngine.AsyncOperation")?;
    let asm = vm.assembly(operation.assembly)?;
    let mut result = None;
    for &token in &asm.type_def(operation.token)?.fields {
        let field = asm.field(token)?;
        let name = match field.name.as_str() {
            "m_AsyncOperation" => "m_AsyncOperation",
            "m_Ptr" => "m_Ptr",
            _ => continue,
        };
        if field.flags & 0x10 != 0 || field.ty != TypeSig::I || result.is_some() {
            return Err(host("invalid AsyncOperation native pointer layout"));
        }
        result = Some(name);
    }
    result.ok_or_else(|| host("missing AsyncOperation native pointer"))
}

fn op_id(e: &Engine, vm: &mut Runtime, this: &Value) -> R<isize> {
    let field = operation_pointer_field(e, vm)?;
    let wrapper = this.as_object()?;
    match vm.get_field(wrapper, field)? {
        Value::NativeInt(p) => e.with_op(p, |op| {
            let owner = op.native_owner.or_else(|| op.wrapper.as_ref().map(|root| root.object()));
            if owner != Some(wrapper) || op.owner_heap != vm.heap.id() {
                return Err(host("AsyncOperation wrapper does not own this handle"));
            }
            Ok(p)
        })?,
        other => Err(host(format!("AsyncOperation {field} {}", other.kind()))),
    }
}

pub(crate) fn can_stream(e: &Engine, vm: &Runtime, identifier: &Value) -> R<bool> {
    match identifier {
        Value::I32(i) => Ok(SceneSource::index(e, *i).is_some()),
        Value::Null => Ok(false),
        other => Ok(SceneSource::named(e, &text(vm, other)?)?.is_some()),
    }
}

fn handle_arg(e: &Engine, vm: &mut Runtime, v: &Value) -> R<i32> {
    let ty = e.layouts.get(vm, handle::SCENE)?.ty;
    handle::scene_id(vm, &ty, v)
}

fn scene_loading_state(e: &Engine, h: i32) -> R<i32> {
    let w = e.world()?;
    let q = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
    let loaded = h == PERSISTENT_SCENE || w.scene(h).is_some_and(|s| s.loaded);
    let loading = q.iter().any(|r| matches!(r.action, SceneAction::Load { handle, .. } if handle == h));
    let unloading = w.scene(h).is_some() && queued_unload(&q, h);
    Ok(if unloading { 3 } else if loaded { 2 } else if loading { 1 } else { 0 })
}

fn invoke_scene_event(e: &Engine, vm: &mut Runtime, name: &str, args: Vec<Value>) -> R<()> {
    let ty = e.managed_type(vm, "UnityEngine.SceneManagement.SceneManager")?;
    let asm = vm.assembly(ty.assembly)?;
    let def = asm.type_def(ty.token)?.clone();
    for &t in &def.methods {
        let m = asm.method(t)?;
        if m.name == name && !m.signature.has_this && m.signature.params.len() == args.len() {
            let h = crysirror_dotnet::clr::MethodHandle::new(ty.assembly, t);
            lifecycle::guarded(e, vm, name, |vm| vm.invoke(h, &args))?;
            return Ok(());
        }
    }
    Ok(())
}

/// Load a resolved scene into a new handle. The build index of a streamed
/// level is -1; its object file is the level CAB, independent of its path.
fn load_requested(e: &Engine, vm: &mut Runtime, source: SceneSource, additive: bool, handle: i32) -> R<i32> {
    let (_, _, file) = source.file(e)?;
    let previous = e.world()?.active_scene;
    let legacy_single = !additive && crate::player_objects::win64_mono_scene17(
        vm, &e.unity_version, e.build_target.unwrap_or(-1),
    ).is_some();
    if !additive { unload_all(e, vm, legacy_single)?; }
    let file = source::instance_file(e, file)?;
    let activate = !additive || e.world()?.scene(previous).is_none_or(|s| !s.loaded);
    if activate {
        activation::begin(e, handle, !legacy_application::historical_level_messages(e, vm))?;
    }
    if let Err(err) = load_file_into(e, vm, file, handle, additive, legacy_single) {
        // A guest notification may fail after the hierarchy became live.
        // Its objects still belong to this scene and must remain reachable.
        if let Some(s) = e.world()?.scene_mut(handle) && s.loaded {
            s.pending_active_from = None;
            return Err(err);
        }
        crate::native::realtime_gi_2017::release_scene(e, handle)?;
        super::auto::release_scene(e, handle)?;
        return Err(err);
    }
    if activate && !legacy_single {
        activation::notify(e, vm, handle)?;
    }
    Ok(handle)
}

/// Bootstrap the first player scene into the handle created by Session.
pub(crate) fn load_into(e: &Engine, vm: &mut Runtime, index: i32, handle: i32) -> R<()> {
    let (_, _, file) = SceneSource::Build(index).file(e)?;
    load_file_into(e, vm, file, handle, false, false)
}

fn load_file_into(
    e: &Engine, vm: &mut Runtime, file: usize, handle: i32, additive: bool,
    early_active: bool,
) -> R<()> {
    super::auto::release_scene(e, handle)?;
    if let Some(s) = e.world()?.scene_mut(handle) { s.source_file = Some(file); }
    let gos = loader::load_scene(e, vm, file, handle)?;
    if let Some(s) = e.world()?.scene_mut(handle) {
        s.loaded = true;
    }
    {
        let mut clock = e.clock.lock().map_err(|_| host("clock"))?;
        clock.level_load_time = clock.time;
        clock.reset_smoothing = true;
    }
    let scripts = lifecycle::scripts_of(e, &gos)?;
    lifecycle::activate(e, vm, &scripts)?;
    if !activation::live(e, handle)? { return Ok(()); }
    if legacy_application::historical_level_messages(e, vm) {
        legacy_application::level_loaded(e, vm, handle)?;
    } else {
        if early_active {
            activation::notify(e, vm, handle)?;
            if !activation::live(e, handle)? { return Ok(()); }
        }
        let scene = scene_value(e, vm, handle)?;
        invoke_scene_event(e, vm, "Internal_SceneLoaded", vec![scene, Value::I32(i32::from(additive))])?;
    }
    Ok(())
}

fn unload_scene(e: &Engine, vm: &mut Runtime, handle: i32, legacy_single: bool) -> R<()> {
    retirement::destroy_roots(e, handle, |root| lifecycle::destroy_now(e, vm, root))?;
    crate::native::realtime_gi_2017::release_scene(e, handle)?;
    // Early Win64 Single replacement keeps isLoaded through the unload callback.
    if !legacy_single && let Some(s) = e.world()?.scene_mut(handle) {
        s.loaded = false;
    }
    let notified = if legacy_application::historical_level_messages(e, vm) {
        Ok(())
    } else {
        scene_value(e, vm, handle).and_then(|scene| {
            invoke_scene_event(e, vm, "Internal_SceneUnloaded", vec![scene])
        })
    };
    // A sceneUnloaded handler can still create an object in the outgoing
    // active scene. Finish its teardown before invalidating the handle.
    retirement::destroy_roots(e, handle, |root| lifecycle::destroy_now(e, vm, root))?;
    e.world()?.scenes.retain(|s| s.handle != handle);
    super::auto::release_scene(e, handle)?;
    super::runtime_services::content::retire_content_scene(e, vm, handle)?;
    notified
}

fn unload_all(e: &Engine, vm: &mut Runtime, legacy_single: bool) -> R<()> {
    let handles: Vec<i32> = e.world()?.scenes.iter().filter(|s| s.loaded).map(|s| s.handle).collect();
    for h in handles {
        retirement::during(e, h, || unload_scene(e, vm, h, legacy_single))?;
    }
    Ok(())
}

fn unload_selected(e: &Engine, vm: &mut Runtime, handle: i32) -> R<()> {
    {
        let w = e.world()?;
        if !w.scene(handle).is_some_and(|s| s.loaded && !s.retiring) { return Ok(()); }
        if !w.scenes.iter().any(|s| s.loaded && !s.retiring && s.handle != handle) { return Ok(()); }
    }
    if let Err(err) = retirement::during(e, handle, || unload_scene(e, vm, handle, false)) {
        if e.world()?.scene(handle).is_none() {
            activate_after_unload(e, handle)?;
        }
        return Err(err);
    }
    if let Some(next) = activate_after_unload(e, handle)?
        && !legacy_application::historical_level_messages(e, vm)
    {
        activation::changed(e, vm, handle, next)?;
    }
    Ok(())
}

// Re-read both lists after the guest's destruction and sceneUnloaded
// callbacks. A callback may have selected a scene or queued another unload.
fn activate_after_unload(e: &Engine, handle: i32) -> R<Option<i32>> {
    let mut w = e.world()?;
    if w.active_scene != handle { return Ok(None); }
    let queue = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
    let next = w.scenes.iter()
        .find(|s| s.loaded && !s.retiring && s.handle != handle && !queued_unload(&queue, s.handle))
        .map(|s| s.handle)
        .ok_or_else(|| host("scene unload has no remaining loaded scene"))?;
    w.active_scene = next;
    Ok(Some(next))
}

fn unload_ready(e: &Engine, h: i32) -> R<bool> {
    let w = e.world()?;
    let queue = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
    let unloading = |id| queued_unload(&queue, id);
    Ok(w.scene(h).is_some_and(|s| s.loaded && !s.retiring) && !unloading(h)
        && w.scenes.iter().any(|s| s.loaded && !s.retiring && s.handle != h && !unloading(s.handle)))
}

fn enqueue_unload(e: &Engine, h: i32, op: isize) -> R<()> {
    e.scene_requests.lock().map_err(|_| host("scene requests"))?.push_back(SceneRequest {
        action: SceneAction::Unload(h), must_complete_next_frame: false, op: Some(op),
    });
    Ok(())
}

// Synchronous unloads also run guest destruction callbacks. Keep this
// scene visible as unloading until they return, even on a host error.
fn during_immediate_unload(e: &Engine, h: i32, run: impl FnOnce() -> R<()>) -> R<()> {
    e.scene_requests.lock().map_err(|_| host("scene requests"))?.push_back(SceneRequest {
        action: SceneAction::Unload(h), must_complete_next_frame: false, op: None,
    });
    let result = run();
    let mut queue = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
    // Callbacks may append requests of their own; only remove this marker.
    let index = queue.iter().position(|r| {
        r.op.is_none() && matches!(r.action, SceneAction::Unload(id) if id == h)
    }).ok_or_else(|| host("immediate scene unload disappeared"))?;
    queue.remove(index);
    result
}

// Boolean-only native unloads do not create a managed operation.
fn unload_now(e: &Engine, vm: &mut Runtime, handle: Option<i32>) -> R<Option<Value>> {
    let Some(h) = handle else { return Ok(boolean(false)); };
    if !unload_ready(e, h)? { return Ok(boolean(false)); }
    during_immediate_unload(e, h, || unload_selected(e, vm, h))?;
    Ok(boolean(true))
}

fn request_unload(e: &Engine, vm: &mut Runtime, h: i32, immediately: bool) -> R<Option<Value>> {
    if !unload_ready(e, h)? {
        return Ok(Some(Value::Null));
    }
    managed_operations::schedule(e, vm, false, |vm, op| {
        if immediately {
            during_immediate_unload(e, h, || unload_selected(e, vm, h))?;
            e.complete_op(vm, op)
        } else {
            enqueue_unload(e, h, op)
        }
    })
}

/// ContentLoadInterface supplies its own serialized file and scene name,
/// but shares activation, lifecycle, teardown and notification ordering.
pub(super) fn queue_content_scene(e: &Engine, name: &str, file: usize, additive: bool) -> R<i32> {
    let source = SceneSource::Bundle { path: name.to_owned(), file };
    let mut world = e.world()?;
    let mut queue = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
    let handle = world.new_scene(name, name, -1);
    queue.push_back(SceneRequest {
        action: SceneAction::Load { source, additive, handle },
        must_complete_next_frame: false, op: None,
    });
    Ok(handle)
}

pub(super) fn queue_content_unload(e: &Engine, handle: i32) -> R<bool> {
    if !unload_ready(e, handle)? { return Ok(false); }
    e.scene_requests.lock().map_err(|_| host("scene requests"))?.push_back(SceneRequest {
        action: SceneAction::Unload(handle), must_complete_next_frame: false, op: None,
    });
    Ok(true)
}

/// Advance scene operations from the previous frame. Leave the unprocessed
/// queue visible during callbacks: a queued unload already affects public
/// Scene.isLoaded, although its hierarchy remains active until teardown.
pub(crate) fn process_requests(e: &Engine, vm: &mut Runtime) -> R<()> {
    super::runtime_services::content::integrate_content(e, vm)?;
    let (count, forced) = {
        let queue = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
        (queue.len(), queue.iter().rposition(|r| r.must_complete_next_frame))
    };
    for i in 0..count {
        let request = e.scene_requests.lock().map_err(|_| host("scene requests"))?
            .front().cloned().ok_or_else(|| host("scene request disappeared"))?;
        if let Some(id) = request.op && e.with_op(id, |op| op.owner_heap)? != vm.heap.id() {
            return Err(host("scene operation belongs to another managed domain"));
        }
        if forced.is_some_and(|until| i <= until) && let Some(op) = request.op {
            // Native forced scene loads drain earlier preload operations
            // before the corresponding scene can enter Awake. Keep the
            // separately verified TextAsset queue in that earlier order.
            super::assets::resources_async::complete_before_scene(e, vm, op)?;
        }
        let result = match request.action {
            SceneAction::Load { source, additive, handle } => {
                if let Some(op) = request.op
                    && forced.is_none_or(|until| i > until)
                    && !e.with_op(op, |o| o.allow_activation)?
                {
                    // Resolve the serialized scene before publishing readiness,
                    // but do not materialize objects or invoke guest callbacks.
                    match source.file(e) {
                        Ok(_) => {
                            e.with_op(op, |o| o.progress = 0.9)?;
                            break;
                        }
                        Err(err) => Err(err),
                    }
                } else {
                    load_requested(e, vm, source, additive, handle).map(|_| ())
                }.or_else(|err| {
                    activation::failed_load(e, handle)?;
                    Err(err)
                })
            }
            SceneAction::Unload(handle) => unload_selected(e, vm, handle),
        };
        let popped = e.scene_requests.lock().map_err(|_| host("scene requests"))?.pop_front();
        debug_assert!(popped.is_some_and(|r| r.op == request.op));
        if let Err(err) = result {
            // A failed request has left the queue and cannot reach completion.
            // Do not leave a rooted wrapper permanently waiting on it.
            if let Some(op) = request.op {
                discard_failed_operation(e, op)?;
            }
            return Err(err);
        }
        if let Some(op) = request.op { e.complete_op(vm, op)?; }
    }
    Ok(())
}

fn queued_unload(queue: &std::collections::VecDeque<SceneRequest>, handle: i32) -> bool {
    queue.iter().any(|r| matches!(r.action, SceneAction::Unload(h) if h == handle))
}

fn scene_source(e: &Engine, name: Option<&str>, index: i32) -> R<Option<SceneSource>> {
    let source = match name {
        Some(name) => SceneSource::named(e, name)?,
        None => SceneSource::index(e, index),
    };
    if source.is_none() {
        let index = index.to_string();
        e.warn(format!("Scene '{}' is unavailable in build settings and loaded AssetBundles", name.unwrap_or(&index)));
    }
    Ok(source)
}

fn request(e: &Engine, vm: &mut Runtime, name: &Value, index: i32, additive: bool, must_complete_next_frame: bool) -> R<Option<Value>> {
    let name = if name.is_null() { None } else { Some(text(vm, name)?) };
    let Some(source) = scene_source(e, name.as_deref(), index)? else {
        return Ok(Some(Value::Null));
    };
    managed_operations::schedule(e, vm, true, |_, op| {
        enqueue_load(e, source, additive, must_complete_next_frame, op)
    })
}

fn enqueue_load(e: &Engine, source: SceneSource, additive: bool, must_complete_next_frame: bool, op: isize) -> R<()> {
    queue_load(e, source, additive, must_complete_next_frame, Some(op))
}

fn queue_load(e: &Engine, source: SceneSource, additive: bool, must_complete_next_frame: bool, op: Option<isize>) -> R<()> {
    // The public Scene is a value type holding a stable handle. Scripts
    // can cache it immediately after LoadScene and wait on that same
    // handle, before the hierarchy becomes reachable on the next frame.
    let (path, index) = match &source {
        SceneSource::Build(i) => (e.build_scenes[*i as usize].as_str(), *i),
        SceneSource::Bundle { path, .. } => (path.as_str(), -1),
    };
    let stem = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".unity");
    let mut world = e.world()?;
    let mut queue = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
    let handle = world.new_scene(stem, path, index);
    queue.push_back(SceneRequest {
        action: SceneAction::Load { source, additive, handle }, must_complete_next_frame, op,
    });
    Ok(())
}

fn exception_win64_mono_scene17(
    vm: &mut Runtime,
    profile: crate::player_objects::Win64MonoScene17,
    index: bool,
    message: &str,
) -> R<crysirror_dotnet::clr::Error> {
    let (class, token) = if index {
        ("System.IndexOutOfRangeException", profile.index_ref)
    } else {
        ("System.ArgumentException", profile.argument_ref)
    };
    if vm.assembly(profile.module)?.type_name(token)? != class {
        return Err(host("Win64 2017 scene exception references the wrong type"));
    }
    let ty = vm.resolve_type(profile.module, token, &[], &[])?;
    if ty.is_builtin() {
        Ok(crysirror_dotnet::clr::Error::Managed {
            type_name: class.into(), message: message.into(), stack_trace: Vec::new(),
        })
    } else {
        vm.guest_exception(&ty, message)
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared, binding_spans: Option<&super::binding_spans::Allocator>) {
    let win64_scene17 = crate::player_objects::win64_mono_scene17(
        vm, &e.unity_version, e.build_target.unwrap_or(-1),
    );
    modern_mono_move::install(vm, e);
    let modern_scene_metadata = binding_spans.is_some_and(|allocator| {
        modern_mono_metadata::install(vm, e, allocator)
    });
    legacy_application::install(vm, e);
    const SM: &str = "UnityEngine.SceneManagement.SceneManager";
    legacy_loads::install_manager(vm, e);
    on(vm, e, SM, &["LoadSceneAsyncNameIndexInternal_Injected"], 4, true, |e, vm, a| {
        let additive = managed_operations::additive(e, vm, &a[2])?;
        request(e, vm, &a[0], a[1].as_i32()?, additive, bool_arg(&a[3])?)
    });
    on(vm, e, SM, &["get_sceneCount"], 0, true, |e, _, _| Ok(Some(Value::I32(e.world()?.scenes.len() as i32))));
    on(vm, e, SM, &["get_loadedSceneCount"], 0, true, |e, _, _| {
        let w = e.world()?;
        let q = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
        let count = w.scenes.iter().filter(|s| s.loaded && !queued_unload(&q, s.handle)).count();
        Ok(Some(Value::I32(count as i32)))
    });
    on(vm, e, SM, &["get_sceneCountInBuildSettings"], 0, true, |e, _, _| Ok(Some(Value::I32(e.build_scenes.len() as i32))));
    on(vm, e, SM, &["GetActiveScene_Injected", "INTERNAL_CALL_GetActiveScene"], 1, true, |e, vm, a| {
        let h = e.world()?.active_scene;
        let v = scene_value(e, vm, h)?;
        put(vm, &a[0], v)?;
        Ok(None)
    });
    on(vm, e, SM, &["GetActiveScene"], 0, true, |e, vm, _| {
        let h = e.world()?.active_scene;
        Ok(Some(scene_value(e, vm, h)?))
    });
    on(vm, e, SM, &["SetActiveScene_Injected", "INTERNAL_CALL_SetActiveScene"], 1, true, move |e, vm, a| {
        let h = handle_arg(e, vm, &a[0])?;
        let (exists, current, loaded) = {
            let w = e.world()?;
            let q = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
            let scene = w.scene(h);
            (scene.is_some(), w.active_scene,
             scene.is_some_and(|s| s.loaded && !s.retiring && !queued_unload(&q, s.handle)))
        };
        if let Some(profile) = win64_scene17 {
            if !exists {
                return Err(exception_win64_mono_scene17(
                    vm, profile, false, "SceneManager.SetActiveScene failed; invalid scene",
                )?);
            }
            if current == h {
                return Ok(boolean(false));
            }
        }
        if loaded && current != h {
            activation::select(e, vm, current, h)?;
        }
        Ok(boolean(loaded))
    });
    on(vm, e, SM, &["GetSceneAt_Injected", "INTERNAL_CALL_GetSceneAt"], 2, true, move |e, vm, a| {
        let i = a[0].as_i32()?;
        let index = usize::try_from(i).ok();
        let h = {
            let w = e.world()?;
            index.and_then(|index| w.scenes.get(index).map(|s| s.handle))
        };
        if let (Some(profile), None) = (win64_scene17, h) {
            return Err(exception_win64_mono_scene17(
                vm, profile, true, &format!("Scene index \"{i}\" is out of range."),
            )?);
        }
        let scene = scene_value(e, vm, h.unwrap_or(0))?;
        put(vm, &a[1], scene)?;
        Ok(None)
    });
    for (names, by_path) in [
        (["GetSceneByName_Injected", "INTERNAL_CALL_GetSceneByName"], false),
        (["GetSceneByPath_Injected", "INTERNAL_CALL_GetSceneByPath"], true),
    ] {
        queries::install_span_lookup(vm, e, names[0], by_path);
        on(vm, e, SM, &names, 2, true, move |e, vm, a| {
            let lookup = if win64_scene17.is_some() && a[0].is_null() {
                String::new()
            } else {
                text(vm, &a[0])?
            };
            let h = if win64_scene17.is_some() {
                e.world()?.scenes.iter().find(|s| {
                    !lookup.is_empty() && if by_path {
                        s.path == lookup
                    } else {
                        s.name.eq_ignore_ascii_case(&lookup)
                    }
                }).map(|s| s.handle)
            } else if by_path {
                queries::by_path(e, &lookup)?
            } else {
                queries::find(e, &lookup, -1)?
            };
            let scene = scene_value(e, vm, h.unwrap_or(0))?;
            put(vm, &a[1], scene)?;
            Ok(None)
        });
    }
    on(vm, e, SM, &["GetSceneByBuildIndex_Injected", "INTERNAL_CALL_GetSceneByBuildIndex"], 2, true, |e, vm, a| {
        let i = a[0].as_i32()?;
        let h = queries::find(e, "", i)?;
        let v = scene_value(e, vm, h.unwrap_or(0))?;
        put(vm, &a[1], v)?;
        Ok(None)
    });
    on(vm, e, SM, &["MoveGameObjectToScene_Injected", "INTERNAL_CALL_MoveGameObjectToScene"], 2, true, |e, vm, a| {
        let h = handle_arg(e, vm, &a[1])?;
        let go = e.world()?.id(&a[0])?;
        modern_mono_move::transfer(e, go, h)?;
        Ok(None)
    });
    on(vm, e, SM, &["UnloadSceneAsyncInternal_Injected", "INTERNAL_CALL_UnloadSceneAsyncInternal"], 1, true, move |e, vm, a| {
        let h = handle_arg(e, vm, &a[0])?;
        request_unload(e, vm, h, false)
    });
    on(vm, e, SM, &["UnloadSceneAsyncInternal_Injected"], 2, true, move |e, vm, a| {
        managed_operations::check_unload_options(&a[1])?;
        let h = handle_arg(e, vm, &a[0])?;
        request_unload(e, vm, h, false)
    });
    // The later name/index form inserts UnloadSceneOptions before out success.
    for arity in [4usize, 5] {
    on(vm, e, SM, &["UnloadSceneNameIndexInternal"], arity, true, move |e, vm, a| {
        if arity == 5 {
            managed_operations::check_unload_options(&a[3])?;
        }
        let Value::ByRef(success) = &a[arity - 1] else {
            return Err(host("UnloadSceneNameIndexInternal requires out bool"));
        };
        vm.read_byref(success)?.as_i32()?;
        // The public int overload passes a literal empty string beside the
        // build index (e.g. 2019.4.9f1 CoreModule MethodDef 0x06001907).
        let name = if a[0].is_null() { String::new() } else { text(vm, &a[0])? };
        let index = a[1].as_i32()?;
        let h = queries::unload_target(e, &name, index)?;
        let result = match h {
            Some(h) => request_unload(e, vm, h, bool_arg(&a[2])?)?,
            None if arity == 4
                && (!name.is_empty() || index >= 0)
                && let Some(profile) = win64_scene17
                && queries::find(e, &name, index)?.is_none() =>
            {
                return Err(exception_win64_mono_scene17(vm, profile, false, "Scene to unload is invalid")?);
            }
            None => Some(Value::Null),
        };
        vm.write_byref(success, Value::I32(i32::from(result.as_ref().is_some_and(|v| !v.is_null()))))?;
        Ok(result)
    });
    }

    managed_operations::install(vm, e);

    // CreateScene: an empty loaded scene with no path or build index.
    for (name, arity) in [("CreateScene_Injected", 2usize), ("INTERNAL_CALL_CreateScene", 2), ("CreateScene_Injected", 3)] {
        if modern_scene_metadata && arity == 3 {
            continue;
        }
        on(vm, e, SM, &[name], arity, true, move |e, vm, a| {
            let scene_name = if a[0].is_null() { String::new() } else { text(vm, &a[0])? };
            if scene_name.is_empty() {
                return Err(crysirror_dotnet::clr::Error::Managed { type_name: "System.ArgumentException".into(), message: "sceneName is null or empty".into(), stack_trace: Vec::new() });
            }
            if arity == 3 {
                managed_operations::parameters(e, vm, "UnityEngine.SceneManagement.CreateSceneParameters", &a[1])?;
            }
            let Value::ByRef(out) = &a[arity - 1] else {
                return Err(host("CreateScene requires a Scene output reference"));
            };
            let scene = e.managed_type(vm, handle::SCENE)?;
            modern_mono_metadata::publish_scene(e, vm, scene, scene_name, out)
        });
    }
    // MergeScenes moves the source roots into the destination and removes
    // the source scene; the destination becomes active if the source was.
    on(vm, e, SM, &["MergeScenes_Injected", "INTERNAL_CALL_MergeScenes"], 2, true, |e, vm, a| {
        let (src, dst) = (handle_arg(e, vm, &a[0])?, handle_arg(e, vm, &a[1])?);
        let activated = modern_mono_move::merge(e, src, dst)?;
        super::auto::release_scene(e, src)?;
        if activated {
            activation::changed(e, vm, src, dst)?;
        }
        Ok(None)
    });
    // Obsolete synchronous UnloadScene.
    for (name, arity) in [
        ("UnloadSceneInternal_Injected", 1usize),
        ("UnloadSceneInternal_Injected", 2),
        ("INTERNAL_CALL_UnloadSceneInternal", 1),
        ("INTERNAL_CALL_UnloadScene", 1),
    ] {
        on(vm, e, SM, &[name], arity, true, |e, vm, a| {
            if let Some(options) = a.get(1) {
                managed_operations::check_unload_options(options)?;
            }
            let h = handle_arg(e, vm, &a[0])?;
            unload_now(e, vm, Some(h))
        });
    }

    modern_mono::install(vm, e);
    roots_607::install(vm, e);
    const SC: &str = "UnityEngine.SceneManagement.Scene";
    on(vm, e, SC, &["GetLoadingStateInternal"], 1, true, |e, _, a| {
        Ok(Some(Value::I32(scene_loading_state(e, a[0].as_i32()?)?)))
    });
    on(vm, e, SC, &["SetNameInternal"], 2, true, |e, vm, a| {
        let name = if a[1].is_null() { String::new() } else { text(vm, &a[1])? };
        modern_mono_metadata::set_name(e, a[0].as_i32()?, name)
    });
    on(vm, e, SC, &["IsSubScene"], 1, true, |e, _, a| {
        Ok(boolean(e.world()?.scene(a[0].as_i32()?).is_some_and(|s| s.sub_scene)))
    });
    on(vm, e, SC, &["SetIsSubScene"], 2, true, |e, _, a| {
        let h = a[0].as_i32()?;
        let value = bool_arg(&a[1])?;
        let mut w = e.world()?;
        let scene = w.scene_mut(h).ok_or_else(|| host("SetIsSubScene requires a valid scene"))?;
        scene.sub_scene = value;
        Ok(None)
    });
    on(vm, e, SC, &["IsValidInternal"], 1, true, |e, _, a| {
        let h = a[0].as_i32()?;
        Ok(boolean(h == PERSISTENT_SCENE || e.world()?.scene(h).is_some()))
    });
    on(vm, e, SC, &["GetIsLoadedInternal"], 1, true, move |e, _, a| {
        let h = a[0].as_i32()?;
        if h == PERSISTENT_SCENE {
            return Ok(boolean(true));
        }
        let w = e.world()?;
        let q = e.scene_requests.lock().map_err(|_| host("scene requests"))?;
        Ok(boolean(w.scene(h).is_some_and(|s| s.loaded && !queued_unload(&q, h))))
    });
    on(vm, e, SC, &["GetGUIDInternal"], 1, true, |e, vm, a| {
        let scene = e.world()?.scene(a[0].as_i32()?).cloned();
        let Some(scene) = scene else { return Ok(Some(Value::Null)) };
        let files = e.files()?;
        let lookup = scene.source_file.and_then(|i|files.files.get(i)).map(|f|f.name.as_str());
        let path=crate::native::assets::key(&scene.path);
        // A player may strip editor GUIDs. Never synthesize one from its path.
        let guid=files.files.iter().flat_map(|file|file.file.externals.iter().zip(&file.file.external_guids))
            .find_map(|(name,guid)|{
                let key=crate::native::assets::key(name);
                (guid != &[0;16] && (Some(key.as_str())==lookup||!path.is_empty()&&key==path)).then(||{
                    crate::player_settings::guid_text(std::array::from_fn(|i|u32::from_le_bytes(guid[4*i..4*i+4].try_into().unwrap())))
                })
            }).unwrap_or_default();
        drop(files);
        e.string(vm,&guid)
    });
    on(vm, e, SC, &["GetNameInternal"], 1, true, move |e, vm, a| {
        let h = a[0].as_i32()?;
        if h == PERSISTENT_SCENE {
            return e.string(vm, "DontDestroyOnLoad");
        }
        let n = e.world()?.scene(h).map(|s| s.name.clone());
        match n {
            Some(n) => e.string(vm, &n),
            None => Ok(Some(Value::Null)),
        }
    });
    on(vm, e, SC, &["GetPathInternal"], 1, true, |e, vm, a| {
        let n = e.world()?.scene(a[0].as_i32()?).map(|s| s.path.clone()).unwrap_or_default();
        e.string(vm, &n)
    });
    on(vm, e, SC, &["GetBuildIndexInternal"], 1, true, |e, _, a| Ok(Some(Value::I32(e.world()?.scene(a[0].as_i32()?).map_or(-1, |s| s.build_index)))));
    on(vm, e, SC, &["GetRootCountInternal"], 1, true, |e, _, a| Ok(Some(Value::I32(queries::root_count(e, a[0].as_i32()?)?))));
    on(vm, e, SC, &["GetIsDirtyInternal"], 1, true, |_, _, _| Ok(boolean(false)));
    on(vm, e, SC, &["GetDirtyID"], 1, true, |_, _, _| Ok(Some(Value::I32(0))));
    on(vm, e, SC, &["GetRootGameObjectsInternal"], 2, true, |e, vm, a| {
        queries::fill_roots(e, vm, a[0].as_i32()?, &a[1])?;
        Ok(None)
    });

    const AO: &str = "UnityEngine.AsyncOperation";
    on(vm, e, AO, &["get_isDone"], 0, false, |e, vm, a| {
        let id = op_id(e, vm, &a[0])?;
        Ok(boolean(e.with_op(id, |o| o.done)?))
    });
    on(vm, e, AO, &["get_progress"], 0, false, |e, vm, a| {
        let id = op_id(e, vm, &a[0])?;
        Ok(Some(Value::F32(e.with_op(id, |o| o.progress)?)))
    });
    on(vm, e, AO, &["get_allowSceneActivation"], 0, false, |e, vm, a| {
        let id = op_id(e, vm, &a[0])?;
        Ok(boolean(e.with_op(id, |o| o.allow_activation)?))
    });
    on(vm, e, AO, &["set_allowSceneActivation"], 1, false, |e, vm, a| {
        let id = op_id(e, vm, &a[0])?;
        let v = bool_arg(&a[1])?;
        e.with_op(id, |o| {
            // The standalone LoadSceneOperation overrides this setter; the
            // base AsyncOperation (including scene unload) does not.
            if o.scene_load { o.allow_activation = v; }
        })?;
        Ok(None)
    });
    on(vm, e, AO, &["get_priority"], 0, false, |e, vm, a| {
        let id = op_id(e, vm, &a[0])?;
        Ok(Some(Value::I32(e.with_op(id, |o| o.priority)?)))
    });
    on(vm, e, AO, &["set_priority"], 1, false, |e, vm, a| {
        let id = op_id(e, vm, &a[0])?;
        let v = a[1].as_i32()?;
        e.with_op(id, |o| o.priority = v)?;
        Ok(None)
    });
    on(vm, e, AO, &["InternalDestroy"], 1, true, |e, vm, a| {
        let Value::NativeInt(p) = a[0] else { return Err(host("expected AsyncOperation handle")); };
        release_owned_operation(e, p, Some(vm.heap.id()))?;
        Ok(None)
    });
    modern_mono_operations::install(vm, e);
}
