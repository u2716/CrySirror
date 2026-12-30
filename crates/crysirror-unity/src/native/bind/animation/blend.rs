// SPDX-License-Identifier: MPL-2.0
//! One-dimensional Mecanim motions sample adjacent child thresholds at a
//! shared normalized cycle. The compiled leaf duration scales its clip length.
use super::{Motion, Shared, prepare};
use crate::{
    animator::{Binding, Controller, crc32, items},
    managed::{Fields, Value as Field},
    native::{R, host, math::f32_arg, text},
};
use crysirror_dotnet::clr::{Runtime, Value};

use std::collections::HashMap;

type Pose = Vec<(Binding, usize, f32)>;
pub(super) type Values = HashMap<u32, f32>;

pub(super) struct Tree {
    parameter: u32,
    leaves: Vec<Leaf>,
}
struct Leaf {
    threshold: f32,
    slot: usize,
    duration_scale: f32,
    cycle_offset: f32,
}

fn section<'a>(f: &'a Fields, k: &str) -> Option<&'a Fields> {
    let s = f.fields(k)?;
    Some(s.fields("data").unwrap_or(s))
}

pub(super) fn decode(fields: &Fields, c: &mut Controller) -> R<(Values, Vec<Tree>)> {
    let graph = fields
        .fields("m_Controller")
        .ok_or_else(|| host("controller constant"))?;
    let tables = section(graph, "m_DefaultValues");
    let mut values = Values::new();
    if let Some(params) = section(graph, "m_Values") {
        for p in items(params, "m_ValueArray") {
            if p.int("m_Type") != Some(1) {
                continue;
            }
            let id = p.int("m_ID").ok_or_else(|| host("Animator parameter id"))? as u32;
            let i = p
                .int("m_Index")
                .ok_or_else(|| host("Animator parameter index"))? as usize;
            let table = tables.ok_or_else(|| host("Animator defaults missing"))?;
            let value = match table.get("m_FloatValues") {
                Some(Field::Floats(v)) => v.get(i).copied(),
                Some(Field::Array(v)) => v.get(i).and_then(|x| {
                    if let Field::Float(x) = x {
                        Some(*x as f32)
                    } else {
                        None
                    }
                }),
                _ => None,
            }
            .ok_or_else(|| host("Animator float default missing"))?;
            values.insert(id, value);
        }
    }
    let mut trees = Vec::new();
    let machines: Vec<_> = items(graph, "m_StateMachineArray").collect();
    for (layer_index, layer) in items(graph, "m_LayerArray").enumerate() {
        let machine = machines
            .get(layer.int("m_StateMachineIndex").unwrap_or(0) as usize)
            .ok_or_else(|| host("invalid Animator machine"))?;
        for (si, state) in items(machine, "m_StateConstantArray").enumerate() {
            let state_trees: Vec<_> = items(state, "m_BlendTreeConstantArray").collect();
            let overrides = state
                .array("m_BlendTreeConstantIndexArray")
                .unwrap_or_default();
            let sync = layer
                .int("m_StateMachineSynchronizedLayerIndex")
                .unwrap_or(0) as usize;
            let index = match overrides.get(sync) {
                Some(Field::Int(i)) => *i,
                _ if sync == 0 => 0,
                _ => -1,
            };
            let slot = if index >= 0 && !state_trees.is_empty() {
                let t = state_trees
                    .get(index as usize)
                    .ok_or_else(|| host("invalid synchronized Animator layer motion index"))?;
                let nodes: Vec<_> = items(t, "m_NodeArray").collect();
                if nodes.is_empty() {
                    None
                } else {
                    let mut seen = std::collections::HashSet::new();
                    compile_node(&nodes, 0, 0, c.clips.len(), &values, &mut trees, &mut seen)?
                }
            } else {
                None
            };
            c.layers[layer_index].states[si].clip = slot;
        }
    }
    Ok((values, trees))
}

