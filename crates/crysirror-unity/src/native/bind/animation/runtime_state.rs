// SPDX-License-Identifier: MPL-2.0
//! Animator members outside pose evaluation: root motion, IK goals and
//! look-at state, target matching, recorder playback, the humanoid avatar
//! bone map and state-machine behaviours.
//!
//! Explicit motion curves feed the last evaluated displacement. A live
//! IK pass scopes managed writes to the current humanoid animation layer.
use super::*;
use crate::managed;
use crate::native::math::{boolean, f32_arg};
use glam::{Quat, Vec3};

const ANIMATOR: &str = "UnityEngine.Animator";

pub(super) mod callbacks;

#[derive(Clone, Default)]
pub(super) struct Extras {
    ik_stream: Option<isize>,
    ik_stack: Vec<(isize, PassWrites)>,
    vectors: HashMap<u32, Vec3>,
    rotations: HashMap<u32, Quat>,
    goal_position: [Vec3; 4],
    goal_rotation: [Quat; 4],
    goal_position_weight: [f32; 4],
    goal_rotation_weight: [f32; 4],
    look_at: Vec3,
    look_at_weights: [f32; 5],
    recording: bool,
    playback: bool,
    playback_time: f32,
    behaviours: Option<Arc<BehaviourTable>>,
    callbacks: Option<Box<callbacks::Owner>>,
    /// Explicitly set goals (otherwise a goal is its limb's current pose).
    goal_position_set: [bool; 4],
    goal_rotation_set: [bool; 4],
    hint_position: [Option<Vec3>; 4],
    hint_weight: [f32; 4],
    body_position: Option<Vec3>,
    body_rotation: Option<Quat>,
    recorder_start: Option<f32>,
    recorder_stop: Option<f32>,
}

impl Extras {
    fn cached_behaviours(&mut self, source: Option<Source>) -> Option<Arc<BehaviourTable>> {
        if self.behaviours.as_ref().map(|table| table.source) != source {
            self.behaviours = None;
        }
        self.behaviours.clone()
    }

    pub(super) fn recorder_active(&self) -> bool {
        self.recording || self.playback
    }
}

fn extras<T>(e: &Engine, id: i32, f: impl FnOnce(&mut Extras) -> T) -> R<T> {
    let mut a = e.animators()?;
    Ok(f(a.extras.entry(id).or_default()))
}

fn native_role(e:&Engine,vm:&Runtime,bone:i32) -> R<Option<usize>> {
    let native = e.managed_type_if_loaded(vm, "UnityEngine.HumanTrait")?
        .is_some_and(|ty| vm.find_method(ty.assembly, "UnityEngine.HumanTrait", "GetBoneIndexFromMono", 1).is_ok());
    Ok(if native { usize::try_from(bone).ok() } else { crate::humanoid::from_mono(bone) })
}

fn goal(v: &Value) -> R<usize> {
    let g = v.as_i32()?;
    usize::try_from(g).ok().filter(|&g| g < 4).ok_or_else(|| host(format!("invalid AvatarIKGoal {g}")))
}

/// Avatar data of the Animator's `m_Avatar`, if it is a humanoid with a
/// complete bone table.
pub(super) fn avatar(e: &Engine, id: i32) -> R<Option<managed::Fields>> {
    let (file, ptr) = {
        let w = e.world()?;
        let Kind::Component(c) = &w.obj(id)?.kind else { return Err(host("expected Animator component")) };
        let p = c.fields.pptr("m_Avatar").unwrap_or_default();
        if p.file_id == props::INSTANCE_FILE {
            return Ok(w.objects.get(&(p.path_id as i32)).and_then(|o| match &o.kind {Kind::Asset(a)=>a.fields.clone(),_=>None}));
        }
        let Some(file) = c.file else { return Ok(None) };
        (file, p)
    };
    let mut files = e.files()?;
    let Some(src) = resolve(&mut files, file, ptr)? else { return Ok(None) };
    Ok(Some(files.decode(src).map_err(anyhow_err)?))
}

/// Whether `animator`'s avatar is humanoid.
pub(super) fn animator_is_human(e: &Engine, animator: i32) -> R<bool> {
    Ok(avatar(e, animator)?.is_some_and(|f| is_human(&f)))
}

pub(super) fn human_scale(e: &Engine, animator: i32) -> R<Option<f32>> {
    Ok(avatar(e, animator)?.filter(is_human)
        .and_then(|f| props::num(props::field(&f, "m_Avatar.m_Human.data.m_Scale")))
        .map(|s| s as f32).filter(|s| s.is_finite() && *s > 0.))
}

pub(super) fn foot_height(e: &Engine, animator: i32, left: bool) -> R<Option<f32>> {
    let Some(avatar) = avatar(e, animator)?.filter(is_human) else { return Ok(None) };
    super::human_pose::lifetime2017::foot_height(&avatar, left)
        .map(Some).ok_or_else(||host("missing humanoid foot axis"))
}

pub(super) fn is_human(avatar: &managed::Fields) -> bool {
    matches!(props::field(avatar, "m_Avatar.m_HumanSkeletonIndexArray"),
        Some(managed::Value::Array(indices)) if !indices.is_empty())
}

/// Avatar-relative transform path of a human bone, through the human
/// skeleton, the avatar skeleton node hash and the TOS path table.
pub(super) fn bone_path(avatar: &managed::Fields, bone: usize) -> Option<&str> {
    // HumanBodyBones is converted at the ABI boundary. The avatar keeps
    // body and the two finger maps in three separate compact tables.
    let (map, index) = match bone {
        0..=24 => ("m_Avatar.m_Human.data.m_HumanBoneIndex", bone),
        25..=39 => ("m_Avatar.m_Human.data.m_LeftHand.data.m_HandBoneIndex", bone - 25),
        40..=54 => ("m_Avatar.m_Human.data.m_RightHand.data.m_HandBoneIndex", bone - 40),
        _ => return None,
    };
    let human_index = super::avatar::slot(avatar, map, index)?;
    let node = super::avatar::slot(avatar, "m_Avatar.m_HumanSkeletonIndexArray", usize::try_from(human_index).ok()?)?;
    let hash = super::avatar::slot(avatar, "m_Avatar.m_AvatarSkeleton.data.m_ID", usize::try_from(node).ok()?)? as u32;
    let Some(managed::Value::Array(tos)) = props::field(avatar, "m_TOS") else { return None };
    tos.iter().find_map(|pair| match pair {
        managed::Value::Struct(p) => {
            let key = props::num(props::field(p, "first"))? as i64 as u32;
            match props::field(p, "second") {
                Some(managed::Value::String(path)) if key == hash => Some(path.as_str()),
                _ => None,
            }
        }
        _ => None,
    })
}

