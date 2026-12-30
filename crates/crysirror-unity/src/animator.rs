// SPDX-License-Identifier: MPL-2.0
//! Mecanim playback of Unity 5+ `AnimatorController` (#91) and
//! `AnimationClip` (#74) data without Unity: muscle-clip curves (streamed
//! cubic segments, dense samples and constants) bound through
//! `m_ClipBindingConstant`, controller layers/state machines with exit-time
//! transitions and cross-fades, and `Animator.Play(stateName)`.
//!
//! Generic bindings are reported as (path hash, attribute, class id,
//! script) with their sampled value; [`Binding::ugui`] maps the uGUI
//! properties to [`crate::ugui::NodeState`] fields, and [`path_hash`]
//! resolves a binding path relative to the animator's GameObject.
use crate::managed::{Fields, Value};
use crate::scene6::Scene6;
use crate::ugui::NodeState;
use crate::PPtr;
use anyhow::{Context, Result};
use std::collections::HashMap;

/// CRC-32 (IEEE) as Unity hashes binding paths, attribute names and state
/// names (`Animator.StringToHash`).
pub fn crc32(s: &str) -> u32 {
    let mut c = !0u32;
    for &b in s.as_bytes() {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// Hash of a binding path ("" for the animator's own GameObject).
pub fn path_hash(path: &str) -> u32 {
    if path.is_empty() { 0 } else { crc32(path) }
}

fn data(v: &Value) -> Option<&Fields> {
    match v {
        Value::Struct(f) => Some(f.fields("data").unwrap_or(f)),
        _ => None,
    }
}

pub(crate) fn items<'a>(f: &'a Fields, name: &str) -> impl Iterator<Item = &'a Fields> {
    f.array(name).unwrap_or(&[]).iter().filter_map(data)
}

fn u32s(f: &Fields, name: &str) -> Vec<u32> {
    f.array(name).unwrap_or(&[]).iter().map(|v| if let Value::Int(i) = v { *i as u32 } else { 0 }).collect()
}

fn f32s(f: &Fields, name: &str) -> Vec<f32> {
    match f.get(name) {
        Some(Value::Floats(v)) => v.clone(),
        Some(Value::Array(a)) => a.iter().map(|v| match v { Value::Float(x) => *x as f32, Value::Int(i) => *i as f32, _ => 0. }).collect(),
        _ => Vec::new(),
    }
}

/// One generic binding of a clip.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Binding {
    pub path: u32,
    pub attribute: u32,
    pub class_id: i32,
    pub script: PPtr,
    pub pptr: bool,
    /// Unity's `customType`: how `attribute` names the property.
    pub custom: u8,
    /// Curves this binding consumes (3/4 for transform vectors/quaternions).
    pub curves: usize,
}

/// A uGUI property driven by an animation curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiProperty {
    Active,
    GroupAlpha,
    /// `Graphic.m_Color` component (r, g, b, a) or TMP `m_fontColor`.
    Color(usize),
    AnchoredPosition(usize),
    SizeDelta(usize),
    /// `Transform.m_LocalScale` component.
    Scale(usize),
    Fill,
    RaycastTarget,
}

