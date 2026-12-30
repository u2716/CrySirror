// SPDX-License-Identifier: MPL-2.0
use super::{Engine, R, Shared, prepare};
use crate::{
    animator::{Binding, mix_poses},
    managed::{Fields, Value as Field},
    native::{host, math::f32_arg},
};
use crysirror_dotnet::clr::{Runtime, Value};
use std::collections::HashMap;

type Pose = Vec<(Binding, usize, f32)>;
pub(super) type Channel = (Binding, usize);
pub(super) struct Mask {
    additive: bool,
    paths: HashMap<u32, f32>,
}
impl Mask {
    pub(super) fn read(layer: &Fields) -> R<Self> {
        let mut paths = HashMap::new();
        if let Some(f) = layer.fields("m_SkeletonMask") {
            for val in f
                .fields("data")
                .unwrap_or(f)
                .array("m_Data")
                .unwrap_or_default()
            {
                let Field::Struct(v) = val else {
                    return Err(host("invalid Animator skeleton mask"));
                };
                let path = v
                    .int("m_PathHash")
                    .ok_or_else(|| host("missing mask path"))? as u32;
                let weight =
                    v.float("m_Weight")
                        .ok_or_else(|| host("missing mask weight"))? as f32;
                paths.insert(path, weight.clamp(0., 1.));
            }
        }
        let mode = layer
            .int("(int&)m_LayerBlendingMode")
            .or_else(|| layer.int("m_LayerBlendingMode"))
            .unwrap_or(0);
        Ok(Self {
            additive: mode != 0,
            paths,
        })
    }
    pub(super) fn root_weight(&self) -> f32 {
        if self.paths.is_empty() { 1. } else { self.paths.get(&0).copied().unwrap_or(0.) }
    }
    fn weight(&self, b: &Binding) -> f32 {
        if self.paths.is_empty() {
            1.
        } else {
            self.paths.get(&b.path).copied().unwrap_or(0.)
        }
    }
}

/// The full paths and script keys belong to the controller, not the actor.
/// Per-state lists retain only offsets into the shared lane table.
pub(super) struct Channels {
    lanes: Box<[Channel]>,
    by_state: Vec<Vec<usize>>,
}

impl super::Motion {
    fn channels(&self) -> &Channels {
        self.channels.get_or_init(|| {
            let lanes = self.bound_channels().into_boxed_slice();
            let indices: HashMap<_, _> = lanes.iter().enumerate().map(|(i, c)| (c, i)).collect();
            let by_state = self.defaulted_channels().into_iter().map(|channels| {
                channels.iter().map(|c| indices[c]).collect()
            }).collect();
            Channels { lanes, by_state }
        })
    }
}

#[derive(Default)]
enum Defaults {
    #[default]
    Empty,
    // Only needed between a clip override and its first sample. Do not
    // recapture the previous clip's output as the new default.
    Remap(HashMap<Channel, Option<f32>>),
    Ready(Box<[Option<f32>]>),
}

#[derive(Default)]
pub(super) struct Mixer {
    pub weights: Vec<f32>,
    rest: HashMap<Channel, Option<f32>>,
    defaults: Defaults,
}

impl Mixer {
    pub(super) fn rebind(&mut self, old: &super::Motion, new: &super::Motion) {
        let before = &old.script_types;
        let after = &new.script_types;
        if before != after {
            self.rest = Self::renumber(std::mem::take(&mut self.rest), before, after);
        }
        let previous = match std::mem::take(&mut self.defaults) {
            Defaults::Empty => return,
            Defaults::Ready(values) => {
                if before == after && old.channels().lanes == new.channels().lanes {
                    self.defaults = Defaults::Ready(values);
                    return;
                }
                old.channels().lanes.iter().cloned().zip(values.iter().copied()).collect()
            }
            Defaults::Remap(table) => table,
        };
        self.defaults = Defaults::Remap(if before == after {
            previous
        } else {
            Self::renumber(previous, before, after)
        });
    }

    fn renumber(from: HashMap<Channel, Option<f32>>, old: &[String], new: &[String]) -> HashMap<Channel, Option<f32>> {
        let mut out = HashMap::new();
        for ((mut b, channel), v) in from {
            if !b.script.is_null() {
                let i = b.script.path_id.saturating_sub(1) as usize;
                let Some(slot) = old
                    .get(i)
                    .and_then(|name| new.iter().position(|n| n == name))
                else {
                    continue;
                };
                b.script.path_id = (slot + 1) as i64;
            }
            out.insert((b, channel), v);
        }
        out
    }