// The serialized StateKey is (unsigned m_StateID, signed m_LayerIndex).
// Animator.GetBehaviours passes fullPathHash, not the short state name.
type StateKey = (u32, i32);

/// Only cache immutable controller data. A previously unloaded script may
/// become available and a previously loaded wrapper may have been destroyed.
struct BehaviourTable {
    source: Source,
    slots: Vec<PPtr>,
    indexed: Vec<PPtr>,
    ranges: HashMap<StateKey, std::ops::Range<usize>>,
}

impl BehaviourTable {
    fn decode(source: Source, fields: &managed::Fields) -> Self {
        let slots: Vec<_> = fields.array("m_StateMachineBehaviours").unwrap_or_default()
            .iter().map(|v| match v {
                managed::Value::PPtr(p) => *p,
                _ => PPtr::default(),
            }).collect();
        let mut table = Self { source, slots, indexed: Vec::new(), ranges: HashMap::new() };
        let Some(desc) = fields.fields("m_StateMachineBehaviourVectorDescription") else {
            return table;
        };
        // StateRange slices the index vector, not the array of successfully
        // loaded objects. Neither indirection may compact empty slots.
        table.indexed = desc.array("m_StateMachineBehaviourIndices").unwrap_or_default()
            .iter().map(|v| match v {
                managed::Value::Int(i) => usize::try_from(*i).ok()
                    .and_then(|i| table.slots.get(i)).copied().unwrap_or_default(),
                _ => PPtr::default(),
            }).collect();
        for pair in desc.array("m_StateMachineBehaviourRanges").unwrap_or_default() {
            let managed::Value::Struct(pair) = pair else { continue };
            let (Some(key), Some(range)) = (pair.fields("first"), pair.fields("second")) else {
                continue;
            };
            let (Some(hash), Some(layer), Some(start), Some(count)) = (
                key.int("m_StateID").and_then(|n| u32::try_from(n).ok()),
                key.int("m_LayerIndex").and_then(|n| i32::try_from(n).ok()),
                range.int("m_StartIndex").and_then(|n| usize::try_from(n).ok()),
                range.int("m_Count").and_then(|n| usize::try_from(n).ok()),
            ) else { continue };
            let Some(end) = start.checked_add(count) else { continue };
            if end <= table.indexed.len() {
                table.ranges.insert((hash, layer), start..end);
            }
        }
        table
    }

    fn pointers(&self, key: Option<StateKey>) -> &[PPtr] {
        match key {
            None => &self.slots,
            Some(key) => self.ranges.get(&key)
                .and_then(|range| self.indexed.get(range.clone())).unwrap_or_default(),
        }
    }

    fn resolve(&self, e: &Engine, vm: &mut Runtime, key: Option<StateKey>) -> R<Vec<i32>> {
        let mut wrappers = Vec::new();
        for &p in self.pointers(key) {
            if !p.is_null() {
                // Loading locks the world and can run managed restoration
                // callbacks. Do not hold world, file or Animator locks here.
                wrappers.push(loader::load_pptr(e, vm, self.source.file, p)?);
            }
        }
        let world = e.world()?;
        Ok(wrappers.iter().filter_map(|v| world.try_id(v)).collect())
    }
}

fn behaviours(e: &Engine, vm: &mut Runtime, id: i32, key: Option<StateKey>) -> R<Vec<i32>> {
    // Re-evaluate the binding before consulting the cache. Override controllers
    // replace clips, but their behaviour table belongs to the base controller.
    let source = if prepare(e, id)? {
        Some(e.animators()?.instances[&id].source)
    } else {
        None
    };
    let cached = extras(e, id, |x| x.cached_behaviours(source))?;
    let Some(source) = source else { return Ok(Vec::new()) };
    let table = if let Some(table) = cached {
        table
    } else {
        let fields = e.files()?.decode(source).map_err(anyhow_err)?;
        let table = Arc::new(BehaviourTable::decode(source, &fields));
        extras(e, id, |x| x.behaviours = Some(table.clone()))?;
        table
    };
    callbacks::receivers(e, vm, id, &table, key)
}