impl Binding {
    /// The uGUI property of curve `k` (0-based within this binding).
    pub fn ugui(&self, k: usize) -> Option<UiProperty> {
        const TRANSFORM: i32 = 4;
        match (self.class_id, self.attribute) {
            (TRANSFORM, 3) => Some(UiProperty::Scale(k)),
            (TRANSFORM, _) => None,
            (1, a) if a == crc32("m_IsActive") => Some(UiProperty::Active),
            (225, a) if a == crc32("m_Alpha") => Some(UiProperty::GroupAlpha),
            (224, a) => ["m_AnchoredPosition.x", "m_AnchoredPosition.y", "m_SizeDelta.x", "m_SizeDelta.y"]
                .iter()
                .position(|n| crc32(n) == a)
                .map(|i| if i < 2 { UiProperty::AnchoredPosition(i) } else { UiProperty::SizeDelta(i - 2) }),
            (114, a) => {
                for (i, c) in ["r", "g", "b", "a"].iter().enumerate() {
                    if a == crc32(&format!("m_Color.{c}")) || a == crc32(&format!("m_fontColor.{c}")) {
                        return Some(UiProperty::Color(i));
                    }
                }
                if a == crc32("m_RaycastTarget") {
                    Some(UiProperty::RaycastTarget)
                } else {
                    (a == crc32("m_FillAmount")).then_some(UiProperty::Fill)
                }
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct StreamedKey {
    time: f32,
    coeff: [f32; 4],
}

/// Transpose frame-major stream data into contiguous curve ranges. A
/// repeated end offset encodes a channel with no stored keys.
#[derive(Clone, Debug, Default, PartialEq)]
struct StreamedCurves {
    ends: Vec<u32>,
    keys: Vec<StreamedKey>,
    unordered: bool,
}

impl StreamedCurves {
    fn len(&self) -> usize { self.ends.len() }

    fn channels(&self) -> impl Iterator<Item = &[StreamedKey]> {
        let mut start = 0;
        self.ends.iter().map(move |&end| {
            let channel = &self.keys[start..end as usize];
            start = end as usize;
            channel
        })
    }

    fn key_at<'a>(&self, keys: &'a [StreamedKey], time: f32) -> Option<&'a StreamedKey> {
        if keys.len() < 16 || self.unordered {
            keys.iter().rev().find(|key| key.time <= time).or(keys.first())
        } else {
            keys.get(keys.partition_point(|key| key.time <= time).saturating_sub(1))
        }
    }

    fn decode(words: &[u32], count: usize) -> Result<Self> {
        let mut ends = vec![0u32; count];
        let mut rest = words;
        // Validate the complete stream before indexing it in the scatter pass.
        while let [_, n, payload @ ..] = rest {
            let size = (*n as usize).checked_mul(5).context("streamed clip frame overflow")?;
            let (frame, tail) = payload.split_at_checked(size).context("streamed clip key past end")?;
            for key in frame.chunks_exact(5) {
                let n = ends.get_mut(key[0] as usize).context("invalid streamed clip curve index")?;
                *n = n.checked_add(1).context("streamed clip curve too long")?;
            }
            rest = tail;
        }
        let mut total = 0u32;
        for cursor in &mut ends {
            let len = std::mem::replace(cursor, total);
            total = total.checked_add(len).context("streamed clip key count overflow")?;
        }
        let mut keys = vec![StreamedKey::default(); total as usize];
        let mut previous = f32::NEG_INFINITY;
        let mut unordered = false;
        rest = words;
        while let [bits, n, payload @ ..] = rest {
            let time = f32::from_bits(*bits);
            unordered |= time.is_nan() || time < previous;
            previous = time;
            let (frame, tail) = payload.split_at(*n as usize * 5);
            for key in frame.chunks_exact(5) {
                let cursor = &mut ends[key[0] as usize];
                keys[*cursor as usize] = StreamedKey {
                    time,
                    coeff: [key[1], key[2], key[3], key[4]].map(f32::from_bits),
                };
                *cursor += 1;
            }
            rest = tail;
        }
        Ok(Self { ends, keys, unordered })
    }
}

/// A decoded `AnimationClip`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub name: String,
    pub start: f32,
    pub stop: f32,
    pub looping: bool,
    /// Baking vertical motion into the pose drives Animator.gravityWeight.
    pub(crate) bake_height: bool,
    /// Root axes projected out of a generic pose and the position to
    /// leave in the skeleton when there is no separate Motion track.
    pub(crate) root_position: Option<([bool; 3], [f32; 3])>,
    pub bindings: Vec<Binding>,
    streamed: StreamedCurves,
    dense_frames: usize,
    dense_curves: usize,
    dense_rate: f32,
    dense_begin: f32,
    dense: Vec<f32>,
    constant: Vec<f32>,
    /// Objects the reference curves select by index.
    pub(crate) objects: Vec<PPtr>,
    /// The sampled value of each entry of `objects`.
    pub(crate) object_values: Vec<f32>,
    /// Positions of the reference curves among the stored curves.
    reference_curves: Vec<usize>,
    /// First stored curve of each rotation kept as Euler angles.
    euler_curves: Vec<usize>,
}

/// UnityPlayer ClipMuscleConstant (2019.4 x64 D0FFA0, D0FFF0,
/// D0FF70). The signed -1 sentinel means absent. Slot zero is valid.
/// The human range includes IK targets and translation DOFs, not just
/// muscle keys. Runtime-created clips without an index use their bindings.
pub(crate) const INDEX_FLAGS: &str = "crysirror:motionIndexFlags";

pub(crate) fn index_flags(index: &Value) -> Option<i64> {
    let Value::Array(slots) = index else { return None };
    if slots.len() < 14 { return None; }
    let mut flags = 0;
    for (i, slot) in slots.iter().enumerate() {
        let Value::Int(offset) = slot else { return None };
        if *offset != -1 {
            flags |= match i { 0..=6 => 1, 7..=13 => 2, _ => 4 };
        }
    }
    Some(flags)
}

pub(crate) fn motion_flags(fields: &Fields) -> Option<i64> {
    let motion = fields.fields("m_MuscleClip")?;
    motion.int(INDEX_FLAGS).or_else(|| index_flags(motion.get("m_IndexArray")?))
}

#[test]
fn cold_motion_flags_include_feet_and_translation_dofs() {
    let mut slots = vec![Value::Int(-1); 200];
    assert_eq!(index_flags(&Value::Array(slots.clone())), Some(0));
    for (i, expected) in [(0,1),(6,1),(7,2),(13,2),(14,4),(41,4),(42,4),(199,4)] {
        slots[i] = Value::Int(0);
        assert_eq!(index_flags(&Value::Array(slots.clone())), Some(expected));
        slots[i] = Value::Int(-1);
    }
    assert_eq!(index_flags(&Value::Array(vec![Value::Int(0);13])),None);
    slots[10] = Value::Bool(true);
    assert_eq!(index_flags(&Value::Array(slots)),None);
}

/// Immutable curve and retargeting data in Unity's ClipMuscleConstant.
/// The wrapper exposes scalar motion properties and average speed directly;
/// sampling and descriptor queries read the rest from the serialized source.
pub(crate) fn curve_payload(name: &str) -> bool {
    matches!(name,
        "m_Clip" | "m_IndexArray" | "m_ValueArrayDelta" | "m_ValueArrayReferencePose"
        | "m_DeltaPose" | "m_StartX" | "m_StopX" | "m_LeftFootStartX" | "m_RightFootStartX")
}

// ClipMuscleConstant (2019.4 Win64 D0A8AB..D0ABAB, D11290).
// KeepOriginal subtracts the authored start from the motion trajectory.
// Projection runs on the body in Animator space, before converting to TRS.
// Rotation extraction and foot-based projection require different frames.
fn root_position(m: &Fields) -> Option<([bool; 3], [f32; 3])> {
    let xz = !m.bool("m_LoopBlendPositionXZ")?;
    let y = !m.bool("m_LoopBlendPositionY")?;
    if !(xz || y)
        || !m.bool("m_LoopBlendOrientation")?
        || m.bool("m_HeightFromFeet") == Some(true)
        || m.bool("m_Mirror") == Some(true)
        || !m.bool("m_StartAtOrigin")?
        || m.bool("m_KeepOriginalOrientation") != Some(true)
        || m.float("m_OrientationOffsetY").unwrap_or(0.) != 0.
    {
        return None;
    }
    let start = m.fields("m_StartX")?.components("t")?;
    let mut neutral = [0.; 3];
    if xz && m.bool("m_KeepOriginalPositionXZ")? {
        neutral[0] = *start.first()?;
        neutral[2] = *start.get(2)?;
    }
    if y {
        if m.bool("m_KeepOriginalPositionY")? {
            neutral[1] = *start.get(1)?;
        }
        neutral[1] -= m.float("m_Level").unwrap_or(0.) as f32;
    }
    neutral
        .iter()
        .all(|v| v.is_finite())
        .then_some(([xz, y, xz], neutral))
}

impl Clip {
    pub fn decode(f: &Fields) -> Result<Self> {
        Self::decode_motion(f, None)
    }