    /// Capture every bound scene property before this owner writes its first pose.
    pub(super) fn capture(&mut self, e: &Engine, vm: &mut Runtime, go: i32, m: &super::Motion) -> R<()> {
        if matches!(self.defaults, Defaults::Ready(_)) {
            return Ok(());
        }
        let lanes = &m.channels().lanes;
        let values = if lanes.is_empty() {
            Vec::new()
        } else if let Defaults::Remap(old) = &self.defaults {
            let missing: Vec<_> = lanes.iter().filter(|c| !old.contains_key(*c)).cloned().collect();
            let mut fresh = super::pose::rest(e, vm, go, &m.script_types, &missing)?.into_iter();
            lanes.iter().map(|c| match old.get(c) {
                Some(v) => Ok(*v),
                None => fresh.next().ok_or_else(|| host("missing Animator default lane")),
            }).collect::<R<Vec<_>>>()?
        } else {
            super::pose::rest(e, vm, go, &m.script_types, lanes)?
        };
        self.defaults = Defaults::Ready(values.into_boxed_slice());
        Ok(())
    }

    pub(super) fn bound_defaults(&self, m: &super::Motion) -> Pose {
        if matches!(self.defaults, Defaults::Empty) {
            return Vec::new();
        }
        m.channels().lanes.iter().enumerate().filter_map(|(i, key)| {
            let v = match &self.defaults {
                Defaults::Ready(values) => values[i]?,
                Defaults::Remap(old) => old.get(key).copied().flatten()?,
                Defaults::Empty => return None,
            };
            Some((key.0.clone(), key.1, v))
        }).collect()
    }

    pub(super) fn write_defaults(&self, m: &super::Motion, state: usize, pose: &mut Pose) {
        let Defaults::Ready(values) = &self.defaults else { return };
        let channels = m.channels();
        for &i in channels.by_state.get(state).into_iter().flatten() {
            if let Some(v) = values[i] {
                let (binding, k) = &channels.lanes[i];
                pose.push((binding.clone(), *k, v));
            }
        }
    }