#[cfg(test)]
mod behaviour_tests;

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    legacy_parameters(vm, e);
    on(vm, e, ANIMATOR, &["get_applyRootMotion"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(props::get_num(e, id, "m_ApplyRootMotion", 0.)? != 0.))
    });
    on(vm, e, ANIMATOR, &["set_applyRootMotion"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let enabled = crate::native::math::bool_arg(&a[1])?;
        if enabled != (props::get_num(e, id, "m_ApplyRootMotion", 0.)? != 0.) {
            props::update_fields(e, id, |f| props::set_field(f, "m_ApplyRootMotion", managed::Value::Bool(enabled)))?;
            let mut animators = e.animators()?;
            animators.instances.remove(&id);
            animators.root_outputs.remove(&id);
        }
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["get_hasRootMotion"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let has = prepare(e, id)? && e.animators()?.instances[&id].motion.trajectories.iter().flatten().any(|t| t.has_root);
        Ok(boolean(has))
    });
    on(vm, e, ANIMATOR, &["get_gravityWeight"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::F32(root_motion::output(e,id)?.delta.gravity)))
    });
    on(vm, e, ANIMATOR, &["get_logWarnings"], 0, false, |_, _, _| Ok(boolean(true)));
    on(vm, e, ANIMATOR, &["get_isInitialized"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(prepare(e, id)?))
    });
    on(vm, e, ANIMATOR, &["get_isHuman"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(avatar(e, id)?.is_some_and(|f| is_human(&f))))
    });
    for name in ["get_deltaPosition_Injected", "INTERNAL_get_deltaPosition"] {
        on(vm, e, ANIMATOR, &[name], 1, false, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            e.layouts.put_vec3(vm, &a[1], root_motion::output(e, id)?.delta.position)?;
            Ok(None)
        });
    }
    for name in ["get_deltaRotation_Injected", "INTERNAL_get_deltaRotation"] {
        on(vm, e, ANIMATOR, &[name], 1, false, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            e.layouts.put_quat(vm, &a[1], root_motion::output(e, id)?.delta.rotation)?;
            Ok(None)
        });
    }
    for name in ["get_pivotPosition_Injected", "INTERNAL_get_pivotPosition"] {
        on(vm, e, ANIMATOR, &[name], 1, false, |e, vm, a| {
            let p = {
                let w = e.world()?;
                let tr = w.transform_of(w.owner(w.id(&a[0])?)?)?;
                w.world_position(tr)?
            };
            e.layouts.put_vec3(vm, &a[1], p)?;
            Ok(None)
        });
    }
    // In older modules GetBoneTransform forwards the enum unchanged.
    // Later wrappers call HumanTrait.GetBoneIndexFromMono themselves.
    on(vm, e, ANIMATOR, &["GetBoneTransformInternal"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let bone = a[1].as_i32()?;
        let index = native_role(e,vm,bone)?;
        let Some(avatar) = avatar(e, id)? else { return Ok(Some(Value::Null)) };
        let Some(path) = index.and_then(|b| bone_path(&avatar, b)) else { return Ok(Some(Value::Null)) };
        let w = e.world()?;
        let root = w.transform_of(w.owner(id)?)?;
        let found = if path.is_empty() { Some(root) } else { w.find_child(root, path) };
        Ok(Some(w.wrapper_opt(found)))
    });

    // ---- IK and look-at goals ----
    on(vm, e, ANIMATOR, &["SetGoalPosition_Injected"], 2, false, |e, vm, a| {
        let (id, g, p) = (e.world()?.id(&a[0])?, goal(&a[1])?, e.layouts.vec3(vm, &a[2])?);
        extras(e, id, |x| { x.goal_position[g] = p; x.goal_position_set[g] = true; })
    }.map(|_| None));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_SetIKPositionInternal"], 3, true, |e, vm, a| {
        let (id, g, p) = (e.world()?.id(&a[0])?, goal(&a[1])?, e.layouts.vec3(vm, &a[2])?);
        extras(e, id, |x| { x.goal_position[g] = p; x.goal_position_set[g] = true; })
    }.map(|_| None));
    on(vm, e, ANIMATOR, &["SetGoalRotation_Injected"], 2, false, |e, vm, a| {
        let (id, g, q) = (e.world()?.id(&a[0])?, goal(&a[1])?, e.layouts.quat(vm, &a[2])?);
        extras(e, id, |x| { x.goal_rotation[g] = q; x.goal_rotation_set[g] = true; })
    }.map(|_| None));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_SetIKRotationInternal"], 3, true, |e, vm, a| {
        let (id, g, q) = (e.world()?.id(&a[0])?, goal(&a[1])?, e.layouts.quat(vm, &a[2])?);
        extras(e, id, |x| { x.goal_rotation[g] = q; x.goal_rotation_set[g] = true; })
    }.map(|_| None));
    for (names, rotation) in [(&["SetGoalWeightPosition", "SetIKPositionWeightInternal"][..], false), (&["SetGoalWeightRotation", "SetIKRotationWeightInternal"][..], true)] {
        on(vm, e, ANIMATOR, names, 2, false, move |e, _, a| {
            let (id, g, w) = (e.world()?.id(&a[0])?, goal(&a[1])?, f32_arg(&a[2])?.clamp(0.0, 1.0));
            extras(e, id, |x| if rotation { x.goal_rotation_weight[g] = w } else { x.goal_position_weight[g] = w })?;
            Ok(None)
        });
    }
    on(vm, e, ANIMATOR, &["SetLookAtPositionInternal_Injected"], 1, false, |e, vm, a| {
        let (id, p) = (e.world()?.id(&a[0])?, e.layouts.vec3(vm, &a[1])?);
        extras(e, id, |x| x.look_at = p)
    }.map(|_| None));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_SetLookAtPositionInternal"], 2, true, |e, vm, a| {
        let (id, p) = (e.world()?.id(&a[0])?, e.layouts.vec3(vm, &a[1])?);
        extras(e, id, |x| x.look_at = p)
    }.map(|_| None));
    on(vm, e, ANIMATOR, &["SetLookAtWeightInternal"], 5, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let mut w = [0f32; 5];
        for (i, v) in w.iter_mut().enumerate() {
            *v = f32_arg(&a[i + 1])?.clamp(0.0, 1.0);
        }
        extras(e, id, |x| x.look_at_weights = w)?;
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["IsInIKPass", "CheckIfInIKPassInternal"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(extras(e,id,|x| x.ik_stream.is_some())?))
    });

    on(vm, e, ANIMATOR, &["MatchTarget_Injected"], 6, false, root_match::request);
    on(vm, e, ANIMATOR, &["MatchTarget_Injected"], 7, false, root_match::request);
    // 2017.4 MethodDef 327: static self precedes the same six arguments.
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_MatchTarget"], 7, true, root_match::request);
    on(vm, e, ANIMATOR, &["InterruptMatchTarget"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let complete = crate::native::math::bool_arg(&a[1])?;
        if let Some(query) = e.animators()?.instances.get_mut(&id).and_then(|i| i.root_query.as_mut()) {
            query.interrupt(complete);
        }
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["get_isMatchingTarget"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(e.animators()?.instances.get(&id).is_some_and(|i| i.root_query.is_some_and(|q| q.matching.is_some()))))
    });

    // ---- Recorder: modes and time; recorded frames are not replayed ----
    on(vm, e, ANIMATOR, &["StartRecording"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let start = e.clock()?.time as f32;
        extras(e, id, |x| { x.recording = true; x.playback = false; x.recorder_start = Some(start); x.recorder_stop = None; })?;
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["StopRecording"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let stop = e.clock()?.time as f32;
        extras(e, id, |x| { x.recording = false; x.recorder_stop = Some(stop); })?;
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["StartPlayback"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        extras(e, id, |x| { x.playback = true; x.recording = false; x.playback_time = 0.0; })?;
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["StopPlayback"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        extras(e, id, |x| x.playback = false)?;
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["get_playbackTime"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::F32(extras(e, id, |x| if x.playback { x.playback_time } else { -1.0 })?)))
    });
    on(vm, e, ANIMATOR, &["set_playbackTime"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let t = f32_arg(&a[1])?;
        extras(e, id, |x| x.playback_time = t)?;
        Ok(None)
    });

    // ---- State-machine behaviours ----
    on(vm, e, ANIMATOR, &["GetBehaviour"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let want = vm.type_of_object(&a[1])?.ok_or_else(|| host("GetBehaviour requires a type"))?;
        for b in behaviours(e, vm, id, None)? {
            let (wrapper, ty) = { let w = e.world()?; let o = w.obj(b)?; (o.wrapper.object(), o.ty.clone()) };
            if crate::player_resources::derives(vm, &ty, &want).map_err(anyhow_err)? {
                return Ok(Some(Value::Object(wrapper)));
            }
        }
        Ok(Some(Value::Null))
    });
    on(vm, e, ANIMATOR, &["InternalGetBehaviours"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let want = vm.type_of_object(&a[1])?.ok_or_else(|| host("GetBehaviours requires a type"))?;
        let mut found = Vec::new();
        for b in behaviours(e, vm, id, None)? {
            let (wrapper, ty) = { let w = e.world()?; let o = w.obj(b)?; (o.wrapper.object(), o.ty.clone()) };
            if crate::player_resources::derives(vm, &ty, &want).map_err(anyhow_err)? {
                found.push(Value::Object(wrapper));
            }
        }
        let element = e.managed_type(vm, "UnityEngine.ScriptableObject")?;
        Ok(Some(Value::Object(vm.new_array(element, found)?)))
    });
    // Behaviours of one state: the controller's behaviour ranges by
    // (state full-path hash, layer) index into m_StateMachineBehaviours.
    on(vm, e, ANIMATOR, &["InternalGetBehavioursByKey"], 3, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let (hash, layer) = (a[1].as_i32()? as u32, a[2].as_i32()?);
        let want = vm.type_of_object(&a[3])?.ok_or_else(|| host("GetBehaviours requires a type"))?;
        let mut found = Vec::new();
        for b in behaviours(e, vm, id, Some((hash, layer)))? {
            let (wrapper, ty) = {
                let w = e.world()?;
                let o = w.obj(b)?;
                (o.wrapper.object(), o.ty.clone())
            };
            if crate::player_resources::derives(vm, &ty, &want).map_err(anyhow_err)? {
                found.push(Value::Object(wrapper));
            }
        }
        // StateMachineBehaviour[] is also a ScriptableObject[] (2019).
        let element = e.managed_type(vm, "UnityEngine.StateMachineBehaviour")?;
        Ok(Some(Value::Object(vm.new_array(element, found)?)))
    });
    // The graph standing for the Animator's own controller graph.
    for (name, arity, is_static) in [("GetCurrentGraph", 1usize, false), ("INTERNAL_CALL_InternalGetCurrentGraph", 2, true)] {
        on(vm, e, ANIMATOR, &[name], arity, is_static, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let h = crate::native::bind::playables::owned_graph(id, "Animator", true)?;
            crate::native::bind::playables::put_handle_value(vm, &a[arity], h)?;
            Ok(None)
        });
    }
    on(vm, e, ANIMATOR, &["ClearInternalControllerPlayable"], 0, false, |_, _, _| Ok(None));
    on(vm, e, ANIMATOR, &["EvaluateController"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        super::update(e, vm, id, crate::native::math::f32_arg(&a[1])?)?;
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["GetStats"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let text = if prepare(e, id)? {
            let layers = e.animators()?.instances[&id].motion.controller.layers.len();
            let behaviours = behaviours(e, vm, id, None)?.len();
            format!("Layers: {layers}\nBehaviours: {behaviours}")
        } else {
            String::new()
        };
        Ok(Some(Value::Object(vm.string(&text)?)))
    });
    on(vm, e, ANIMATOR, &["WriteDefaultValues"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        write_default_values(e, vm, id)?;
        Ok(None)
    });
    install_more(vm, e);
}