fn compile_node(
    nodes: &[&Fields],
    idx: usize,
    depth: usize,
    clip_count: usize,
    values: &Values,
    trees: &mut Vec<Tree>,
    seen: &mut std::collections::HashSet<usize>,
) -> R<Option<usize>> {
    if depth > 32 || !seen.insert(idx) {
        return Err(host(
            "cyclic, shared or excessively deep Animator blend node",
        ));
    }
    let node = nodes
        .get(idx)
        .ok_or_else(|| host("invalid blend child index"))?;
    let children = node.array("m_ChildIndices").unwrap_or_default();
    if children.is_empty() {
        let slot = node.int("m_ClipID").unwrap_or(-1);
        if slot == -1 || slot == i64::from(u32::MAX) {
            return Ok(None);
        }
        if slot < 0 || slot as usize >= clip_count {
            return Err(host("invalid Animator clip index"));
        }
        return Ok(Some(slot as usize));
    }
    if node.int("m_BlendType") != Some(0) {
        return Err(host(format!(
            "unsupported Animator blend tree mode {:?}",
            node.int("m_BlendType")
        )));
    }
    let thresholds = section(node, "m_Blend1dData").unwrap_or(node);
    let thresholds = match thresholds.get("m_ChildThresholdArray") {
        Some(Field::Floats(v)) => v.clone(),
        Some(Field::Array(v)) => v
            .iter()
            .map(|v| match v {
                Field::Float(f) => Ok(*f as f32),
                _ => Err(host("invalid blend threshold")),
            })
            .collect::<R<Vec<_>>>()?,
        _ => return Err(host("missing 1D blend thresholds")),
    };
    if thresholds.len() != children.len()
        || thresholds.iter().any(|x| !x.is_finite())
        || thresholds.windows(2).any(|x| x[0] >= x[1])
    {
        return Err(host("invalid 1D blend threshold order"));
    }
    let parameter = node
        .int("m_BlendEventID")
        .ok_or_else(|| host("missing 1D blend parameter"))? as u32;
    if !values.contains_key(&parameter) {
        return Err(host("1D blend tree references unknown float parameter"));
    }
    let mut leaves = Vec::new();
    for (child, threshold) in children.iter().zip(thresholds) {
        let Field::Int(child) = child else {
            return Err(host("invalid blend child"));
        };
        let slot = compile_node(
            nodes,
            *child as usize,
            depth + 1,
            clip_count,
            values,
            trees,
            seen,
        )?
        .ok_or_else(|| host("missing 1D blend child motion"))?;
        let child = nodes[*child as usize];
        let duration_scale = if slot >= clip_count {
            1.
        } else {
            if child.bool("m_Mirror") == Some(true) {
                return Err(host("mirrored blend clip requires Humanoid retargeting"));
            }
            let v = child
                .float("m_Duration")
                .ok_or_else(|| host("missing blend child duration"))? as f32;
            if !(v > 0. && v.is_finite()) {
                return Err(host("invalid blend child duration"));
            }
            v
        };
        leaves.push(Leaf {
            threshold,
            slot,
            duration_scale,
            cycle_offset: child.float("m_CycleOffset").unwrap_or(0.) as f32,
        });
    }
    let virtual_slot = clip_count + trees.len();
    trees.push(Tree { parameter, leaves });
    Ok(Some(virtual_slot))
}

impl Tree {
    fn pair(&self, p: &Values) -> (&Leaf, &Leaf, f32) {
        let x = p[&self.parameter];
        let i = self.leaves.partition_point(|leaf| leaf.threshold < x);
        let a = &self.leaves[i.saturating_sub(1)];
        let b = &self.leaves[i.min(self.leaves.len() - 1)];
        let weight = if a.threshold == b.threshold {
            0.
        } else {
            (x - a.threshold) / (b.threshold - a.threshold)
        };
        (a, b, weight.clamp(0., 1.))
    }
}
impl Motion {
    fn visit_default_clips(&self, slot: usize, visit: &mut impl FnMut(usize)) {
        if slot < self.clips.len() {
            visit(slot);
        } else if let Some(tree) = self.trees.get(slot - self.clips.len()) {
            for leaf in &tree.leaves {
                self.visit_default_clips(leaf.slot, visit);
            }
        }
    }