    pub(crate) fn decode_motion(f: &Fields, packed_words: Option<Vec<u32>>) -> Result<Self> {
        let muscle = f.fields("m_MuscleClip").context("m_MuscleClip")?;
        let clip = muscle.fields("m_Clip").and_then(|c| c.fields("data").or(Some(c))).context("m_Clip")?;
        let mut out = Clip {
            name: f.string("m_Name").unwrap_or("").to_owned(),
            start: muscle.float("m_StartTime").unwrap_or(0.) as f32,
            stop: muscle.float("m_StopTime").unwrap_or(0.) as f32,
            looping: muscle.bool("m_LoopTime").unwrap_or(false),
            bake_height: muscle.bool("m_LoopBlendPositionY").unwrap_or(false),
            root_position: root_position(muscle),
            ..Default::default()
        };
        if let Some(s) = clip.fields("m_StreamedClip") {
            let words = packed_words.unwrap_or_else(|| u32s(s, "data"));
            let continuous = usize::try_from(s.int("curveCount").unwrap_or(0))?;
            let discrete = usize::try_from(s.int("discreteCurveCount").unwrap_or(0))?;
            let count = continuous.checked_add(discrete).context("clip curve count overflow")?;
            let binding_count = f.fields("m_ClipBindingConstant")
                .and_then(|b| b.array("genericBindings")).map_or(0, |bindings| bindings.len());
            anyhow::ensure!(count <= crate::MAX_OBJECTS && count <= binding_count.saturating_mul(4),
                "streamed clip curve count exceeds its binding table");
            out.streamed = StreamedCurves::decode(&words, count)?;
        }
        if let Some(d) = clip.fields("m_DenseClip") {
            out.dense_frames = usize::try_from(d.int("m_FrameCount").unwrap_or(0))?;
            out.dense_curves = usize::try_from(d.int("m_CurveCount").unwrap_or(0))?;
            out.dense_rate = d.float("m_SampleRate").unwrap_or(60.) as f32;
            out.dense_begin = d.float("m_BeginTime").unwrap_or(0.) as f32;
            out.dense = f32s(d, "m_SampleArray");
            anyhow::ensure!(out.dense_frames != 0 || out.dense_curves == 0,
                "dense clip declares channels without a frame");
            anyhow::ensure!(out.dense_curves <= crate::MAX_OBJECTS &&
                out.dense_frames.checked_mul(out.dense_curves) == Some(out.dense.len()),
                "dense clip dimensions do not match its sample array");
        }
        if let Some(c) = clip.fields("m_ConstantClip") {
            out.constant = f32s(c, "data");
        }
        let total = out.streamed.len() + out.dense_curves + out.constant.len();
        let mut used = 0;
        if let Some(b) = f.fields("m_ClipBindingConstant") {
            for g in b.array("genericBindings").unwrap_or(&[]) {
                let Value::Struct(g) = g else { continue };
                let mut class_id = g.int("typeID").unwrap_or(0) as i32;
                let mut attribute = g.int("attribute").unwrap_or(0) as u32;
                // A RectTransform's position, rotation and scale.
                if class_id == 224 && matches!(attribute, 1..=4) {
                    class_id = 4;
                }
                let pptr = g.int("isPPtrCurve").unwrap_or(0) != 0;
                if pptr {
                    out.reference_curves.push(used);
                }
                let curves = if class_id == 4 {
                    match attribute {
                        2 => 4,
                        1 | 3 | 4 => 3,
                        _ => 1,
                    }
                } else {
                    1
                };
                let mut curves = curves;
                let stored = curves;
                if class_id == 4 && attribute == 4 {
                    // Sampled as the quaternion of the same rotation.
                    out.euler_curves.push(used);
                    (attribute, curves) = (2, 4);
                }
                used += stored;
                out.bindings.push(Binding {
                    path: g.int("path").unwrap_or(0) as u32,
                    attribute,
                    class_id,
                    script: g.pptr("script").unwrap_or_default(),
                    pptr,
                    custom: g.int("customType").unwrap_or(0) as u8,
                    curves,
                });
            }
        }
        if let Some(b) = f.fields("m_ClipBindingConstant") {
            out.objects = b.array("pptrCurveMapping").unwrap_or(&[]).iter()
                .map(|v| if let Value::PPtr(p) = v { *p } else { PPtr::default() }).collect();
        }
        anyhow::ensure!(used == total, "clip {}: bindings cover {used} curves of {total}", out.name);
        Ok(out)
    }

    pub fn duration(&self) -> f32 {
        (self.stop - self.start).max(0.)
    }

    pub(crate) fn bound_pose(&self, time: f32) -> Vec<(Binding, usize, f32)> {
        self.bound_pose_with_loop(time, self.looping)
    }

    pub(crate) fn allocated_bytes(&self) -> usize {
        fn bytes<T>(v: &Vec<T>) -> usize { v.capacity() * size_of::<T>() }
        self.name.capacity() + bytes(&self.bindings) + bytes(&self.streamed.ends)
            + bytes(&self.streamed.keys) + bytes(&self.dense) + bytes(&self.constant)
            + bytes(&self.objects) + bytes(&self.object_values)
            + bytes(&self.reference_curves) + bytes(&self.euler_curves)
    }

    pub(crate) fn bound_pose_with_loop(&self, time: f32, looping: bool) -> Vec<(Binding, usize, f32)> {
        self.bind_samples(self.sample_with_loop(time, looping))
    }

    pub(crate) fn sample_with_loop(&self, time: f32, looping: bool) -> Vec<f32> {
        let d = self.duration();
        let t = if looping && d > 0. {
            time.rem_euclid(d)
        } else {
            time.clamp(0., d)
        };
        self.sample(t)
    }

    pub(crate) fn bind_samples(&self, values: Vec<f32>) -> Vec<(Binding, usize, f32)> {
        self.bindings
            .iter()
            .flat_map(|b| (0..b.curves).map(move |k| (b.clone(), k)))
            .zip(values)
            .map(|((b, k), v)| (b, k, v))
            .collect()
    }

    /// Independent frame-major reference used by the installed clip test.
    #[cfg(test)]
    pub(crate) fn verify_stream(&self, fields: &Fields) -> (usize, usize, usize) {
        let Some(data) = fields.fields("m_MuscleClip").and_then(|m| m.fields("m_Clip")) else {
            panic!("missing clip");
        };
        let Some(stream) = data.fields("data").unwrap_or(data).fields("m_StreamedClip") else {
            assert_eq!(self.streamed.len(), 0);
            return (0, 0, 0);
        };
        let mut channels = vec![Vec::new(); self.streamed.len()];
        let words = u32s(stream, "data");
        let mut i = 0;
        while i + 2 <= words.len() {
            let time = f32::from_bits(words[i]);
            let count = words[i+1];
            i += 2;
            for _ in 0..count {
                let coeff = [words[i+1], words[i+2], words[i+3], words[i+4]].map(f32::from_bits);
                channels[words[i] as usize].push(StreamedKey { time, coeff });
                i += 5;
            }
        }
        for (actual, expected) in self.streamed.channels().zip(&channels) {
            assert_eq!(actual, expected);
            for t in [self.start, (self.start + self.stop) * 0.5, self.stop] {
                let k = expected.iter().rev().find(|k| k.time <= t).or(expected.first());
                assert_eq!(self.streamed.key_at(actual, t), k);
            }
        }
        let old = channels.capacity() * size_of::<Vec<StreamedKey>>()
            + channels.iter().map(|v| v.capacity() * size_of::<StreamedKey>()).sum::<usize>();
        let new = self.streamed.ends.capacity() * size_of::<u32>()
            + self.streamed.keys.capacity() * size_of::<StreamedKey>();
        (self.streamed.keys.len(), old, new)
    }