/// Restore the captured hierarchy without consuming pending transitions,
/// rewinding playback, or stepping time. Scripts can re-enter animation
/// during pose notification, so release the instance lock before applying.
pub(super) fn write_default_values(e: &Engine, vm: &mut Runtime, id: i32) -> R<()> {
    if !prepare(e, id)? {
        return Ok(());
    }
    let go = e.world()?.owner(id)?;
    let (motion, values) = {
        let mut animators = e.animators()?;
        let instance = animators.instances.get_mut(&id)
            .ok_or_else(|| host("Animator component released"))?;
        let motion = instance.motion.clone();
        instance.mixer.capture(e, vm, go, &motion)?;
        let pose = instance.mixer.bound_defaults(&motion);
        (motion, pose)
    };
    super::pose::apply(e, vm, go, &motion.script_types, &values)
}

/// Native Humanoid indices of each AvatarIKGoal (feet, hands) and AvatarIKHint
/// (knees, elbows).
const GOAL_BONES: [usize; 4] = [5, 6, 18, 19];
const HINT_BONES: [usize; 4] = [3, 4, 16, 17];

/// The world transform of a human bone of the Animator's avatar.
fn bone(e: &Engine, id: i32, bone: usize) -> R<Option<(Vec3, Quat)>> {
    let Some(avatar) = avatar(e, id)? else { return Ok(None) };
    let Some(path) = bone_path(&avatar, bone) else { return Ok(None) };
    let w = e.world()?;
    let root = w.transform_of(w.owner(id)?)?;
    let Some(tr) = (if path.is_empty() { Some(root) } else { w.find_child(root, path) }) else { return Ok(None) };
    Ok(Some((w.world_position(tr)?, w.world_rotation(tr)?)))
}

fn object_pose(e: &Engine, id: i32) -> R<(Vec3, Quat)> {
    let w = e.world()?;
    let tr = w.transform_of(w.owner(id)?)?;
    Ok((w.world_position(tr)?, w.world_rotation(tr)?))
}

fn goal_position(e: &Engine, id: i32, g: usize) -> R<Vec3> {
    let (set, p) = extras(e, id, |x| (x.goal_position_set[g], x.goal_position[g]))?;
    if set {
        return Ok(p);
    }
    if let Some(s) = extras(e,id,|x|x.ik_stream)? {
        return Ok(stream::controller_ik::goal(e,s,g)?.0);
    }
    Ok(bone(e, id, GOAL_BONES[g])?.map_or(object_pose(e, id)?.0, |b| b.0))
}