    /// Explicit WriteDefaultValues covers the union of controller bindings,
    /// even when no individual state's write-defaults flag is set. Keep clip
    /// order so transform lanes are committed together and scripts see a
    /// deterministic order. Animator parameters and motion deltas are not
    /// scene properties.
    pub(super) fn bound_channels(&self) -> Vec<super::layers::Channel> {
        let mut seen = std::collections::HashSet::new();
        let mut visited = std::collections::HashSet::new();
        let mut channels = Vec::new();
        for layer in &self.controller.layers {
            for slot in layer.states.iter().filter_map(|state| state.clip) {
                self.visit_default_clips(slot, &mut |i| {
                    if !visited.insert(i) { return; }
                    for b in self.clips[i].iter().flat_map(|clip| &clip.bindings) {
                        if b.class_id != 95 && seen.insert(b.clone()) {
                            channels.extend((0..b.curves).map(|k| (b.clone(), k)));
                        }
                    }
                });
            }
        }
        channels
    }

    pub(super) fn defaulted_channels(&self) -> Vec<Vec<super::layers::Channel>> {
        use crysirror_dotnet::clr::fast_hash::HashMap as FastMap;
        let Some(layer) = self.controller.layers.first() else { return Vec::new() };
        let mut result = vec![Vec::new(); layer.states.len()];
        if layer.states.len() < 2 || !layer.states.iter().any(|s| s.write_defaults) {
            return result;
        }

        // A clip owns all components of a binding together. Binding equality
        // includes the curve count and resolved script, so one bit suffices
        // even for quaternion tracks. Include non-writing states in the union.
        let mut bindings = Vec::new();
        let mut ids = FastMap::<&Binding, usize>::default();
        let mut clips = FastMap::<usize, Vec<usize>>::default();
        for slot in layer.states.iter().filter_map(|s| s.clip) {
            self.visit_default_clips(slot, &mut |i| {
                clips.entry(i).or_insert_with(|| {
                    let mut indices = Vec::new();
                    for b in self.clips[i].iter().flat_map(|clip| &clip.bindings) {
                        // Exclude muscles and root placement, but keep root scale.
                        if b.curves == 0 || b.class_id == 95
                            || (b.path == 0 && b.class_id == 4 && b.attribute != 3)
                        {
                            continue;
                        }
                        indices.push(*ids.entry(b).or_insert_with(|| {
                            bindings.push(b);
                            bindings.len() - 1
                        }));
                    }
                    indices
                });
            });
        }

        // Reuse one coverage mask. Only bindings actually absent from the
        // state's entire blend tree need owned Channel entries in the result.
        let mut covered = vec![0u64; bindings.len().div_ceil(64)];
        for (state, out) in layer.states.iter().zip(&mut result) {
            if !state.write_defaults {
                continue;
            }
            covered.fill(0);
            if let Some(slot) = state.clip {
                self.visit_default_clips(slot, &mut |i| {
                    for &id in &clips[&i] {
                        covered[id / 64] |= 1u64 << (id % 64);
                    }
                });
            }
            for (word, chunk) in covered.iter().zip(bindings.chunks(64)) {
                let mut missing = !*word & (u64::MAX >> (64 - chunk.len()));
                while missing != 0 {
                    let b = chunk[missing.trailing_zeros() as usize];
                    out.extend((0..b.curves).map(|k| (b.clone(), k)));
                    missing &= missing - 1;
                }
            }
        }
        result
    }