    /// Every curve's value at clip time `t` (seconds from the clip start).
    pub fn sample(&self, t: f32) -> Vec<f32> {
        let t = self.start + t;
        let mut out = Vec::with_capacity(self.streamed.len() + self.dense_curves + self.constant.len());
        for keys in self.streamed.channels() {
            let k = self.streamed.key_at(keys, t);
            out.push(k.map_or(0., |k| {
                let dt = if k.time.is_finite() { t - k.time } else { 0. };
                ((k.coeff[0] * dt + k.coeff[1]) * dt + k.coeff[2]) * dt + k.coeff[3]
            }));
        }
        if self.dense_curves > 0 && self.dense_frames > 0 {
            let pos = ((t - self.dense_begin) * self.dense_rate).clamp(0., (self.dense_frames - 1) as f32);
            let (f0, frac) = (pos.floor() as usize, pos.fract());
            let f1 = (f0 + 1).min(self.dense_frames - 1);
            for c in 0..self.dense_curves {
                let a = self.dense.get(f0 * self.dense_curves + c).copied().unwrap_or(0.);
                let b = self.dense.get(f1 * self.dense_curves + c).copied().unwrap_or(a);
                out.push(a + (b - a) * frac);
            }
        }
        out.extend_from_slice(&self.constant);
        for &i in &self.reference_curves {
            if let Some(v) = out.get_mut(i) {
                *v = self.object_values.get(*v as usize).copied().filter(|_| *v >= 0.).unwrap_or(-1.);
            }
        }
        for &i in self.euler_curves.iter().rev() {
            if let Some(&[x, y, z]) = out.get(i..i + 3) {
                let [x, y, z] = [x, y, z].map(f32::to_radians);
                out.splice(i..i + 3, glam::Quat::from_euler(glam::EulerRot::YXZ, y, x, z).to_array());
            }
        }
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transition {
    pub full_path_id: u32,
    pub user_id: u32,
    pub id: u32,
    pub can_transition_to_self: bool,
    pub interruption_source: i32,
    pub ordered_interruption: bool,
    /// Destination state index in the same state machine; out of range
    /// for exits (back to the default state).
    pub destination: u32,
    pub duration: f32,
    pub offset: f32,
    pub exit_time: f32,
    pub has_exit_time: bool,
    pub fixed_duration: bool,
    /// Parameter conditions; transitions with conditions need parameters,
    /// which [`Playback`] does not set.
    pub conditions: usize,
}

impl Transition {
    fn decode(t: &Fields) -> Self {
        Self {
            destination: t.int("m_DestinationState").unwrap_or(-1) as u32,
            duration: t.float("m_TransitionDuration").unwrap_or(0.) as f32,
            offset: t.float("m_TransitionOffset").unwrap_or(0.) as f32,
            exit_time: t.float("m_ExitTime").unwrap_or(1.) as f32,
            has_exit_time: t.bool("m_HasExitTime").unwrap_or(false),
            fixed_duration: t.bool("m_HasFixedDuration").unwrap_or(true),
            conditions: t.array("m_ConditionConstantArray").map_or(0, |a| a.len()),
            full_path_id: t.int("m_FullPathID").unwrap_or(0) as u32,
            user_id: t.int("m_UserID").unwrap_or(0) as u32,
            id: t.int("m_ID").unwrap_or(0) as u32,
            can_transition_to_self: t.bool("m_CanTransitionToSelf").unwrap_or(true),
            interruption_source: t.int("m_InterruptionSource").unwrap_or(0) as i32,
            ordered_interruption: t.bool("m_OrderedInterruption").unwrap_or(false),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub name_id: u32,
    pub path_id: u32,
    pub full_path_id: u32,
    /// Index into [`Controller::clips`] of the state's single motion.
    pub clip: Option<usize>,
    pub speed: f32,
    /// Properties this state's motion does not animate return to their
    /// values from before the Animator ran.
    pub write_defaults: bool,
    pub transitions: Vec<Transition>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub any_state: Vec<Transition>,
    pub states: Vec<State>,
    pub default_state: usize,
    pub weight: f32,
}

/// A decoded `AnimatorController`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Controller {
    pub name: String,
    pub layers: Vec<Layer>,
    pub clips: Vec<PPtr>,
    /// Hash → name table (`m_TOS`).
    pub names: HashMap<u32, String>,
}

impl Controller {
    /// Direct two-clip linear blend nodes driven by the named controller parameter.
    /// Returned clip slots refer to the controller's own motion clips.
    pub fn linear_clip_pairs(f: &Fields, parameter: &str) -> Vec<[usize; 2]> {
        let Some(controller) = f.fields("m_Controller") else { return Vec::new() };
        let id = crc32(parameter);
        let mut pairs = Vec::new();
        for state in items(controller, "m_StateMachineArray").flat_map(|m| items(m, "m_StateConstantArray")) {
            for tree in items(state, "m_BlendTreeConstantArray") {
                let nodes: Vec<_> = items(tree, "m_NodeArray").collect();
                for node in &nodes {
                    if node.int("m_BlendType") != Some(0) || node.int("m_BlendEventID") != Some(i64::from(id)) { continue; }
                    let thresholds = node.fields("m_Blend1dData").map(|v| v.fields("data").unwrap_or(v)).and_then(|v| v.floats("m_ChildThresholdArray"));
                    if thresholds != Some(&[0., 1.][..]) { continue; }
                    let children = u32s(node, "m_ChildIndices");
                    let [a, b] = children.as_slice() else { continue };
                    let clip = |child: u32| {
                        let leaf = nodes.get(child as usize)?;
                        if !leaf.array("m_ChildIndices")?.is_empty() { return None; }
                        usize::try_from(leaf.int("m_ClipID")?).ok().filter(|&n| n < u32::MAX as usize)
                    };
                    if let (Some(a), Some(b)) = (clip(*a), clip(*b)) { pairs.push([a,b]); }
                }
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        pairs
    }

    pub fn decode(f: &Fields) -> Result<Self> {
        let c = f.fields("m_Controller").context("m_Controller")?;
        let machines: Vec<&Fields> = items(c, "m_StateMachineArray").collect();
        let mut out = Controller { name: f.string("m_Name").unwrap_or("").to_owned(), ..Default::default() };
        for (i, layer) in items(c, "m_LayerArray").enumerate() {
            let machine = machines.get(layer.int("m_StateMachineIndex").unwrap_or(0) as usize).context("layer state machine")?;
            let mut states = Vec::new();
            for s in items(machine, "m_StateConstantArray") {
                let clip = items(s, "m_BlendTreeConstantArray")
                    .flat_map(|t| items(t, "m_NodeArray").map(|n| n.int("m_ClipID").unwrap_or(-1)).collect::<Vec<_>>())
                    .find(|&id| id >= 0 && id != u32::MAX as i64)
                    .map(|id| id as usize);
                let transitions = items(s, "m_TransitionConstantArray").map(Transition::decode).collect();
                states.push(State {
                    name_id: s.int("m_NameID").unwrap_or(0) as u32,
                    path_id: s.int("m_PathID").unwrap_or(0) as u32,
                    full_path_id: s.int("m_FullPathID").unwrap_or(0) as u32,
                    clip,
                    speed: s.float("m_Speed").unwrap_or(1.) as f32,
                    write_defaults: s.bool("m_WriteDefaultValues").unwrap_or(true),
                    transitions,
                });
            }
            out.layers.push(Layer {
                any_state: items(machine, "m_AnyStateTransitionConstantArray").map(Transition::decode).collect(),
                states,
                default_state: machine.int("m_DefaultState").unwrap_or(0) as usize,
                weight: if i == 0 { 1. } else { layer.float("m_DefaultWeight").unwrap_or(0.) as f32 },
            });
        }
        out.clips = f.array("m_AnimationClips").unwrap_or(&[]).iter().filter_map(|v| if let Value::PPtr(p) = v { Some(*p) } else { None }).collect();
        for t in f.array("m_TOS").unwrap_or(&[]) {
            if let Value::Struct(t) = t {
                out.names.insert(t.int("first").unwrap_or(0) as u32, t.string("second").unwrap_or("").to_owned());
            }
        }
        Ok(out)
    }

    /// State of `layer` named `name` (short name, `Layer.Name` path or hash).
    pub fn find_state(&self, layer: usize, name: &str) -> Option<usize> {
        let h = name.parse::<u32>().unwrap_or_else(|_| crc32(name));
        self.layers.get(layer)?.states.iter().position(|s| s.name_id == h || s.full_path_id == h || s.path_id == h)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cursor {
    pub(crate) state: usize,
    pub(crate) time: f32,
    // A self-transition has the same state hash, but a distinct lifetime.
    pub(crate) entry: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct LayerPlayback {
    current: Cursor,
    /// Cross-fade source and (elapsed, duration) in seconds.
    fading: Option<(Cursor, f32, f32)>,
    active: Option<ActiveTransition>,
    // Continues receiving state messages, not sampled into the frozen pose.
    interrupted: Option<Cursor>,
}

type PoseValues = Vec<(Binding, usize, f32)>;
type PoseSampler<'a> = dyn Fn(usize, usize, Option<usize>, f32) -> PoseValues + 'a;

#[derive(Clone, Debug, PartialEq)]
struct ActiveTransition {
    state: Option<usize>,
    slot: Option<usize>,
    edge: Transition,
    // Interruptions blend from one frozen pose, never a growing tree of clocks.
    frozen: Option<std::sync::Arc<PoseValues>>,
}

impl LayerPlayback {
    fn sample(&self, layer: &Layer, pose: &dyn Fn(usize, Option<usize>, f32) -> PoseValues) -> PoseValues {
        let eval = |c: &Cursor| layer.states.get(c.state)
            .map(|s| pose(c.state, s.clip, c.time)).unwrap_or_default();
        let current = eval(&self.current);
        let Some((src, time, duration)) = &self.fading else { return current };
        let w = (time / duration).clamp(0., 1.);
        let source = self.active.as_ref().and_then(|a| a.frozen.as_deref())
            .cloned().unwrap_or_else(|| eval(src));
        mix_poses(source, current, &|_| w)
    }
}

pub(crate) struct StateChange {
    pub hash: u32,
    pub layer: i32,
    pub time: f32,
    pub fixed_time: bool,
    /// Transition duration and the normalized point to enter the fade.
    pub fade: Option<(f32, f32)>,
}

/// One `Animator`'s playback of a controller.
#[derive(Clone, Debug, PartialEq)]
pub struct Playback {
    layers: Vec<LayerPlayback>,
}

fn state_length(ctl: &Controller, clips: &dyn Fn(usize) -> Option<f32>, layer: usize, state: usize) -> f32 {
    ctl.layers[layer].states[state].clip.and_then(clips).unwrap_or(1.).max(1e-4)
}

impl Playback {
    /// Every layer in its default state at time zero (the Animator's
    /// `OnEnable`).
    pub fn new(ctl: &Controller) -> Self {
        Self {
            layers: ctl.layers.iter().map(|l| LayerPlayback {
                current: Cursor { state: l.default_state.min(l.states.len().saturating_sub(1)), time: 0., entry: 0 },
                fading: None, active: None, interrupted: None,
            }).collect(),
        }
    }

    /// `Animator.Play(name, -1, 0)`: the first layer with the state jumps to
    /// it without a cross-fade. False when no layer has it.
    pub fn play(&mut self, ctl: &Controller, name: &str) -> bool {
        for (li, lp) in self.layers.iter_mut().enumerate() {
            if let Some(s) = ctl.find_state(li, name) {
                lp.current = Cursor { state: s, time: 0., entry: lp.current.entry.wrapping_add(1) };
                lp.interrupted = None;
                lp.fading = None;
                lp.active = None;
                return true;
            }
        }
        false
    }

    /// Select a state by its short or qualified Unity hash. Hash zero seeks
    /// the current state. A negative-infinity time preserves the cursor
    /// in the same state and starts a newly selected state at its beginning.
    pub(crate) fn change_state(
        &mut self,
        ctl: &Controller,
        lengths: &dyn Fn(usize) -> Option<f32>,
        change: StateChange,
    ) -> Result<bool> {
        self.change_state_sampled(ctl, lengths, change, None)
    }

    pub(crate) fn change_state_sampled(
        &mut self,
        ctl: &Controller,
        lengths: &dyn Fn(usize) -> Option<f32>,
        change: StateChange,
        sampler: Option<&PoseSampler<'_>>,
    ) -> Result<bool> {
        let StateChange {
            hash,
            layer,
            time,
            fixed_time,
            fade,
        } = change;
        for (i, cursor) in self.layers.iter_mut().enumerate() {
            if layer != -1 && usize::try_from(layer) != Ok(i) {
                continue;
            }
            let source = cursor.fading.as_ref().map_or(&cursor.current, |(out, _, _)| out);
            let states = &ctl.layers[i].states;
            let state = if hash == 0 {
                states.get(source.state).map(|_| source.state)
            } else {
                states
                    .iter()
                    .position(|s| [s.name_id, s.path_id, s.full_path_id].contains(&hash))
            };
            let Some(state) = state else { continue };
            let seconds = if time == f32::NEG_INFINITY {
                if state == source.state {
                    source.time
                } else {
                    0.0
                }
            } else if fixed_time {
                time
            } else {
                time * state_length(ctl, lengths, i, state)
            };
            let fading = if let Some((duration, fraction)) = fade {
                anyhow::ensure!(
                    duration.is_finite() && fraction.is_finite(),
                    "invalid Animator transition time"
                );
                let length = if fixed_time {
                    duration
                } else {
                    duration * state_length(ctl, lengths, i, source.state)
                };
                let elapsed = length * fraction.clamp(0., 1.);
                (length > elapsed).then(|| (source.clone(), elapsed, length))
            } else {
                None
            };
            let frozen = if cursor.fading.is_some() && fading.is_some() {
                let sample = sampler.context("Animator crossfade interruption needs a pose sampler")?;
                Some(std::sync::Arc::new(cursor.sample(&ctl.layers[i], &|s, clip, t| sample(i, s, clip, t))))
            } else { None };
            let entry = if hash == 0 && fading.is_none() {
                source.entry
            } else {
                cursor.current.entry.wrapping_add(1)
            };
            cursor.interrupted = (cursor.fading.is_some() && fading.is_some()).then_some(cursor.current);
            cursor.current = Cursor { state, time: seconds, entry };
            cursor.active = fading.as_ref().and_then(|_| fade.map(|(duration, _)| ActiveTransition {
                state: None, slot: None, frozen,
                edge: Transition { duration, fixed_duration: fixed_time, ..Default::default() },
            }));
            cursor.fading = fading;
            return Ok(true);
        }
        Ok(false)
    }

    /// Current state name hash of `layer`.
    pub fn state(&self, layer: usize) -> Option<usize> {
        self.layers.get(layer).map(|l| l.current.state)
    }

    pub(crate) fn retime(
        &mut self,
        ctl: &Controller,
        old: &dyn Fn(usize) -> Option<f32>,
        new: &dyn Fn(usize) -> Option<f32>,
    ) {
        for (i, l) in self.layers.iter_mut().enumerate() {
            let update = |c: &mut Cursor| {
                let Some(slot) = ctl.layers[i].states.get(c.state).and_then(|s| s.clip) else {
                    return;
                };
                if let (Some(a), Some(b)) = (old(slot), new(slot))
                    && a > 0.
                    && a != b
                {
                    c.time = c.time / a * b;
                }
            };
            update(&mut l.current);
            if let Some(c) = &mut l.interrupted {
                update(c);
            }
            if let Some((src, _, _)) = &mut l.fading {
                update(src)
            }
        }
    }

    pub(crate) fn state_weight(&self, layer: usize, next: bool) -> f32 {
        let Some(l) = self.layers.get(layer) else {
            return 0.;
        };
        if let Some((_, elapsed, duration)) = &l.fading {
            let w = (elapsed / duration).clamp(0., 1.);
            if next { w } else { 1. - w }
        } else if next {
            0.
        } else {
            1.
        }
    }

    /// Unity exposes the outgoing state as current throughout a transition.
    /// The active cross-fade of `layer`: (elapsed, duration) in seconds.
    pub(crate) fn fade(&self, layer: usize) -> Option<(f32, f32)> {
        self.layers.get(layer)?.fading.as_ref().map(|f| (f.1, f.2))
    }

    pub(crate) fn transition(&self, layer: usize) -> Option<(&Transition, bool)> {
        let a = self.layers.get(layer)?.active.as_ref()?;
        Some((&a.edge, a.state.is_none()))
    }

    /// Unity sends state messages in current, interrupted, next order.
    pub(crate) fn visits(&self, layer: usize) -> [Option<Cursor>; 3] {
        match self.layers.get(layer) {
            Some(l) => match &l.fading {
                Some((from, _, _)) => [Some(*from), l.interrupted, Some(l.current)],
                None => [Some(l.current), None, None],
            },
            None => [None; 3],
        }
    }

    pub(crate) fn state_cursor(&self, layer: usize, next: bool) -> Option<(usize, f32)> {
        let cursor = self.layers.get(layer)?;
        let state = match (&cursor.fading, next) {
            (Some((from, _, _)), false) => from,
            (None, true) => return None,
            _ => &cursor.current,
        };
        Some((state.state, state.time))
    }

    /// Normalized time of `layer`'s current state.
    pub fn normalized_time(&self, ctl: &Controller, clips: &dyn Fn(usize) -> Option<f32>, layer: usize) -> f32 {
        let lp = &self.layers[layer];
        lp.current.time / state_length(ctl, clips, layer, lp.current.state)
    }

    /// Advance by `dt` seconds; `clips` gives clip durations by index.
    pub fn advance(&mut self, ctl: &Controller, clips: &dyn Fn(usize) -> Option<f32>, dt: f32) {
        self.advance_if(ctl,clips,dt,&mut|_,_,_|false)
    }

    pub(crate) fn advance_if(
        &mut self,
        ctl: &Controller,
        clips: &dyn Fn(usize) -> Option<f32>,
        dt: f32,
        condition: &mut dyn FnMut(usize, Option<usize>, usize) -> bool,
    ) {
        self.advance_without_conditions_on(ctl, clips, dt, &[], None, condition);
    }

    /// A forced state command is the decision for that layer on this
    /// evaluation; consume its time/pose without a second authored transition.
    pub(crate) fn advance_without_conditions_on(
        &mut self,
        ctl: &Controller,
        clips: &dyn Fn(usize) -> Option<f32>,
        dt: f32,
        commanded: &[usize],
        sampler: Option<&PoseSampler<'_>>,
        condition: &mut dyn FnMut(usize, Option<usize>, usize) -> bool,
    ) {
        for (li, lp) in self.layers.iter_mut().enumerate() {
            let layer = &ctl.layers[li];
            if layer.states.is_empty() {
                continue;
            }
            let before = lp.current.clone();
            lp.current.time += dt * layer.states[before.state].speed;
            if let Some(c) = &mut lp.interrupted {
                c.time += dt * layer.states[c.state].speed;
            }
            let mut outgoing = None;
            if let Some((from, elapsed, duration)) = &mut lp.fading {
                outgoing = Some(from.clone());
                from.time += dt * layer.states[from.state].speed;
                if let Some(active) = &lp.active && !active.edge.fixed_duration {
                    // Preserve phase if a blend-tree parameter changes the
                    // source duration. Fixed-time transitions keep seconds.
                    let length = active.edge.duration * state_length(ctl, clips, li, from.state);
                    if length != *duration {
                        *elapsed = *elapsed / *duration * length;
                        *duration = length;
                    }
                }
                *elapsed += dt;
                if *elapsed >= *duration {
                    lp.fading = None;
                    lp.active = None;
                    lp.interrupted = None;
                    outgoing = None;
                }
            }
            if commanded.contains(&li) || (lp.fading.is_some() && sampler.is_none()) {
                continue;
            }
            let current = outgoing.as_ref().unwrap_or(&before);
            let active = lp.active.as_ref();
            // AnyState is queued first, even when the interruption source
            // excludes both the source and destination state's own edges.
            let order: &[bool] = match active.map(|a| a.edge.interruption_source) {
                None | Some(1) => &[false],
                Some(2) => &[true],
                Some(3) => &[false, true],
                Some(4) => &[true, false],
                _ => &[],
            };
            let mut selected = None;
            'queue: for (state, src, edges) in std::iter::once((None, current, &layer.any_state))
                .chain(order.iter().map(|&next| {
                    let src = if next { &before } else { current };
                    (Some(src.state), src, &layer.states[src.state].transitions)
                }))
            {
                if edges.is_empty() { continue; }
                let len = state_length(ctl, clips, li, src.state);
                let start = src.time / len;
                let end = (src.time + dt * layer.states[src.state].speed) / len;
                for (i, t) in edges.iter().enumerate() {
                    if let Some(a) = active && a.state == state && a.slot == Some(i) {
                        if a.edge.ordered_interruption { break 'queue; }
                        if state.is_some() { continue; }
                    }
                    let dest = if (t.destination as usize) < layer.states.len() {
                        t.destination as usize
                    } else {
                        layer.default_state
                    };
                    if state.is_none() && !t.can_transition_to_self && dest == src.state {
                        continue;
                    }
                    let overflow = if t.has_exit_time {
                        let exit = t.exit_time.max(1e-6);
                        let at = if exit < 1. { exit + (start - exit).floor() + 1. } else { exit };
                        if !(start < at && end >= at) { continue; }
                        // Carry elapsed wall time into the destination,
                        // not the outgoing clip's scaled time.
                        (end - at) * len / layer.states[src.state].speed
                    } else {
                        if t.conditions == 0 { continue; }
                        0.
                    };
                    // Evaluate conditions last: the winning edge consumes its triggers.
                    if t.conditions > 0 && !condition(li, state, i) { continue; }
                    let duration = if t.fixed_duration { t.duration } else { t.duration * len };
                    selected = Some((state, i, t, dest, duration, overflow));
                    break 'queue;
                }
            }
            if let Some((state, i, t, dest, duration, overflow)) = selected {
                let frozen = if lp.fading.is_some() && duration > overflow {
                    sampler.map(|sample| std::sync::Arc::new(
                        lp.sample(layer, &|s, clip, time| sample(li, s, clip, time))
                    ))
                } else { None };
                let from = match &lp.fading {
                    // A -> B interrupted by B -> C retains A as current.
                    Some((out, _, _)) => out.clone(),
                    _ => lp.current.clone(),
                };
                lp.interrupted = (lp.fading.is_some() && duration > overflow).then_some(lp.current);
                lp.current = Cursor {
                    state: dest,
                    entry: lp.current.entry.wrapping_add(1),
                    time: t.offset * state_length(ctl, clips, li, dest) + overflow * layer.states[dest].speed,
                };
                lp.fading = (duration > overflow).then_some((from, overflow, duration));
                lp.active = (duration > overflow).then(|| ActiveTransition {
                    state, slot: Some(i), edge: t.clone(), frozen,
                });
            }
        }
    }

    /// Animated values: (clip index, binding index, curve within binding)
    /// → value, cross-fades blended linearly. `clip` returns decoded clips
    /// by controller clip index.
    pub fn sample<'a>(&self, ctl: &Controller, clip: &dyn Fn(usize) -> Option<&'a Clip>) -> Vec<(Binding, usize, f32)> {
        self.sample_motions(ctl,&|id,t|clip(id).map(|c|c.bound_pose(t)).unwrap_or_default())
    }

    pub(crate) fn sample_layer(&self,ctl:&Controller,li:usize,pose:&dyn Fn(usize,Option<usize>,f32)->Vec<(Binding,usize,f32)>)->Vec<(Binding,usize,f32)> {
        self.layers.get(li).map(|lp| lp.sample(&ctl.layers[li], pose)).unwrap_or_default()
    }

    pub(crate) fn sample_motions(
        &self,
        ctl: &Controller,
        pose: &dyn Fn(usize, f32) -> Vec<(Binding, usize, f32)>,
    ) -> Vec<(Binding, usize, f32)> {
        let mut out: Vec<(Binding, usize, f32)> = Vec::new();
        for li in 0..self.layers.len() {
            if ctl.layers[li].weight<=0. {continue}
            let cur=self.sample_layer(ctl,li,&|_,slot,t|slot.map(|s|pose(s,t)).unwrap_or_default());
            for e in cur {
                match out.iter_mut().find(|(b, k, _)| b == &e.0 && *k == e.1) {
                    Some(o) => *o = e,
                    None => out.push(e),
                }
            }
        }
        out
    }
}

/// Node of `scene` under `root` whose relative path hashes to `hash`.
pub fn resolve_path(scene: &Scene6, root: usize, hash: u32) -> Option<usize> {
    if hash == 0 {
        return Some(root);
    }
    let mut stack: Vec<(usize, String)> = scene.nodes[root].children.iter().map(|&c| (c, scene.nodes[c].name.clone())).collect();
    while let Some((n, path)) = stack.pop() {
        if crc32(&path) == hash {
            return Some(n);
        }
        for &c in &scene.nodes[n].children {
            stack.push((c, format!("{path}/{}", scene.nodes[c].name)));
        }
    }
    None
}

/// Apply sampled uGUI values under the animator node `root` onto `states`,
/// starting from the scene's serialized values for partially animated
/// vectors and colours. Unsupported bindings are returned.
pub fn apply_ugui(scene: &Scene6, root: usize, values: &[(Binding, usize, f32)], states: &mut HashMap<usize, NodeState>) -> Vec<Binding> {
    let mut unsupported = Vec::new();
    for (b, k, v) in values {
        let (Some(node), Some(prop)) = (resolve_path(scene, root, b.path), b.ugui(*k)) else {
            if !unsupported.contains(b) {
                unsupported.push(b.clone());
            }
            continue;
        };
        let n = &scene.nodes[node];
        let rect = n.xform.rect.unwrap_or_default();
        let st = states.entry(node).or_default();
        match prop {
            UiProperty::Active => st.active = Some(*v > 0.5),
            UiProperty::GroupAlpha => st.group_alpha = Some(*v),
            UiProperty::Color(i) => {
                let base = st.color.unwrap_or_else(|| graphic_color(scene, node));
                let mut c = base;
                c[i] = *v;
                st.color = Some(c);
            }
            UiProperty::AnchoredPosition(i) => {
                let mut p = st.anchored_position.unwrap_or(rect.anchored_position);
                p[i] = *v;
                st.anchored_position = Some(p);
            }
            UiProperty::SizeDelta(i) => {
                let mut p = st.size_delta.unwrap_or(rect.size_delta);
                p[i] = *v;
                st.size_delta = Some(p);
            }
            UiProperty::Scale(i) => {
                let mut p = st.scale.unwrap_or(n.xform.scale);
                p[i] = *v;
                st.scale = Some(p);
            }
            UiProperty::Fill => st.fill = Some(*v),
            // The offline draw-only extractor has no GraphicRaycaster.
            UiProperty::RaycastTarget => { if !unsupported.contains(b) {unsupported.push(b.clone());} }
        }
    }
    unsupported
}

pub(crate) fn mix_poses(mut a: Vec<(Binding,usize,f32)>, b: Vec<(Binding,usize,f32)>, weight:&dyn Fn(&Binding)->f32) -> Vec<(Binding,usize,f32)> {
    let index: HashMap<_, _> = a
        .iter()
        .enumerate()
        .map(|(i, (b, k, _))| ((b.clone(), *k), i))
        .collect();
    let mut rotations = HashMap::<Binding, ([f32; 4], [f32; 4])>::new();
    for (binding, k, right) in b {
        let w=weight(&binding);
        if w<=0. {continue}
        if let Some(&i) = index.get(&(binding.clone(), k)) {
            let left = a[i].2;
            if binding.class_id == 4 && binding.attribute == 2 {
                let q = rotations.entry(binding).or_insert(([0.; 4], [0.; 4]));
                q.0[k] = left;
                q.1[k] = right;
            } else if binding.pptr {
                // References do not blend: the heavier side shows.
                if w >= 0.5 {
                    a[i].2 = right;
                }
            } else {
                a[i].2 = left + (right - left) * w;
            }
        } else {
            a.push((binding, k, right));
        }
    }
    for (binding, (l, r)) in rotations {
        let q = glam::Quat::from_array(l).lerp(glam::Quat::from_array(r), weight(&binding));
        for (k, v) in q.to_array().into_iter().enumerate() {
            if let Some(&i) = index.get(&(binding.clone(), k)) {
                a[i].2 = v;
            }
        }
    }
    a
}

/// Serialized `m_Color` (or TMP `m_fontColor`) of the node's graphic.
fn graphic_color(scene: &Scene6, node: usize) -> [f32; 4] {
    for c in &scene.nodes[node].components {
        for name in ["m_Color", "m_fontColor"] {
            if let Some(f) = c.fields.fields(name) {
                return ["r", "g", "b", "a"].map(|k| f.float(k).unwrap_or(1.) as f32);
            }
        }
    }
    [1.; 4]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_channels_without_any_frames_cannot_supply_a_bound_pose() {
        let dense = Value::Struct(Fields(vec![
            ("m_CurveCount".into(), Value::Int(3)),
            ("m_FrameCount".into(), Value::Int(0)),
        ]));
        let clip = Value::Struct(Fields(vec![("m_DenseClip".into(), dense)]));
        let muscle = Value::Struct(Fields(vec![("m_Clip".into(), clip)]));
        let f = Fields(vec![("m_MuscleClip".into(), muscle)]);
        assert!(Clip::decode(&f).unwrap_err().to_string().contains("without a frame"));
    }

    #[test]
    fn unity_hashes() {
        // Values from the title controller's m_TOS table.
        assert_eq!(crc32("Base Layer"), 756_556_552);
        assert_eq!(crc32("pressed_Shadow_inDefault"), 304_856_993);
        assert_eq!(crc32("Base Layer.pressed_Shadow_inDefault"), 1_585_875_023);
    }

    #[test]
    fn fixed_seek_and_normalized_crossfade_expose_both_state_clocks() {
        let state = |name, clip| State {
            name_id: name,
            path_id: name,
            full_path_id: name,
            clip: Some(clip),
            write_defaults: true, speed: 1.,
            transitions: Vec::new(),
        };
        let controller = Controller {
            layers: vec![Layer {
                any_state: Vec::new(),
                states: vec![state(4, 0), state(7, 1)],
                default_state: 0,
                weight: 1.,
            }],
            ..Default::default()
        };
        let len = |i| [4., 2.].get(i).copied();
        let mut player = Playback::new(&controller);
        let seek = StateChange {
            hash: 4,
            layer: 0,
            time: 1.,
            fixed_time: true,
            fade: None,
        };
        assert!(player.change_state(&controller, &len, seek).unwrap());
        assert_eq!(player.state_cursor(0, false), Some((0, 1.)));
        let fade = StateChange {
            hash: 7,
            layer: -1,
            time: 0.25,
            fixed_time: false,
            fade: Some((0.5, 0.25)),
        };
        assert!(player.change_state(&controller, &len, fade).unwrap());
        assert_eq!(player.state_cursor(0, false), Some((0, 1.)));
        assert_eq!(player.state_cursor(0, true), Some((1, 0.5)));
        player.advance(&controller, &len, 1.);
        assert_eq!(player.state_cursor(0, false), Some((0, 2.)));
        assert_eq!(player.state_cursor(0, true), Some((1, 1.5)));
        player.advance(&controller, &len, 0.5);
        assert_eq!(player.state_cursor(0, false), Some((1, 2.)));
        assert_eq!(player.state_cursor(0, true), None);
    }

    #[test]
    fn streamed_channel_lookup_preserves_empty_repeated_and_unordered_keys() {
        let mut words = Vec::new();
        for index in 0..48u32 {
            let time = (index / 2) as f32 * 0.25;
            words.extend([time.to_bits(), 2, 2, 0, 0, 0, index, 0, 0, 0, 0, 100 + index]);
        }
        for ordered in [true, false] {
            if !ordered { words[36] = 0f32.to_bits(); }
            let stream = StreamedCurves::decode(&words, 4).unwrap();
            assert_eq!(stream.ends, [48, 48, 96, 96]);
            assert_eq!(stream.unordered, !ordered);
            for (i, keys) in stream.channels().enumerate() {
                if i == 1 || i == 3 {
                    assert!(stream.key_at(keys, 0.).is_none());
                    continue;
                }
                for (j, key) in keys.iter().enumerate() {
                    assert_eq!(key.coeff[3].to_bits(), j as u32 + if i == 0 { 100 } else { 0 });
                }
                for time in [-1., 0., 0.25, 0.3, 2.5, f32::INFINITY, f32::NAN] {
                    let expected = keys.iter().rev().find(|k| k.time <= time).or(keys.first());
                    assert_eq!(stream.key_at(keys, time), expected);
                }
            }
        }
        assert!(StreamedCurves::decode(&[0, 1, 2, 3], 3).is_err());
        assert!(StreamedCurves::decode(&words, 2).is_err());
    }

    #[test]
    fn streamed_cubic_segments() {
        let w = |x: f32| Value::Int(i64::from(x.to_bits()));
        let words = vec![
            w(f32::MIN), Value::Int(1), Value::Int(0), w(0.), w(0.), w(0.), w(0.),
            w(0.), Value::Int(1), Value::Int(0), w(0.), w(0.), w(2.), w(1.),
            w(f32::INFINITY), Value::Int(0),
        ];
        let streamed = Fields(vec![("data".into(), Value::Array(words)), ("curveCount".into(), Value::Int(1))]);
        let clip = Fields(vec![("m_StreamedClip".into(), Value::Struct(streamed))]);
        let muscle = Fields(vec![("m_Clip".into(), Value::Struct(Fields(vec![("data".into(), Value::Struct(clip))]))), ("m_StopTime".into(), Value::Float(1.))]);
        let binding = Fields(vec![("path".into(), Value::Int(0)), ("attribute".into(), Value::Int(i64::from(crc32("m_Alpha")))), ("typeID".into(), Value::Int(225))]);
        let f = Fields(vec![
            ("m_MuscleClip".into(), Value::Struct(muscle)),
            ("m_ClipBindingConstant".into(), Value::Struct(Fields(vec![("genericBindings".into(), Value::Array(vec![Value::Struct(binding)]))]))),
        ]);
        let c = Clip::decode(&f).unwrap();
        assert_eq!(c.sample(0.5), vec![2.]);
        assert_eq!(c.bindings[0].ugui(0), Some(UiProperty::GroupAlpha));
    }
}