fn goal_rotation(e: &Engine, id: i32, g: usize) -> R<Quat> {
    let (set, q) = extras(e, id, |x| (x.goal_rotation_set[g], x.goal_rotation[g]))?;
    if set {
        return Ok(q);
    }
    if let Some(s) = extras(e,id,|x|x.ik_stream)? {
        return Ok(stream::controller_ik::goal(e,s,g)?.1);
    }
    Ok(bone(e, id, GOAL_BONES[g])?.map_or(object_pose(e, id)?.1, |b| b.1))
}

fn hint_position(e: &Engine, id: i32, h: usize) -> R<Vec3> {
    if let Some(p) = extras(e, id, |x| x.hint_position[h])? {
        return Ok(p);
    }
    if let Some(s) = extras(e, id, |x| x.ik_stream)? {
        return stream::controller_ik::hint(e, s, h);
    }
    Ok(bone(e, id, HINT_BONES[h])?.map_or(object_pose(e, id)?.0, |b| b.0))
}

/// Reconstruct the articulated center of mass on supported compact rigs.
fn body_pose(e: &Engine, id: i32) -> R<(Vec3, Quat)> {
    let (p, q) = extras(e, id, |x| (x.body_position, x.body_rotation))?;
    let go = e.world()?.owner(id)?;
    let fallback = if let Some(body) = super::human_pose::lifetime2017::incoming(e, id, go)? {
        let world = e.world()?;
        let root = world.transform_of(go)?;
        (world.world_matrix(root)?.transform_point3(body.position * body.scale),
            world.world_rotation(root)? * body.rotation)
    } else {
        match bone(e, id, 0)? { Some(b) => b, None => object_pose(e, id)? }
    };
    Ok((p.unwrap_or(fallback.0), q.unwrap_or(fallback.1)))
}