    /// Return only contributing AnimationClip slots, combining repeated leaves.
    pub(super) fn clip_weights(
        &self,
        slot: usize,
        p: &Values,
        weight: f32,
        out: &mut Vec<(usize, f32)>,
    ) {
        if weight <= 0. {
            return;
        }
        if let Some(c) = self.clips.get(slot) {
            if c.is_some() {
                if let Some((_, w)) = out.iter_mut().find(|(i, _)| *i == slot) {
                    *w += weight
                } else {
                    out.push((slot, weight))
                }
            }
        } else if let Some(tree) = self.trees.get(slot - self.clips.len()) {
            let (a, b, w) = tree.pair(p);
            self.clip_weights(a.slot, p, weight * (1. - w), out);
            self.clip_weights(b.slot, p, weight * w, out);
        }
    }
    pub(super) fn length(&self, slot: usize, p: &Values) -> Option<f32> {
        if let Some(c) = self.clips.get(slot) {
            return c.as_ref().map(|c| c.duration());
        }
        let t = self.trees.get(slot.checked_sub(self.clips.len())?)?;
        let (a, b, w) = t.pair(p);
        let duration = |l: &Leaf| self.length(l.slot, p).map(|len| len * l.duration_scale);
        if w <= 0. {
            duration(a)
        } else if w >= 1. {
            duration(b)
        } else {
            Some(duration(a)? * (1. - w) + duration(b)? * w)
        }
    }
    // The two sample clocks must follow the same leaf phase and cycle
    // offset as the pose. Blend displacements, never absolute positions.
    pub(super) fn displacement(&self, slot: usize, from: f32, to: f32, p: &Values)
        -> R<Option<super::root_motion::Step>>
    {
        if let Some(c) = self.clips.get(slot) {
            return match (c, &self.trajectories[slot]) {
                (Some(c), Some(track)) => track.displacement(c, from, to).map(Some),
                _ => Ok(None),
            };
        }
        let Some(tree) = self.trees.get(slot - self.clips.len()) else { return Ok(None) };
        let (a, b, weight) = tree.pair(p);
        let length = self.length(slot, p).unwrap_or(0.);
        if length <= 0. { return Ok(None); }
        let sample = |l: &Leaf| {
            let len = self.length(l.slot, p).unwrap_or(0.);
            let clock = |t: f32| (t / length + l.cycle_offset) * len;
            self.displacement(l.slot, clock(from), clock(to), p)
        };
        if weight <= 0. { return sample(a); }
        if weight >= 1. { return sample(b); }
        match (sample(a)?, sample(b)?) {
            (None, None) => Ok(None),
            (a, b) => Ok(Some(a.unwrap_or_default().mix(b.unwrap_or_default(), weight))),
        }
    }

    fn parameter(&self, b: &Binding) -> bool {
        b.class_id == 95 && b.path == 0 && b.curves == 1 && !b.pptr && b.script.is_null()
            && self.defaults.contains_key(&b.attribute)
            && super::clips::AnimatorCurve::classify(b.custom, b.attribute)
                == super::clips::AnimatorCurve::Other
    }

    pub(super) fn parameter_channels(&self) -> Vec<Vec<Binding>> {
        let mut layers: Vec<Vec<Binding>> = self.controller.layers.iter().map(|layer| {
            let mut pending: Vec<_> = layer.states.iter().filter_map(|s| s.clip).collect();
            let mut visited = std::collections::HashSet::new();
            let mut channels = Vec::new();
            while let Some(slot) = pending.pop() {
                if !visited.insert(slot) { continue; }
                if let Some(clip) = self.clips.get(slot) {
                    for b in clip.iter().flat_map(|c| &c.bindings) {
                        if self.parameter(b) && !channels.contains(b) {
                            channels.push(b.clone());
                        }
                    }
                } else if let Some(tree) = self.trees.get(slot - self.clips.len()) {
                    pending.extend(tree.leaves.iter().map(|l| l.slot));
                }
            }
            channels
        }).collect();
        // A weighted upper layer needs a lower-layer value to blend against.
        if let Some((base, upper)) = layers.split_first_mut() {
            for b in upper.iter().flatten() {
                if !base.contains(b) { base.push(b.clone()); }
            }
        }
        layers
    }

    pub(super) fn publish_parameters(&self, pose: &mut Pose, params: &mut Values) {
        pose.retain(|(b, _, value)| {
            if !self.parameter(b) { return true; }
            params.insert(b.attribute, *value);
            false
        });
    }