    pub(super) fn new(c: &crate::animator::Controller) -> Self {
        Self {
            weights: c.layers.iter().map(|l| l.weight).collect(),
            ..Default::default()
        }
    }
    pub(super) fn sample(
        &mut self,
        e: &Engine,
        vm: &mut Runtime,
        go: i32,
        m: &super::Motion,
        layers: Vec<(usize, Pose)>,
    ) -> R<Pose> {
        let mut layers = layers.into_iter();
        let mut sum = layers.next().map(|(_, p)| p).unwrap_or_default();
        let mut unique = std::collections::HashSet::new();
        let mut missing = Vec::new();
        let layers: Vec<_> = layers.collect();
        for (_, pose) in &layers {
            for (b, k, _) in pose {
                let key = (b.clone(), *k);
                if !self.rest.contains_key(&key) && unique.insert(key.clone()) {
                    missing.push(key)
                }
            }
        }
        if !missing.is_empty() {
            let defaults = super::pose::rest(e, vm, go, &m.script_types, &missing)?;
            self.rest.extend(missing.into_iter().zip(defaults));
        }
        if !self.rest.is_empty() {
            let present: std::collections::HashSet<_> =
                sum.iter().map(|(b, k, _)| (b.clone(), *k)).collect();
            for ((b, k), v) in &self.rest {
                if let Some(v) = v
                    && !present.contains(&(b.clone(), *k))
                {
                    sum.push((b.clone(), *k, *v));
                }
            }
        }
        for (layer, pose) in layers {
            let mask = &m.layers[layer].mask;
            if mask.additive {
                return Err(host(
                    "unsupported animation binding: additive layer reference pose",
                ));
            }
            let weight = self.weights[layer];
            sum = mix_poses(sum, pose, &|b| weight * mask.weight(b));
        }
        Ok(sum)
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (method, write) in [("GetLayerWeight", false), ("SetLayerWeight", true)] {
        let twin: &'static str = if write { "SetLayerWeightInternal" } else { "GetLayerWeightInternal" };
        super::on_twin(
            vm,
            e,
            &[method],
            if write { 2 } else { 1 },
            &[twin],
            move |e, vm, a| {
                let id = super::subject(e, vm, &a[0])?;
                let layer = a[1].as_i32()? as usize;
                let ready = prepare(e, id)?;
                if ready {
                    let mut state = e.animators()?;
                    let inst = state
                        .instances
                        .get_mut(&id)
                        .ok_or_else(|| host("Animator released"))?;
                    if let Some(w) = inst.mixer.weights.get_mut(layer) {
                        if !write {
                            return Ok(Some(Value::F32(*w)));
                        }
                        let v = f32_arg(&a[2])?;
                        if !v.is_finite() {
                            return Err(host("non-finite Animator layer weight"));
                        }
                        // Unity 2018.2 controller-playable RVA 0x8355f0
                        // stores the supplied float in every valid layer slot.
                        *w = v;
                        return Ok(None);
                    }
                }
                Ok(if write {
                    None
                } else {
                    Some(Value::F32(if ready { 0. } else { -1. }))
                })
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PPtr;
    #[test]
    fn skeleton_mask_excludes_other_paths_and_scales_layer_weight() {
        let fields = |entries: Vec<(&str, Field)>| {
            Fields(
                entries
                    .into_iter()
                    .map(|(n, v)| (n.to_owned(), v))
                    .collect(),
            )
        };
        let entry = |path, weight| {
            Field::Struct(fields(vec![
                ("m_PathHash", Field::Int(path)),
                ("m_Weight", Field::Float(weight)),
            ]))
        };
        let mask = Mask::read(&fields(vec![(
            "m_SkeletonMask",
            Field::Struct(fields(vec![(
                "data",
                Field::Struct(fields(vec![(
                    "m_Data",
                    Field::Array(vec![entry(123, 0.5), entry(456, 0.)]),
                )])),
            )])),
        )]))
        .unwrap();
        let bind = |path| Binding {
            path,
            attribute: 1,
            class_id: 4,
            script: PPtr::default(),
            pptr: false,
            custom: 0,
            curves: 3,
        };
        let source = vec![(bind(123), 0, 8.), (bind(456), 0, 16.), (bind(789), 0, 32.)];
        let target = vec![
            (bind(123), 0, 16.),
            (bind(456), 0, 32.),
            (bind(789), 0, 64.),
        ];
        let out = mix_poses(source, target, &|b| mask.weight(b) * 0.5);
        assert_eq!(
            out.iter().map(|(_, _, v)| *v).collect::<Vec<_>>(),
            [10., 16., 32.]
        );
    }
}

#[test]
fn owner_defaults_follow_overrides_without_sharing_pose() -> anyhow::Result<()> {
    let lane = |path, class_id, script| Binding {
        path, class_id, attribute: 7, curves: 1, pptr: false, custom: 0,
        script: crate::PPtr { file_id: 0, path_id: script },
    };
    let make = |names: [&str; 2], clips: [Vec<Binding>; 2]| -> anyhow::Result<super::Motion> {
        let mut m = super::blend::curve_motion()?;
        m.script_types = names.map(String::from).into();
        for (clip, bindings) in m.clips.iter_mut().zip(clips) {
            clip.as_mut().unwrap().bindings = bindings;
        }
        let layer = &mut m.controller.layers[0];
        layer.states[0].clip = Some(0);
        layer.states[0].write_defaults = true;
        let mut next = layer.states[0].clone();
        next.clip = Some(1);
        next.write_defaults = false;
        layer.states.push(next);
        Ok(m)
    };
    let a = lane(1, 114, 1);
    let b = lane(2, 114, 2);
    let m = make(["A", "B"], [vec![a.clone(), a.clone(), lane(0, 95, 0)], vec![b.clone()]])?;
    let mut left = Mixer::default();
    let mut right = Mixer::default();
    left.defaults = Defaults::Ready(Box::new([Some(3.), Some(7.)]));
    right.defaults = Defaults::Ready(Box::new([Some(9.), None]));
    assert_eq!(m.channels().lanes.len(), 2);
    assert!(std::ptr::eq(m.channels(), m.channels()));
    let mut pose = Vec::new();
    left.write_defaults(&m, 0, &mut pose);
    assert_eq!(pose, vec![(b.clone(), 0, 7.)]);
    assert_eq!(right.bound_defaults(&m), vec![(a.clone(), 0, 9.)]);

    // Reuse the scripts in different slots, replace one binding, then
    // disable before the first sample of the replacement controller.
    let moved = lane(1, 114, 2);
    let new = make(["B", "A"], [vec![lane(3, 114, 1)], vec![moved.clone()]])?;
    left.rebind(&m, &new);
    assert_eq!(left.bound_defaults(&new), vec![(moved, 0, 3.)]);
    assert_eq!(right.bound_defaults(&m), vec![(a, 0, 9.)]);
    Ok(())
}