fn install_more(vm: &mut Runtime, e: &Shared) {
    // ---- IK goal, hint and body reads ----
    let put_goal_position = |e: &Engine, vm: &mut Runtime, this: &Value, g: &Value, out: &Value| -> R<Option<Value>> {
        let (id, g) = (e.world()?.id(this)?, goal(g)?);
        let p = goal_position(e, id, g)?;
        e.layouts.put_vec3(vm, out, p)?;
        Ok(None)
    };
    on(vm, e, ANIMATOR, &["GetGoalPosition_Injected"], 2, false, move |e, vm, a| put_goal_position(e, vm, &a[0], &a[1], &a[2]));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_GetIKPositionInternal"], 3, true, move |e, vm, a| put_goal_position(e, vm, &a[0], &a[1], &a[2]));
    let put_goal_rotation = |e: &Engine, vm: &mut Runtime, this: &Value, g: &Value, out: &Value| -> R<Option<Value>> {
        let (id, g) = (e.world()?.id(this)?, goal(g)?);
        let q = goal_rotation(e, id, g)?;
        e.layouts.put_quat(vm, out, q)?;
        Ok(None)
    };
    on(vm, e, ANIMATOR, &["GetGoalRotation_Injected"], 2, false, move |e, vm, a| put_goal_rotation(e, vm, &a[0], &a[1], &a[2]));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_GetIKRotationInternal"], 3, true, move |e, vm, a| put_goal_rotation(e, vm, &a[0], &a[1], &a[2]));
    for (names, rotation) in [(&["GetGoalWeightPosition", "GetIKPositionWeightInternal"][..], false), (&["GetGoalWeightRotation", "GetIKRotationWeightInternal"][..], true)] {
        on(vm, e, ANIMATOR, names, 1, false, move |e, _, a| {
            let (id, g) = (e.world()?.id(&a[0])?, goal(&a[1])?);
            Ok(Some(Value::F32(extras(e, id, |x| if rotation { x.goal_rotation_weight[g] } else { x.goal_position_weight[g] })?)))
        });
    }
    let set_hint = |e: &Engine, vm: &mut Runtime, this: &Value, h: &Value, p: &Value| -> R<Option<Value>> {
        let (id, h, p) = (e.world()?.id(this)?, goal(h)?, e.layouts.vec3(vm, p)?);
        extras(e, id, |x| x.hint_position[h] = Some(p))?;
        Ok(None)
    };
    on(vm, e, ANIMATOR, &["SetHintPosition_Injected"], 2, false, move |e, vm, a| set_hint(e, vm, &a[0], &a[1], &a[2]));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_SetIKHintPositionInternal"], 3, true, move |e, vm, a| set_hint(e, vm, &a[0], &a[1], &a[2]));
    let get_hint = |e: &Engine, vm: &mut Runtime, this: &Value, h: &Value, out: &Value| -> R<Option<Value>> {
        let (id, h) = (e.world()?.id(this)?, goal(h)?);
        let p = hint_position(e, id, h)?;
        e.layouts.put_vec3(vm, out, p)?;
        Ok(None)
    };
    on(vm, e, ANIMATOR, &["GetHintPosition_Injected"], 2, false, move |e, vm, a| get_hint(e, vm, &a[0], &a[1], &a[2]));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_GetIKHintPositionInternal"], 3, true, move |e, vm, a| get_hint(e, vm, &a[0], &a[1], &a[2]));
    on(vm, e, ANIMATOR, &["SetHintWeightPosition", "SetIKHintPositionWeightInternal"], 2, false, |e, _, a| {
        let (id, h, w) = (e.world()?.id(&a[0])?, goal(&a[1])?, f32_arg(&a[2])?.clamp(0.0, 1.0));
        extras(e, id, |x| x.hint_weight[h] = w)?;
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["GetHintWeightPosition", "GetHintWeightPositionInternal"], 1, false, |e, _, a| {
        let (id, h) = (e.world()?.id(&a[0])?, goal(&a[1])?);
        Ok(Some(Value::F32(extras(e, id, |x| x.hint_weight[h])?)))
    });
    let get_body = |e: &Engine, vm: &mut Runtime, this: &Value, out: &Value, rotation: bool| -> R<Option<Value>> {
        let id = e.world()?.id(this)?;
        let (p, q) = body_pose(e, id)?;
        if rotation { e.layouts.put_quat(vm, out, q)? } else { e.layouts.put_vec3(vm, out, p)? }
        Ok(None)
    };
    on(vm, e, ANIMATOR, &["get_bodyPositionInternal_Injected"], 1, false, move |e, vm, a| get_body(e, vm, &a[0], &a[1], false));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_GetBodyPositionInternal"], 2, true, move |e, vm, a| get_body(e, vm, &a[0], &a[1], false));
    on(vm, e, ANIMATOR, &["get_bodyRotationInternal_Injected"], 1, false, move |e, vm, a| get_body(e, vm, &a[0], &a[1], true));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_GetBodyRotationInternal"], 2, true, move |e, vm, a| get_body(e, vm, &a[0], &a[1], true));
    let set_body = |e: &Engine, vm: &mut Runtime, this: &Value, v: &Value, rotation: bool| -> R<Option<Value>> {
        let id = e.world()?.id(this)?;
        if rotation {
            let q = e.layouts.quat(vm, v)?;
            extras(e, id, |x| x.body_rotation = Some(q))?;
        } else {
            let p = e.layouts.vec3(vm, v)?;
            extras(e, id, |x| x.body_position = Some(p))?;
        }
        Ok(None)
    };
    on(vm, e, ANIMATOR, &["set_bodyPositionInternal_Injected"], 1, false, move |e, vm, a| set_body(e, vm, &a[0], &a[1], false));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_SetBodyPositionInternal"], 2, true, move |e, vm, a| set_body(e, vm, &a[0], &a[1], false));
    on(vm, e, ANIMATOR, &["set_bodyRotationInternal_Injected"], 1, false, move |e, vm, a| set_body(e, vm, &a[0], &a[1], true));
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_SetBodyRotationInternal"], 2, true, move |e, vm, a| set_body(e, vm, &a[0], &a[1], true));
    let set_bone = |e: &Engine, vm: &mut Runtime, a:&[Value]| -> R<Option<Value>> {
        let id=e.world()?.id(&a[0])?;
        if let Some(s)=extras(e,id,|x|x.ik_stream)?
            && let Some(role)=native_role(e,vm,a[1].as_i32()?)? {
            stream::controller_ik::bone(e,s,role,e.layouts.quat(vm,&a[2])?)?;
        }
        Ok(None)
    };
    on(vm, e, ANIMATOR, &["SetBoneLocalRotationInternal_Injected"], 2, false, set_bone);
    on(vm, e, ANIMATOR, &["INTERNAL_CALL_SetBoneLocalRotationInternal"], 3, true, set_bone);

    // ---- Root motion and its velocities ----
    let root = |e: &Engine, vm: &mut Runtime, this: &Value, out: &Value, rotation: bool| -> R<Option<Value>> {
        let id = e.world()?.id(this)?;
        let target = e.animators()?.root_targets.get(&id).copied();
        let (p, q) = match target {
            Some(pose) => pose,
            None => object_pose(e, id)?,
        };
        if rotation { e.layouts.put_quat(vm, out, q)? } else { e.layouts.put_vec3(vm, out, p)? }
        Ok(None)
    };
    on(vm, e, ANIMATOR, &["get_rootPosition_Injected", "INTERNAL_get_rootPosition"], 1, false, move |e, vm, a| root(e, vm, &a[0], &a[1], false));
    on(vm, e, ANIMATOR, &["get_rootRotation_Injected", "INTERNAL_get_rootRotation"], 1, false, move |e, vm, a| root(e, vm, &a[0], &a[1], true));
    let set_root = |e: &Engine, vm: &mut Runtime, this: &Value, v: &Value, rotation: bool| -> R<Option<Value>> {
        let id = e.world()?.id(this)?;
        // 2019.4 Win64 BE270/BE290 write the same evaluated pose as
        // B8E70/B8FF0 read. During OnAnimatorMove this is distinct from
        // the Transform, including when another listener reads it back.
        {
            let mut animators = e.animators()?;
            if let Some((p, q)) = animators.root_targets.get_mut(&id) {
                if rotation {
                    *q = e.layouts.quat(vm, v)?;
                } else {
                    *p = e.layouts.vec3(vm, v)?;
                }
                return Ok(None);
            }
        }
        let w = e.world()?;
        let tr = w.transform_of(w.owner(id)?)?;
        drop(w);
        if rotation {
            let q = e.layouts.quat(vm, v)?;
            e.world()?.set_world_rotation(tr, q)?;
        } else {
            let p = e.layouts.vec3(vm, v)?;
            e.world()?.set_world_position(tr, p)?;
        }
        Ok(None)
    };
    on(vm, e, ANIMATOR, &["set_rootPosition_Injected", "INTERNAL_set_rootPosition"], 1, false, move |e, vm, a| set_root(e, vm, &a[0], &a[1], false));
    on(vm, e, ANIMATOR, &["set_rootRotation_Injected", "INTERNAL_set_rootRotation"], 1, false, move |e, vm, a| set_root(e, vm, &a[0], &a[1], true));
    for name in ["get_velocity_Injected", "INTERNAL_get_velocity", "get_angularVelocity_Injected", "INTERNAL_get_angularVelocity"] {
        let angular = name.contains("angularVelocity");
        on(vm, e, ANIMATOR, &[name], 1, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            e.layouts.put_vec3(vm, &a[1], root_motion::output(e, id)?.velocity(angular))?;
            Ok(None)
        });
    }
    on(vm, e, ANIMATOR, &["ApplyBuiltinRootMotion"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        root_motion::apply(e, id)?;
        Ok(None)
    });
    // Unity 2019.4 Win64 C0510 rejects indices outside 0..=5 and writes
    // the index and time into the bound controller, without evaluating it.
    on(vm, e, ANIMATOR, &["SetTarget"], 2, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let index = a[1].as_i32()?;
        if !(0..=5).contains(&index) {
            return Ok(None);
        }
        let time = f32_arg(&a[2])?;
        let bound = e.animators()?.instances.contains_key(&id);
        if !bound && !prepare(e, id)? {
            return Ok(None);
        }
        let mut animators = e.animators()?;
        let instance = animators.instances.get_mut(&id).ok_or_else(|| host("Animator released"))?;
        if index != 0 {
            instance.root_query = None;
            e.warn(format!("Animator.SetTarget: AvatarTarget {index} is not evaluated"));
        } else if time.is_finite() {
            instance.set_root_target(time);
        } else {
            instance.root_query = None;
            e.warn("Animator.SetTarget: non-finite normalized time");
        }
        Ok(None)
    });
    for (names, rotation) in [(&["get_targetPosition_Injected", "INTERNAL_get_targetPosition"][..], false), (&["get_targetRotation_Injected", "INTERNAL_get_targetRotation"][..], true)] {
        on(vm, e, ANIMATOR, names, 1, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            // Before a valid evaluation use the initialized output fields
            // (2019.4 B369A..B36E0), never another Animator's target.
            let (p, q) = e.animators()?.instances.get(&id)
                .and_then(|i| i.root_query?.pose)
                .unwrap_or((Vec3::ZERO, Quat::IDENTITY));
            if rotation { e.layouts.put_quat(vm, &a[1], q)? } else { e.layouts.put_vec3(vm, &a[1], p)? }
            Ok(None)
        });
    }
    on(vm, e, ANIMATOR, &["get_isRootPositionOrRotationControlledByCurves"], 0, false, |_, _, _| Ok(boolean(false)));
    on(vm, e, ANIMATOR, &["IsBoneTransform"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let Some(target) = e.world()?.try_id(&a[1]) else { return Ok(boolean(false)) };
        let Some(avatar) = avatar(e, id)? else { return Ok(boolean(false)) };
        let w = e.world()?;
        let root = w.transform_of(w.owner(id)?)?;
        let found = (0..55).filter_map(|b| bone_path(&avatar, b)).any(|path| {
            let tr = if path.is_empty() { Some(root) } else { w.find_child(root, path) };
            tr == Some(target)
        });
        Ok(boolean(found))
    });

    // ---- Recorder times ----
    on(vm, e, ANIMATOR, &["get_recorderStartTime", "GetRecorderStartTime"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::F32(extras(e, id, |x| x.recorder_start.unwrap_or(-1.0))?)))
    });
    on(vm, e, ANIMATOR, &["get_recorderStopTime", "GetRecorderStopTime"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::F32(extras(e, id, |x| x.recorder_stop.unwrap_or(-1.0))?)))
    });
    on(vm, e, ANIMATOR, &["set_recorderStartTime"], 1, false, |e, _, a| {
        let (id, t) = (e.world()?.id(&a[0])?, f32_arg(&a[1])?);
        extras(e, id, |x| x.recorder_start = Some(t))?;
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["set_recorderStopTime"], 1, false, |e, _, a| {
        let (id, t) = (e.world()?.id(&a[0])?, f32_arg(&a[1])?);
        extras(e, id, |x| x.recorder_stop = Some(t))?;
        Ok(None)
    });
    // AnimatorRecorderMode: Offline 0, Playback 1, Record 2.
    on(vm, e, ANIMATOR, &["get_recorderMode"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::I32(extras(e, id, |x| if x.playback { 1 } else if x.recording { 2 } else { 0 })?)))
    });

    // On newer players the deprecated C# property forwards to the renamed
    // getter/setter. Do not create a second, diverging serialized field.
    let keep_field = if e.managed_type_if_loaded(vm, ANIMATOR).ok().flatten()
        .is_some_and(|ty| vm.find_method(ty.assembly, ANIMATOR, "get_keepAnimatorStateOnDisable", 0).is_ok())
    {
        "m_KeepAnimatorStateOnDisable"
    } else {
        "m_KeepAnimatorControllerStateOnDisable"
    };
    props::table(vm, e, ANIMATOR, &[
        ("cullingMode", "m_CullingMode", props::P::Int(0)),
        ("linearVelocityBlending", "m_LinearVelocityBlending", props::P::Bool(false)),
        ("stabilizeFeet", "m_StabilizeFeet", props::P::Bool(false)),
        ("keepAnimatorControllerStateOnDisable", keep_field, props::P::Bool(false)),
        ("keepAnimatorStateOnDisable", keep_field, props::P::Bool(false)),
        ("writeDefaultValuesOnDisable", "m_WriteDefaultValuesOnDisable", props::P::Bool(false)),
        ("allowConstantClipSamplingOptimization", "m_AllowConstantClipSamplingOptimization", props::P::Bool(true)),
        ("layersAffectMassCenter", "m_LayersAffectMassCenter", props::P::Bool(false)),
        ("feetPivotActive", "m_FeetPivotActive", props::P::Float(1.0)),
        ("fireEvents", "m_FireEvents", props::P::Bool(true)),
        ("logWarnings", "m_LogWarnings", props::P::Bool(true)),
        ("hasTransformHierarchy", "m_HasTransformHierarchy", props::P::Bool(true)),
        ("avatar", "m_Avatar", props::P::Object),
    ]);
    on(vm, e, ANIMATOR, &["OnCullingModeChanged", "OnUpdateModeChanged"], 0, false, |_, _, _| Ok(None));
    // Pivot between the feet (0.5) when the avatar has no pivot curves.
    on(vm, e, ANIMATOR, &["get_pivotWeight"], 0, false, |_, _, _| Ok(Some(Value::F32(0.5))));
    on(vm, e, ANIMATOR, &["get_isOptimizable"], 0, false, |_, _, _| Ok(boolean(false)));
    on(vm, e, ANIMATOR, &["get_humanScale"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::F32(human_scale(e, id)?.unwrap_or(1.0))))
    });
    for (name, left) in [("get_leftFeetBottomHeight", true), ("get_rightFeetBottomHeight", false)] {
        on(vm, e, ANIMATOR, &[name], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(Some(Value::F32(foot_height(e, id, left)?.unwrap_or(0.))))
        });
    }
    on(vm, e, ANIMATOR, &["get_avatarRoot"], 0, false, |e, _, a| {
        let w = e.world()?;
        let tr = w.transform_of(w.owner(w.id(&a[0])?)?)?;
        Ok(Some(w.wrapper(tr)?))
    });
    // OnAnimatorMove is delivered when a script on the object defines it.
    on(vm, e, ANIMATOR, &["get_supportsOnAnimatorMove"], 0, false, |e, vm, a| {
        let go = { let w = e.world()?; w.owner(w.id(&a[0])?)? };
        let comps = e.world()?.go(go)?.components.clone();
        let receivers = crate::native::lifecycle::receivers(e, vm, "OnAnimatorMove")?;
        Ok(boolean(comps.iter().any(|c| receivers.contains(c))))
    });
}
// The early Animator API pairs by-ref static setters with direct value
// getters. Both the string and integer overloads address the same channel.
fn legacy_parameters(vm: &mut Runtime, e: &Shared) {
    for (setter, getter, rot) in [
        ("INTERNAL_CALL_SetQuaternionString", "GetQuaternionString", true),
        ("INTERNAL_CALL_SetQuaternionID", "GetQuaternionID", true),
        ("INTERNAL_CALL_SetVectorString", "GetVectorString", false),
        ("INTERNAL_CALL_SetVectorID", "GetVectorID", false),
    ] {
        for (name, set) in [(setter, true), (getter, false)] {
            on(vm, e, ANIMATOR, &[name], if set {3} else {1}, set, move |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                let key = match &a[1] {
                    Value::I32(i) => *i as u32,
                    s => crc32(&text(vm, s)?),
                };
                if set {
                    if rot {
                        let q = e.layouts.quat(vm, &a[2])?;
                        extras(e, id, |x| x.rotations.insert(key, q))?;
                    } else {
                        let v = e.layouts.vec3(vm, &a[2])?;
                        extras(e, id, |x| x.vectors.insert(key, v))?;
                    }
                    Ok(None)
                } else if rot {
                    let q = extras(e, id, |x| x.rotations.get(&key).copied().unwrap_or(Quat::IDENTITY))?;
                    e.layouts.new_quat(vm, q).map(Some)
                } else {
                    let v = extras(e, id, |x| x.vectors.get(&key).copied().unwrap_or_default())?;
                    e.layouts.new_vec3(vm, v).map(Some)
                }
            });
        }
    }
    on(vm, e, ANIMATOR, &["get_isInManagerList"], 0, false, |e, _, a| {
        let w = e.world()?;
        let Kind::Component(c) = &w.obj(w.id(&a[0])?)?.kind else {return Err(host("expected Animator"));};
        Ok(boolean(c.enabled && w.active_in_hierarchy(c.go) && w.go(c.go)?.scene != loader::ASSET_SCENE))
    });
    on(vm, e, ANIMATOR, &["get_animatePhysics"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(props::get_num(e, id, "m_UpdateMode", 0.)? == 1.))
    });
    on(vm, e, ANIMATOR, &["set_animatePhysics"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let mode = i64::from(a[1].as_i32()? != 0);
        props::update_fields(e, id, |f| props::set_field(f, "m_UpdateMode", managed::Value::Int(mode)))?;
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["ForceStateNormalizedTime"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let time = f32_arg(&a[1])?;
        if prepare(e, id)? {
            let mut state = e.animators()?;
            let inst = state.instances.get_mut(&id).ok_or_else(|| host("Animator released"))?;
            let motion = &inst.motion;
            inst.playback.change_state(&motion.controller, &|i| motion.length(i, &inst.params),
                crate::animator::StateChange {hash: 0, layer: 0, time, fixed_time: false, fade: None}
            ).map_err(anyhow_err)?;
        }
        Ok(None)
    });
    on(vm, e, ANIMATOR, &["IsControlled"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        if a[1].is_null() || !prepare(e, id)? {return Ok(boolean(false));}
        let (paths, target) = {
            let w = e.world()?;
            let Kind::Component(c) = &w.obj(id)?.kind else {return Err(host("expected Animator"));};
            let Kind::Component(t) = &w.obj(w.id(&a[1])?)?.kind else {return Err(host("expected Transform"));};
            (pose::targets(&w, c.go)?, t.go)
        };
        let state = e.animators()?;
        Ok(boolean(state.instances.get(&id).is_some_and(|inst|
            inst.motion.clips.iter().flatten().any(|clip| clip.bindings.iter()
                .any(|b| paths.get(&b.path) == Some(&target))))))
    });
}