    pub(super) fn pose(&self, slot: Option<usize>, time: f32, p: &Values, layer: usize) -> Pose {
        // A missing parameter track contributes its declared default *before*
        // either tree blending or cross-fading, even with Write Defaults off.
        let Some(slot) = slot.filter(|&i| i >= self.clips.len()) else {
            let mut pose = slot.and_then(|i| self.clips[i].as_ref())
                .map_or_else(Vec::new, |c| c.bound_pose(time));
            if let Some(channels) = self.curve_parameters.get(layer) {
                for binding in channels {
                    if !pose.iter().any(|(b, _, _)| b == binding) {
                        pose.push((binding.clone(), 0, self.defaults[&binding.attribute]));
                    }
                }
            }
            return pose;
        };
        let Some(tree) = self.trees.get(slot - self.clips.len()) else {
            return Vec::new();
        };
        let (a, b, weight) = tree.pair(p);
        let length = self.length(slot, p).unwrap_or(0.);
        let phase = if length > 0. { time / length } else { 0. };
        let sample = |l: &Leaf| {
            let len = self.length(l.slot, p).unwrap_or(0.);
            self.pose(Some(l.slot), (phase + l.cycle_offset) * len, p, layer)
        };
        if weight <= 0. {
            return sample(a);
        }
        if weight >= 1. {
            return sample(b);
        }
        crate::animator::mix_poses(sample(a), sample(b), &|_| weight)
    }
}
// Native Animator::SetFloatIDDamp, Unity 2017.4 helper RVA 0x7f3e20
// and 2018.2 0x848150; 2019.4 contains the same scalar arithmetic.
// The delta magnitude is used even when supplied by a reversed clock.
fn damp(previous: f32, target: f32, duration: f32, delta: f32) -> f32 {
    if duration > 0. {
        let step = delta.abs();
        previous + (target - previous) * step / (duration + step)
    } else {
        target
    }
}

/// The public Mono and legacy entry points write the same retiming-aware float.
pub(super) fn access_float(
    e: &super::Engine,
    id: i32,
    hash: u32,
    write: bool,
    damped: bool,
    args: &[Value],
) -> R<Option<Value>> {
    if !prepare(e, id)? {
        return Ok(if write { None } else { Some(Value::F32(0.)) });
    }
    let mut state = e.animators()?;
    let instance = state
        .instances
        .get_mut(&id)
        .ok_or_else(|| host("Animator instance"))?;
    let Some(&old) = instance.params.get(&hash) else {
        e.warn(format!("Animator has no float parameter {hash}"));
        return Ok(if write { None } else { Some(Value::F32(0.)) });
    };
    if !write {
        return Ok(Some(Value::F32(old)));
    }
    let target = f32_arg(&args[0])?;
    let value = if damped {
        damp(old, target, f32_arg(&args[1])?, f32_arg(&args[2])?)
    } else {
        target
    };
    if !value.is_finite() {
        return Err(host("non-finite Animator blend parameter"));
    }
    if old != value {
        let before = instance.params.clone();
        instance.params.insert(hash, value);
        let motion = &instance.motion;
        instance
            .playback
            .retime(&motion.controller, &|s| motion.length(s, &before), &|s| {
                motion.length(s, &instance.params)
            });
    }
    Ok(None)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (name, write, damped) in [
        ("GetFloatString", false, false),
        ("GetFloatID", false, false),
        ("SetFloatString", true, false),
        ("SetFloatID", true, false),
        ("SetFloatIDDamp", true, true),
        ("SetFloatStringDamp", true, true),
    ] {
        super::on_twin(
            vm,
            e,
            &[name],
            if damped {
                4
            } else if write {
                2
            } else {
                1
            },
            std::slice::from_ref(&name),
            move |e, vm, a| {
                let id = super::subject(e, vm, &a[0])?;
                let hash = match &a[1] {
                    Value::I32(i) => *i as u32,
                    v => crc32(&text(vm, v)?),
                };
                access_float(e, id, hash, write, damped, &a[2..])
            },
        );
    }
}