#[derive(Clone)]
pub(super) struct PassWrites {
    pub goals: [(Option<Vec3>,Option<Quat>,f32,f32);4],
    pub hints: [(Option<Vec3>,f32);4],
    pub body: (Option<Vec3>,Option<Quat>),
    pub look: (Vec3,[f32;5]),
}

impl Extras {
    fn ik_writes(&self) -> PassWrites {
        PassWrites {
            goals: std::array::from_fn(|i| (
                self.goal_position_set[i].then_some(self.goal_position[i]),
                self.goal_rotation_set[i].then_some(self.goal_rotation[i]),
                self.goal_position_weight[i], self.goal_rotation_weight[i],
            )),
            hints: std::array::from_fn(|i| (self.hint_position[i], self.hint_weight[i])),
            body: (self.body_position, self.body_rotation),
            look: (self.look_at, self.look_at_weights),
        }
    }

    fn restore_ik(&mut self, s: isize, saved: PassWrites) {
        self.ik_stream = Some(s);
        for (i, (p, q, pw, qw)) in saved.goals.into_iter().enumerate() {
            self.goal_position_set[i] = p.is_some();
            self.goal_rotation_set[i] = q.is_some();
            if let Some(p) = p { self.goal_position[i] = p; }
            if let Some(q) = q { self.goal_rotation[i] = q; }
            self.goal_position_weight[i] = pw;
            self.goal_rotation_weight[i] = qw;
            (self.hint_position[i], self.hint_weight[i]) = saved.hints[i];
        }
        (self.body_position, self.body_rotation) = saved.body;
        (self.look_at, self.look_at_weights) = saved.look;
    }
}

pub(super) fn begin_ik(e:&Engine,id:i32,s:isize)->R<()>{
    extras(e,id,|x| {
        if let Some(previous) = x.ik_stream {
            let saved = x.ik_writes();
            x.ik_stack.push((previous, saved));
        }
        x.ik_stream=Some(s);
        x.goal_position_set=[false;4];
        x.goal_rotation_set=[false;4];
        x.goal_position_weight=[0.;4];
        x.goal_rotation_weight=[0.;4];
        x.hint_position=[None;4];
        x.hint_weight=[0.;4];
        x.look_at_weights=[0.;5];
        x.body_position=None;
        x.body_rotation=None;
    })
}

pub(super) fn end_ik(e:&Engine,id:i32)->R<PassWrites>{
    extras(e,id,|x|{
        let writes = x.ik_writes();
        if let Some((s, outer)) = x.ik_stack.pop() {
            x.restore_ik(s, outer);
        } else {
            x.ik_stream = None;
            x.body_position = None;
            x.body_rotation = None;
        }
        writes
    })
}