#[cfg(test)]
pub(super) fn curve_motion() -> anyhow::Result<Motion> {
    use crate::animator::{Clip, State, Layer};
    use crate::native::bind::props;
    let amplitude = crc32("amplitude");
    let mix = crc32("mix");
    let binding = |id: u32, custom| Field::Struct(Fields(vec![
        ("typeID".into(), Field::Int(95)),
        ("attribute".into(), Field::Int(i64::from(id))),
        ("customType".into(), Field::Int(custom)),
    ]));
    let mut clip = Fields::default();
    props::set_field(&mut clip, "m_MuscleClip.m_StopTime", Field::Float(1.));
    props::set_field(&mut clip, "m_MuscleClip.m_Clip.m_ConstantClip.data", Field::Floats(vec![10., 3.]));
    props::set_field(&mut clip, "m_ClipBindingConstant.genericBindings",
        Field::Array(vec![binding(amplitude, 0), binding(0, 8)]));
    let clip = Clip::decode(&clip)?;
    let mut rest = Fields::default();
    props::set_field(&mut rest, "m_MuscleClip.m_StopTime", Field::Float(1.));
    props::set_field(&mut rest, "m_MuscleClip.m_Clip", Field::Struct(Fields::default()));
    let rest = Clip::decode(&rest)?;
    let controller = Controller {
        names: HashMap::from([(0,"Motion 雪".into())]),
        layers: vec![Layer {
            any_state: Vec::new(),
            default_state: 0, weight: 1.,
            states: vec![State {
                name_id: 1, path_id: 1, full_path_id: 1, speed: 1.,
                clip: Some(2), write_defaults: false, transitions: vec![],
            }],
        }], ..Default::default()
    };
    let mut fields = Fields::default();
    for path in ["m_Controller.m_LayerArray", "m_Controller.m_StateMachineArray"] {
        props::set_field(&mut fields, path, Field::Array(vec![Field::Struct(Fields::default())]));
    }
    props::set_field(&mut fields, "m_Controller.m_StateMachineArray",
        Field::Array(vec![Field::Struct(Fields(vec![("m_StateConstantArray".into(),
            Field::Array(vec![Field::Struct(Fields::default())]))]))]));
    let defaults = Values::from([(amplitude, 2.), (mix, 0.25), (0, 123.)]);
    let leaf = |slot| Leaf { threshold: slot as f32, slot, duration_scale: 1., cycle_offset: 0. };
    let mut motion = Motion {
        layers: super::info::layers(&fields, &controller)?,
        parameters: super::parameters::Table::decode(&fields, &controller, &defaults)?,
        controller, defaults, curve_parameters: vec![],
        trees: vec![Tree { parameter: mix, leaves: vec![leaf(0), leaf(1)] }],
        clips: vec![Some(clip), Some(rest)], trajectories: vec![None, None],
        clip_assets: vec![None, None], channels: Default::default(), script_types: vec![],
    };
    motion.curve_parameters = motion.parameter_channels();
    Ok(motion)
}

#[test]
fn defaulted_channels_match_channel_sets_across_clips_and_trees() -> anyhow::Result<()> {
    use std::collections::HashSet;
    let mut motion = curve_motion()?;
    let binding = |path, attribute, curves| Binding {
        path, attribute, class_id: 4, curves, pptr: false, custom: 0, script: Default::default(),
    };
    // Independent component-level expectations, spanning two full words
    // and a partial word. A track with the same path but a different script
    // or curve count is a different binding.
    let mut first: Vec<_> = (1..=128).map(|path| binding(path, 2, 4)).collect();
    first.push(binding(0, 3, 3));
    let mut scripted = Binding { class_id: 114, ..binding(42, 7, 1) };
    scripted.script.path_id = 1;
    first.push(scripted.clone());
    let mut second = vec![first[63].clone(), first[64].clone(), binding(1, 2, 3)];
    scripted.script.path_id = 2;
    second.push(scripted);
    let channels = |bindings: &[Binding]| -> HashSet<_> {
        bindings.iter().flat_map(|b| (0..b.curves).map(move |k| (b.clone(), k))).collect()
    };
    let a = channels(&first);
    let b = channels(&second);
    first.extend([
        binding(1, 2, 4), binding(0, 1, 3), binding(0, 2, 4), binding(8, 9, 0),
        Binding { class_id: 95, ..binding(2, 0, 1) },
    ]);
    motion.clips[0].as_mut().unwrap().bindings = first;
    motion.clips[1].as_mut().unwrap().bindings = second;
    motion.clips.push(None);
    let leaf = |slot| Leaf { threshold: 0., slot, duration_scale: 1., cycle_offset: 0. };
    // Slot 3 is the existing tree over clips 0 and 1. Slot 4 revisits
    // clip 0 and includes an empty clip as well as the nested tree.
    motion.trees.push(Tree { parameter: 0, leaves: vec![leaf(3), leaf(0), leaf(2)] });
    let base = &mut motion.controller.layers[0];
    let template = base.states[0].clone();
    base.states = [Some(0), Some(1), Some(2), Some(4), None, Some(0)].into_iter()
        .map(|clip| crate::animator::State { clip, write_defaults: true, ..template.clone() })
        .collect();
    let expected = [
        b.difference(&a).cloned().collect::<HashSet<_>>(),
        a.difference(&b).cloned().collect(),
        a.union(&b).cloned().collect(),
        HashSet::new(),
        a.union(&b).cloned().collect(),
        b.difference(&a).cloned().collect(),
    ];
    let actual = motion.defaulted_channels();
    assert_eq!(actual.len(), expected.len());
    for (got, want) in actual.into_iter().zip(expected) {
        assert_eq!(got.len(), want.len(), "no duplicate default writes");
        assert_eq!(got.into_iter().collect::<HashSet<_>>(), want);
    }
    Ok(())
}

#[test]
fn defaulted_channels_include_non_writing_states_but_not_other_layers() -> anyhow::Result<()> {
    let mut motion = curve_motion()?;
    let binding = Binding {
        path: 17, class_id: 4, attribute: 3, script: Default::default(),
        custom: 0, pptr: false, curves: 3,
    };
    motion.clips[0].as_mut().unwrap().bindings = vec![binding.clone()];
    motion.clips[1].as_mut().unwrap().bindings = vec![Binding { path: 18, ..binding.clone() }];
    let mut other = motion.controller.layers[0].clone();
    other.states[0].clip = Some(1);
    motion.controller.layers.push(other);
    let mut state = motion.controller.layers[0].states[0].clone();
    state.clip = Some(0);
    motion.controller.layers[0].states = vec![state.clone()];
    assert_eq!(motion.defaulted_channels(), vec![Vec::new()]);
    state.clip = None;
    motion.controller.layers[0].states.push(state);
    assert_eq!(motion.defaulted_channels(), vec![Vec::new(), Vec::new()]);
    motion.controller.layers[0].states[1].write_defaults = true;
    let result = motion.defaulted_channels();
    assert!(result[0].is_empty());
    assert_eq!(result[1], vec![(binding.clone(), 0), (binding.clone(), 1), (binding, 2)]);
    Ok(())
}

#[test]
fn parameter_curves_blend_defaults_without_affecting_motion_tracks() -> anyhow::Result<()> {
    let amplitude = crc32("amplitude");
    let motion = curve_motion()?;
    assert_eq!(motion.curve_parameters[0].len(), 1);
    let mut values = motion.defaults.clone();
    let mut pose = motion.pose(Some(2), 0., &values, 0);
    motion.publish_parameters(&mut pose, &mut values);
    assert_eq!(values[&amplitude], 8.);
    assert_eq!(values[&0], 123.);
    assert_eq!(pose.len(), 1);
    assert_eq!(pose[0].0.custom, 8);
    let mut empty = motion.pose(None, 0., &values, 0);
    motion.publish_parameters(&mut empty, &mut values);
    assert!(empty.is_empty());
    assert_eq!(values[&amplitude], 2.);
    Ok(())
}
