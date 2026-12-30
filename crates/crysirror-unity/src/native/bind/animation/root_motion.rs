// SPDX-License-Identifier: MPL-2.0
//! MotionT/MotionQ are the trajectory, not the RootT/RootQ body pose.
//! Compose rigid displacements in clip space so a turning loop continues
//! along its new heading, including when playback crosses several cycles.
use super::{Clip, Engine, Instance, R, Runtime, host};
use crate::{
    animator::{Binding, crc32},
    native::lifecycle,
};
use glam::{Quat, Vec3};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Step {
    pub position: Vec3,
    pub rotation: Quat,
    /// Contact translations in the previous left and right foot frames.
    /// Filled once after composing the rigid root trajectory.
    pub feet: [Vec3; 2],
    pub gravity: f32,
    // Apply these together only after verifying a generic Avatar and
    // successfully mapping its full motion-bone chain.
    pub extracted: Vec3,
    pub remove_from_pose: Vec3,
}

impl Step {
    fn then(self, rhs: Self) -> Self {
        Self {
            position: self.position + self.rotation * rhs.position,
            rotation: (self.rotation * rhs.rotation).normalize(),
            feet: [Vec3::ZERO; 2],
            gravity: self.gravity,
            ..Self::default()
        }
    }

    fn inverse(self) -> Self {
        let rotation = self.rotation.conjugate();
        Self {
            position: rotation * -self.position,
            rotation,
            feet: [Vec3::ZERO; 2],
            gravity: self.gravity,
            ..Self::default()
        }
    }

    fn repeat(mut self, count: i64) -> Self {
        if count < 0 {
            self = self.inverse();
        }
        let mut n = count.unsigned_abs();
        let mut result = Self::default();
        while n > 0 {
            if n & 1 != 0 {
                result = result.then(self);
            }
            n >>= 1;
            if n != 0 {
                self = self.then(self);
            }
        }
        result
    }

    pub(super) fn mix(self, other: Self, weight: f32) -> Self {
        Self {
            position: self.position.lerp(other.position, weight),
            extracted: self.extracted.lerp(other.extracted, weight),
            remove_from_pose: self.remove_from_pose.lerp(other.remove_from_pose, weight),
            gravity: self.gravity + (other.gravity - self.gravity) * weight,
            rotation: self.rotation.slerp(other.rotation, weight).normalize(),
            feet: std::array::from_fn(|i| self.feet[i].lerp(other.feet[i], weight)),
        }
    }
}

pub(super) fn lane(b: &Binding) -> Option<usize> {
    if b.class_id != 95 || b.pptr || b.path != 0 || b.curves != 1 {
        return None;
    }
    match b.custom {
        8 if b.attribute < 7 => Some(b.attribute as usize),
        0 => {
            static NAMES: std::sync::LazyLock<[u32; 7]> = std::sync::LazyLock::new(|| {
                [
                    "MotionT.x",
                    "MotionT.y",
                    "MotionT.z",
                    "MotionQ.x",
                    "MotionQ.y",
                    "MotionQ.z",
                    "MotionQ.w",
                ]
                .map(crc32)
            });
            NAMES.iter().position(|&hash| hash == b.attribute)
        }
        _ => None,
    }
}

pub(super) struct Track {
    channels: [Option<usize>; 7],
    pub(super) has_root: bool,
    projected: Option<[usize; 3]>,
    feet: [Option<[usize; 7]>; 2],
}

type Contacts = [Option<(Vec3, Quat)>; 2];

impl Track {
    pub(super) fn read(clip: &Clip) -> Option<Self> {
        let mut channels = [None; 7];
        let mut offset = 0;
        let mut has_root = false;
        let mut root = [None; 3];
        let mut generic = clip.root_position.is_some();
        let mut foot = [[0; 7]; 2];
        let mut masks = [0u8; 2];
        for b in &clip.bindings {
            if let Some((i @ 0..=1, j)) = super::stream::foot_channel(b) {
                if masks[i] & (1 << j) != 0 {
                    masks[i] |= 0x80;
                }
                masks[i] |= 1 << j;
                foot[i][j] = offset;
            }
            if b.class_id == 95 && b.path == 0 && b.curves == 1 && !b.pptr {
                use super::clips::AnimatorCurve;
                match AnimatorCurve::classify(b.custom, b.attribute) {
                    AnimatorCurve::Root => {
                        has_root = true;
                        let i = if b.custom == 8 && (7..=13).contains(&b.attribute) {
                            Some((b.attribute - 7) as usize)
                        } else {
                            ["RootT.x", "RootT.y", "RootT.z"]
                                .iter()
                                .position(|name| crc32(name) == b.attribute)
                        };
                        if let Some(i @ 0..3) = i
                            && root[i].replace(offset).is_some()
                        {
                            generic = false;
                        }
                    }
                    AnimatorCurve::Muscle | AnimatorCurve::Limb | AnimatorCurve::Motion => {
                        generic = false
                    }
                    AnimatorCurve::Other => {}
                }
            }
            if let Some(i) = lane(b) {
                channels[i] = Some(offset);
            }
            offset += b.curves;
        }
        let feet = std::array::from_fn(|i| (masks[i] == 127).then_some(foot[i]));
        has_root |= channels.iter().any(Option::is_some);
        (has_root || clip.bake_height || feet.iter().any(Option::is_some)).then_some(Self {
            channels,
            projected: match root {
                [Some(x), Some(y), Some(z)] if generic => Some([x, y, z]),
                _ => None,
            },
            has_root,
            feet,
        })
    }

    fn at(&self, clip: &Clip, t: f32) -> R<(Step, Contacts)> {
        let samples = clip.sample(t);
        let mut v = [0., 0., 0., 0., 0., 0., 1.];
        for (dst, src) in v.iter_mut().zip(self.channels) {
            if let Some(i) = src {
                *dst = *samples
                    .get(i)
                    .ok_or_else(|| host("Animator motion sample out of bounds"))?;
            }
        }
        if let (Some(indices), Some((axes, _))) = (self.projected, clip.root_position) {
            for i in 0..3 {
                if axes[i] {
                    v[i] = *samples
                        .get(indices[i])
                        .ok_or_else(|| host("generic motion sample out of bounds"))?;
                }
            }
        }
        let rotation = Quat::from_slice(&v[3..]);
        if !v.iter().all(|x| x.is_finite()) || rotation.length_squared() < 1e-12 {
            return Err(host("invalid Animator motion transform"));
        }
        let mut contacts = [None; 2];
        for (dst, slots) in contacts.iter_mut().zip(self.feet) {
            let Some(slots) = slots else { continue };
            let mut raw = [0.; 7];
            for (lane, i) in raw.iter_mut().zip(slots) {
                *lane = *samples
                    .get(i)
                    .ok_or_else(|| host("foot contact sample out of bounds"))?;
            }
            let q = Quat::from_slice(&raw[3..]);
            if !raw.iter().all(|v| v.is_finite())
                || !q.length_squared().is_finite()
                || q.length_squared() < 1e-12
            {
                return Err(host("invalid foot contact transform"));
            }
            *dst = Some((Vec3::from_slice(&raw), q.normalize()));
        }
        Ok((
            Step {
                position: Vec3::from_slice(&v),
                rotation: rotation.normalize(),
                feet: [Vec3::ZERO; 2],
                gravity: u8::from(clip.bake_height) as f32,
                ..Step::default()
            },
            contacts,
        ))
    }

    pub(super) fn displacement(&self, clip: &Clip, start: f32, end: f32) -> R<Step> {
        self.displacement_with_loop(clip, start, end, clip.looping)
    }

    pub(super) fn displacement_with_loop(
        &self,
        clip: &Clip,
        start: f32,
        end: f32,
        looping: bool,
    ) -> R<Step> {
        let d = clip.duration();
        if !start.is_finite() || !end.is_finite() || !d.is_finite() {
            return Err(host("invalid Animator motion clock"));
        }
        // A stationary baked clip still participates in gravity blending.
        // Avoid resampling a dense pose just for this scalar.
        if self.projected.is_none()
            && (d == 0.
                || start == end
                || (self.channels.iter().all(Option::is_none)
                    && self.feet.iter().all(Option::is_none)))
        {
            return Ok(Step {
                gravity: u8::from(clip.bake_height) as f32,
                ..Default::default()
            });
        }
        let split = |time: f32| {
            if looping && d > 0. {
                // The f32 quotient can round up to the next integer while the
                // pose clock still samples the end of the preceding cycle.
                let cycles = (f64::from(time) / f64::from(d)).floor() as i64;
                (cycles, time.rem_euclid(d))
            } else {
                (0, time.clamp(0., d))
            }
        };
        let (a, t0) = split(start);
        let (b, t1) = split(end);
        let (from, previous) = self.at(clip, t0)?;
        let (to, current) = if t0 == t1 {
            (from, previous)
        } else {
            self.at(clip, t1)?
        };
        let mut delta = if a == b {
            from.inverse().then(to)
        } else {
            let cycle = self.at(clip, d)?.0.then(self.at(clip, 0.)?.0.inverse());
            from.inverse()
                .then(cycle.repeat(b.saturating_sub(a)))
                .then(to)
        };
        // Unity 2019.4 Win64 D0E3D0..D0EF41. Compose the current foot
        // with root motion, then express it relative to the old contact.
        // A planted foot cancels locomotion even as the body advances.
        for ((old, new), dst) in previous.into_iter().zip(current).zip(&mut delta.feet) {
            if let (Some((p, q)), Some((next, _))) = (old, new) {
                *dst = q.conjugate() * (delta.position + delta.rotation * next - p);
            }
        }
        if let (Some(_), Some((_, neutral))) = (self.projected, clip.root_position) {
            // Displacement may span multiple cycles. Only subtract the
            // current cycle's absolute projection from the local pose.
            delta.extracted = std::mem::take(&mut delta.position);
            delta.remove_from_pose = to.position - Vec3::from_array(neutral);
        }
        Ok(delta)
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Output {
    pub delta: Step,
    pub seconds: f32,
}

impl Output {
    pub(super) fn velocity(self, angular: bool) -> Vec3 {
        if self.seconds == 0. {
            return Vec3::ZERO;
        }
        if angular {
            let q = self.delta.rotation;
            (if q.w < 0. { -q } else { q }).to_scaled_axis() / self.seconds
        } else {
            self.delta.position / self.seconds
        }
    }
}

pub(super) fn output(e: &Engine, id: i32) -> R<Output> {
    Ok(e.animators()?
        .root_outputs
        .get(&id)
        .copied()
        .unwrap_or_default())
}

pub(super) fn apply(e: &Engine, id: i32) -> R<()> {
    let step = output(e, id)?.delta;
    let mut w = e.world()?;
    let tr = w.transform_of(w.owner(id)?)?;
    if step.position != Vec3::ZERO {
        let p = w.world_position(tr)?;
        w.set_world_position(tr, p + step.position)?;
    }
    if step.rotation != Quat::IDENTITY {
        let q = w.world_rotation(tr)?;
        w.set_world_rotation(tr, (q * step.rotation).normalize())?;
    }
    Ok(())
}

// SetTarget stores a normalized state time. Keep its sampled result distinct
// from the root delta applied this frame and from the Transform a handler may
// subsequently move. Windows 2019.4: C0510, BAED0, BAEF0 and E34E6..E375A.
#[derive(Clone, Copy)]
pub(super) struct RootQuery {
    pub time: f32,
    pub pose: Option<(Vec3, Quat)>,
    pub matching: Option<super::root_match::Match>,
}

impl Instance {
    pub(super) fn set_root_target(&mut self, time: f32) -> &mut RootQuery {
        let query = self.root_query.get_or_insert(RootQuery {
            time,
            pose: None,
            matching: None,
        });
        query.time = time;
        query
    }

    pub(super) fn explicit_trajectory(&self, slot: usize) -> bool {
        let mut leaves = Vec::new();
        self.motion.clip_weights(slot, &self.params, 1., &mut leaves);
        !leaves.is_empty() && leaves.iter().all(|&(i, _)| {
            self.motion.trajectories[i].as_ref().is_some_and(|t| t.channels.iter().any(Option::is_some))
        })
    }
}

pub(super) fn target_pose(
    e: &Engine,
    id: i32,
    go: i32,
    inst: &Instance,
    dt: f32,
    query: &mut RootQuery,
    step: &mut Step,
) -> R<Option<(Vec3, Quat)>> {
    if super::props::get_num(e, id, "m_ApplyRootMotion", 0.)? == 0. {
        return Ok(None);
    }
    let motion = &inst.motion;
    let Some((state, time)) = inst.playback.state_cursor(0, false) else {
        query.state_exit();
        return Ok(None);
    };
    let Some(st) = motion.controller.layers[0].states.get(state) else {
        query.state_exit();
        return Ok(None);
    };
    if query.matching.is_some_and(|m| inst.playback.fade(0).is_some()
        || ![st.name_id, st.path_id, st.full_path_id].contains(&m.state))
    {
        query.state_exit();
    }
    let Some(slot) = st.clip else { return Ok(None) };
    let Some(length) = motion.length(slot, &inst.params) else {
        return Ok(None);
    };
    // RootT channels can require a separate avatar-bone extraction pass.
    // Do not treat a body pose as an explicit MotionT/MotionQ trajectory.
    if !inst.explicit_trajectory(slot) {
        query.matching = None;
        e.warn("Animator.SetTarget(Root) requires an explicit root trajectory");
        return Ok(None);
    }
    let end = query.time * length;
    if let Some(matching) = &mut query.matching {
        if let Some((weight, complete)) = matching.advance(time / length, dt / length, query.time) {
            let Some(future) = motion.displacement(slot, time, end, &inst.params)? else {
                return Ok(None);
            };
            let w = e.world()?;
            let tr = w.transform_of(go)?;
            let p = w.world_position(tr)?;
            let q = w.world_rotation(tr)?;
            let scale = w.lossy_scale(tr)?;
            matching.correct(step, if complete { Step::default() } else { future }, weight, p, q, scale);
            if weight >= 1. {
                query.matching = None;
            }
            // E30BE precedes both the root output and the target getters.
            let rotation = (q * step.rotation).normalize();
            return Ok(Some((
                p + q * (scale * step.position) + rotation * (scale * future.position),
                (rotation * future.rotation).normalize(),
            )));
        }
    }
    // The cursor has advanced, but the pre-motion Transform is still the
    // origin. Integrate once from that origin, including any loop crossings.
    let start = time - dt * st.speed;
    let Some(delta) = motion.displacement(slot, start, end, &inst.params)? else {
        return Ok(None);
    };
    let w = e.world()?;
    let tr = w.transform_of(go)?;
    Ok(Some((
        w.world_matrix(tr)?.transform_point3(delta.position),
        (w.world_rotation(tr)? * delta.rotation).normalize(),
    )))
}

pub(super) fn evaluate(inst: &Instance, dt: f32) -> R<Step> {
    let mut sum = Step::default();
    let motion = &inst.motion;
    for (i, &weight) in inst.mixer.weights.iter().enumerate() {
        let w = if i == 0 {
            1.
        } else {
            weight * motion.layers[i].mask.root_weight()
        };
        if w <= 0. {
            continue;
        }
        let state_step = |next| -> R<Option<Step>> {
            let Some((state, t)) = inst.playback.state_cursor(i, next) else {
                return Ok(None);
            };
            let Some(st) = motion.controller.layers[i].states.get(state) else {
                return Ok(None);
            };
            let Some(slot) = st.clip else { return Ok(None) };
            motion.displacement(slot, t - dt * st.speed, t, &inst.params)
        };
        let a = state_step(false)?;
        let b = state_step(true)?;
        if a.is_none() && b.is_none() {
            continue;
        }
        let delta = a
            .unwrap_or_default()
            .mix(b.unwrap_or_default(), inst.playback.state_weight(i, true));
        sum = sum.mix(delta, w);
    }
    Ok(sum)
}

// A nested Animator.Update can evaluate the same Animator, even after the
// script disabled its own listener. Restore the outer target and delta on
// every return path. A top-level evaluation keeps its delta after dispatch.
struct MoveScope<'a> {
    engine: &'a Engine,
    id: i32,
    previous: Option<((Vec3, Quat), Option<Output>)>,
}

fn publish(
    e: &Engine,
    id: i32,
    output: Output,
    target: Option<(Vec3, Quat)>,
) -> R<Option<MoveScope<'_>>> {
    let mut animators = e.animators()?;
    let last = animators.root_outputs.insert(id, output);
    let previous = match target {
        Some(pose) => animators.root_targets.insert(id, pose),
        None => animators.root_targets.remove(&id),
    };
    // Construct the guard lazily. Dropping a discarded guard here would
    // attempt to lock animators again while it is still borrowed.
    Ok((target.is_some() || previous.is_some()).then(|| MoveScope {
        engine: e,
        id,
        previous: previous.map(|pose| (pose, last)),
    }))
}

impl Drop for MoveScope<'_> {
    fn drop(&mut self) {
        if let Ok(mut a) = self.engine.animators() {
            if let Some((pose, output)) = self.previous {
                a.root_targets.insert(self.id, pose);
                if let Some(value) = output {
                    a.root_outputs.insert(self.id, value);
                } else {
                    a.root_outputs.remove(&self.id);
                }
            } else {
                a.root_targets.remove(&self.id);
            }
        }
    }
}

// Release all world and animator locks before user code. A handler may read
// deltaPosition or invoke ApplyBuiltinRootMotion from inside OnAnimatorMove.
pub(super) fn finish(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    go: i32,
    step: Step,
    seconds: f32,
    auto: bool,
) -> R<()> {
    finish_with_states(e, vm, id, go, step, seconds, auto, &Default::default())
}

pub(super) fn finish_with_states(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    go: i32,
    step: Step,
    seconds: f32,
    auto: bool,
    states: &super::runtime_state::callbacks::Frame,
) -> R<()> {
    let mut listeners = Vec::new();
    for script in lifecycle::receivers(e, vm, "OnAnimatorMove")? {
        if e.world()?.owner(script).ok() == Some(go) && lifecycle::receives(e, script)? {
            listeners.push(script);
        }
    }
    let mut target = None;
    // Both OnAnimatorMove and an overridden OnStateMove can call
    // ApplyBuiltinRootMotion. Keep a single target live across both phases.
    let handled = !listeners.is_empty() || states.handles_motion();
    let delta = if auto || handled {
        let w = e.world()?;
        let tr = w.transform_of(go)?;
        let position = w.world_matrix(tr)?.transform_vector3(step.position);
        if handled {
            // Unity's LocomotionSimpleAgent consumes rootPosition before it
            // writes Transform.position. Transform changes (including
            // ApplyBuiltinRootMotion) do not change the shared root pose.
            target = Some((
                w.world_position(tr)? + position,
                (w.world_rotation(tr)? * step.rotation).normalize(),
            ));
        }
        Step {
            position,
            rotation: step.rotation,
            feet: step.feet,
            gravity: step.gravity,
            ..Step::default()
        }
    } else {
        Step {
            gravity: step.gravity,
            ..Default::default()
        }
    };
    let _scope = publish(e, id, Output { delta, seconds }, target)?;
    if !handled {
        if auto {
            apply(e, id)?;
        }
    } else {
        for script in listeners {
            if lifecycle::receives(e, script)? {
                lifecycle::send(e, vm, script, "OnAnimatorMove")?;
            }
        }
        states.pass(e, vm, id, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        managed::{Fields, Value as F},
        native::bind::props,
    };

    #[test]
    #[ignore = "UNITY_GENERIC_ANIMATION_BUNDLES with serialized generic motion clips"]
    fn installed_generic_motion_matches_authored_endpoint_displacement() -> anyhow::Result<()> {
        let mut count = [0; 3];
        let mut checked = 0;
        let mut worst = 0f32;
        for path in
            std::env::split_paths(&std::env::var_os("UNITY_GENERIC_ANIMATION_BUNDLES").unwrap())
        {
            let bundle =
                crate::bundle::Bundle::open(crysirror_resource::io::memory(std::fs::read(path)?))?;
            for node in bundle.nodes.iter().filter(|n| n.flags & 4 != 0) {
                let file = crate::SerializedFile::open(bundle.reader(node))?;
                for object in file.objects.iter().filter(|o| o.class_id == 74) {
                    let fields = file.decode(object)?;
                    if fields.bool("m_Legacy") != Some(false) {
                        continue;
                    }
                    let m = fields.fields("m_MuscleClip").unwrap();
                    let clip = Clip::decode(&fields)?;
                    let Some(track) = Track::read(&clip) else {
                        continue;
                    };
                    if !track.has_root || clip.duration() <= 0. {
                        continue;
                    }
                    let duration = clip.duration();
                    let step = track.displacement(&clip, 0., duration)?;
                    // The clip's start/stop transforms provide an independent
                    // displacement reference. m_AverageSpeed is a separate
                    // import statistic and need not integrate to that delta.
                    let endpoint =
                        |key| Vec3::from_slice(&m.fields(key).unwrap().components("t").unwrap());
                    let displacement = step.extracted + step.position;
                    let xz = !m.bool("m_LoopBlendPositionXZ").unwrap();
                    let y = !m.bool("m_LoopBlendPositionY").unwrap();
                    let mask = Vec3::from_array([xz, y, xz].map(|b| u8::from(b) as f32));
                    let expected = (endpoint("m_StopX") - endpoint("m_StartX")) * mask;
                    let err = displacement.distance(expected);
                    worst = worst.max(err);
                    assert!(
                        err < 1e-5,
                        "motion delta {displacement:?} != {expected:?} at {}",
                        object.path_id
                    );
                    assert_eq!(track.projected.is_some(), xz || y);
                    let reverse = track.displacement(&clip, duration, 0.)?;
                    assert!((reverse.extracted + step.extracted).length() < 1e-5);
                    if let Some(indices) = track.projected {
                        let (mask, neutral) = clip.root_position.unwrap();
                        for t in [0., duration * 0.31, duration * 0.98] {
                            let s = track.displacement(&clip, t, t)?;
                            assert_eq!(s.extracted, Vec3::ZERO);
                            let values = clip.sample(t);
                            for axis in 0..3 {
                                if mask[axis] {
                                    let rest = values[indices[axis]] - s.remove_from_pose[axis];
                                    assert!((rest - neutral[axis]).abs() < 1e-5);
                                } else {
                                    assert_eq!(s.remove_from_pose[axis], 0.);
                                }
                            }
                        }
                        count[if mask[1] { 1 } else { 2 }] += 1;
                    } else {
                        count[0] += 1;
                    }
                    checked += 1;
                }
            }
        }
        eprintln!(
            "generic motion verified {checked}, baked/Y/XZ {count:?}, max displacement error {worst}"
        );
        assert!(count.into_iter().all(|x| x > 0));
        Ok(())
    }
    fn clip(looping: bool, spin: bool) -> Clip {
        let mut f = Fields::default();
        let mut set = |k: &str, v: F| props::set_field(&mut f, k, v);
        let mut slots = Vec::new();
        for attr in [0, 1, 2, 3, 4, 5, 6, 8] {
            slots.push(F::Struct(Fields(vec![
                ("attribute".into(), F::Int(attr)),
                ("customType".into(), F::Int(8)),
                ("typeID".into(), F::Int(95)),
            ])));
        }
        set("m_ClipBindingConstant.genericBindings", F::Array(slots));
        set("m_MuscleClip.m_StopTime", F::Float(1.));
        set("m_MuscleClip.m_LoopTime", F::Bool(looping));
        set("m_MuscleClip.m_Clip.m_DenseClip.m_FrameCount", F::Int(2));
        set("m_MuscleClip.m_Clip.m_DenseClip.m_CurveCount", F::Int(8));
        set("m_MuscleClip.m_Clip.m_DenseClip.m_SampleRate", F::Float(1.));
        let q = if spin {
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)
        } else {
            Quat::IDENTITY
        };
        set(
            "m_MuscleClip.m_Clip.m_DenseClip.m_SampleArray",
            F::Floats(vec![
                4., 0., 2., 0., 0., 0., 1., 23., 4., 0., 3., q.x, q.y, q.z, q.w, 42.,
            ]),
        );
        Clip::decode(&f).unwrap()
    }
    #[test]
    fn contacts_cancel_translation_and_rotate_into_the_previous_foot_frame() {
        let mut data = Fields::default();
        let mut set = |name: &str, value| props::set_field(&mut data, name, value);
        let channels = (0..7)
            .chain(14..28)
            .map(|attr| {
                F::Struct(Fields(vec![
                    ("attribute".into(), F::Int(attr)),
                    ("customType".into(), F::Int(8)),
                    ("typeID".into(), F::Int(95)),
                ]))
            })
            .collect();
        set("m_ClipBindingConstant.genericBindings", F::Array(channels));
        set("m_MuscleClip.m_StopTime", F::Float(1.));
        set("m_MuscleClip.m_Clip.m_DenseClip.m_FrameCount", F::Int(2));
        set("m_MuscleClip.m_Clip.m_DenseClip.m_CurveCount", F::Int(21));
        set("m_MuscleClip.m_Clip.m_DenseClip.m_SampleRate", F::Float(1.));
        let k = std::f32::consts::FRAC_1_SQRT_2;
        set(
            "m_MuscleClip.m_Clip.m_DenseClip.m_SampleArray",
            F::Floats(vec![
                0., 0., 0., 0., 0., 0., 1., -1., 0., 0., 0., 0., 0., 1., 1., 0., 0., 0., k, 0., k,
                0., 0., 1., 0., 0., 0., 1., -1., 0., -1., 0., 0., 0., 1., 1., 1., 0., 0., k, 0., k,
            ]),
        );
        let clip = Clip::decode(&data).unwrap();
        let track = Track::read(&clip).unwrap();
        for (from, to) in [(0., 1.), (0.6, 0.1), (0.3, 0.3)] {
            let step = track.displacement(&clip, from, to).unwrap();
            assert_eq!(step.feet[0], Vec3::ZERO);
            assert!(step.feet[1].abs_diff_eq((Vec3::Y - Vec3::X) * (to - from), 1e-5));
        }
        let forward = track.displacement(&clip, 0., 1.).unwrap();
        let partial = Step::default().mix(forward, 0.25);
        assert!(partial.feet[1].abs_diff_eq((Vec3::Y - Vec3::X) * 0.25, 1e-5));
    }

    #[test]
    fn playable_loop_override_is_local_to_both_pose_and_motion() {
        for source in [false, true] {
            let c = clip(source, false);
            let track = Track::read(&c).unwrap();
            for (looping, expected_z, travel) in [(true, 2.25, 1.5), (false, 3., 0.25)] {
                let pose = c.bound_pose_with_loop(2.25, looping);
                assert_eq!(pose[2].2, expected_z);
                for (a, b, z) in [(0.75, 2.25, travel), (2.25, 0.75, -travel)] {
                    let step = track.displacement_with_loop(&c, a, b, looping).unwrap();
                    assert!(step.position.abs_diff_eq(Vec3::Z * z, 1e-5));
                }
            }
            assert_eq!(c.bound_pose(1.)[2].2, if source { 2. } else { 3. });
            let step = track.displacement(&c, -0.25, 0.25).unwrap();
            assert_eq!(step.position.z, if source { 0.5 } else { 0.25 });
        }
    }

    #[test]
    fn loop_travel_matches_pose_clock_at_rounded_cycle_boundaries() {
        let mut c = clip(true, false);
        c.stop = 0.3;
        let motion = Track::read(&c).unwrap();
        // 1.5 / 0.3 rounds to 5 in f32, but the actual phase is just below 0.3.
        for (start, end) in [(1.49, 1.5), (1.5, 1.51), (-1.51, -1.5), (-1.5, -1.49)] {
            for (a, b) in [(start, end), (end, start)] {
                let step = motion.displacement(&c, a, b).unwrap();
                assert!(
                    step.position.abs_diff_eq(Vec3::Z * (b - a), 1e-5),
                    "{a} -> {b}: {:?}",
                    step.position
                );
            }
        }
    }

    #[test]
    fn generic_motion_separates_loop_travel_from_pose_and_blends() {
        let mut c = clip(true, false);
        for (i, b) in c.bindings[..7].iter_mut().enumerate() {
            b.attribute = 7 + i as u32;
        }
        c.bindings[7].class_id = 114;
        c.root_position = Some(([true, false, true], [4., 0., 2.]));
        c.bake_height = true;
        let track = Track::read(&c).unwrap();
        let f = track.displacement(&c, 0.75, 2.25).unwrap();
        let rev = track.displacement(&c, 2.25, 0.75).unwrap();
        assert_eq!(f.extracted, Vec3::Z * 1.5);
        assert_eq!(f.remove_from_pose, Vec3::Z * 0.25);
        assert_eq!(f.position, Vec3::ZERO);
        assert_eq!(rev.extracted, -f.extracted);
        assert_eq!(rev.remove_from_pose, Vec3::Z * 0.75);
        let still = track.displacement(&c, 0.75, 0.75).unwrap();
        assert_eq!(still.extracted, Vec3::ZERO);
        assert_eq!(still.remove_from_pose, rev.remove_from_pose);
        let original_stop = c.stop;
        c.stop = 0.3;
        for (a, b) in [(1.49, 1.5), (1.51, 1.5), (1.5, 1.51), (1.5, 1.49)] {
            let step = track.displacement(&c, a, b).unwrap();
            assert!(step.extracted.abs_diff_eq(Vec3::Z * (b - a), 1e-5));
            let local = Vec3::Z * b.rem_euclid(c.stop);
            assert!(step.remove_from_pose.abs_diff_eq(local, 1e-5));
        }
        c.stop = original_stop;
        let mix = Step::default().mix(f, 0.5);
        assert_eq!(mix.extracted, Vec3::Z * 0.75);
        assert_eq!(mix.remove_from_pose, Vec3::Z * 0.125);
        assert_eq!(mix.gravity, 0.5);
        c.bindings[7].class_id = 95;
        c.bindings[7].attribute = 0;
        let separate = Track::read(&c).unwrap().displacement(&c, 0., 1.).unwrap();
        assert_eq!(separate.extracted, Vec3::ZERO);
        assert_eq!(separate.position, Vec3::X * 19.);
    }
    #[test]
    fn motion_crossings_reverse_and_pose_separation() {
        let c = clip(true, false);
        let tr = Track::read(&c).unwrap();
        let displacement = |a, b| tr.displacement(&c, a, b).unwrap().position;
        assert_eq!(displacement(0.75, 1.25), Vec3::Z * 0.5);
        assert_eq!(displacement(0.25, -1.25), -Vec3::Z * 1.5);
        assert_eq!(displacement(0.5, 0.5), Vec3::ZERO);
        assert!(tr.displacement(&c, f32::NAN, 1.).is_err());
        let d = clip(false, false);
        assert_eq!(
            tr.displacement(&d, 0.75, 3.).unwrap().position,
            Vec3::Z * 0.25
        );
        let mut b = c.bindings[7].clone();
        assert!(lane(&b).is_none());
        b.custom = 0;
        b.attribute = crc32("MotionQ.w");
        assert_eq!(lane(&b), Some(6));
        b.attribute = crc32("RootQ.w");
        assert_eq!(lane(&b), None);
    }
    #[test]
    fn turning_motion_composes_about_the_start_and_takes_short_arc() {
        let c = clip(true, true);
        let tr = Track::read(&c).unwrap();
        let forward = tr.displacement(&c, 0., 2.).unwrap();
        assert!(forward.position.abs_diff_eq(Vec3::Z + Vec3::X, 1e-5));
        let back = tr.displacement(&c, 2., 0.).unwrap();
        let identity = forward.then(back);
        assert!(identity.position.length() < 1e-5 && identity.rotation.w.abs() > 0.99999);
        let mut output = Output {
            delta: tr.displacement(&c, 0., 1.).unwrap(),
            seconds: 0.5,
        };
        output.delta.rotation = -output.delta.rotation;
        assert!(
            output
                .velocity(true)
                .abs_diff_eq(Vec3::Y * std::f32::consts::PI, 1e-5)
        );
    }
    #[test]
    fn nested_motion_dispatch_restores_target_and_delta_after_error() -> anyhow::Result<()> {
        let e = crate::native::session::empty_engine("2019.4.9f1", [64, 64]);
        let pose = (Vec3::Y, Quat::from_rotation_y(0.5));
        let outer = Output {
            delta: Step { position: Vec3::X, ..Default::default() },
            seconds: 0.25,
        };
        let _other = publish(&e, 2, outer, Some(pose))?;
        {
            let _outer = publish(&e, 1, outer, Some(pose))?;
            for target in [Some((Vec3::Z, Quat::IDENTITY)), None] {
                let fail = || -> R<()> {
                    let _nested = publish(&e, 1, Output::default(), target)?;
                    assert_eq!(e.animators()?.root_targets.get(&1).copied(), target);
                    assert_eq!(output(&e, 1)?.delta.position, Vec3::ZERO);
                    Err(host("nested animation failed"))
                };
                assert!(fail().is_err());
                assert_eq!(e.animators()?.root_targets.get(&1), Some(&pose));
                assert_eq!(output(&e, 1)?.delta.position, Vec3::X);
            }
        }
        assert!(!e.animators()?.root_targets.contains_key(&1));
        assert_eq!(e.animators()?.root_targets.get(&2), Some(&pose));
        assert_eq!(output(&e, 1)?.velocity(false), Vec3::X * 4.);
        Ok(())
    }

    #[test]
    #[ignore = "requires matching CoreModule, AIModule, AnimationModule with IAnimationJob, mcs and UNITY_QA_STATE"]
    fn installed_detached_agent_and_animator_move_share_two_player_frames() -> anyhow::Result<()> {
        use crate::{
            native::{bind, bind::nav_settings::test_hooks, session},
            navmesh::build::{Settings, build},
        };
        use anyhow::Context;
        use std::{env, fs, path::PathBuf};

        let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
        let mut vm = Runtime::with_game_config(Default::default());
        for name in ["Unity.Scripting", "UnityEngine.ScriptingModule", "UnityEngine.ManagedKernelModule", "UnityEngine.BurstModule"] {
            let path = dir.join(format!("{name}.dll"));
            if path.is_file() {
                vm.load_assembly(&fs::read(path)?)?;
            }
        }
        let mut mcs = std::process::Command::new("mcs");
        for module in ["Core", "AI", "Animation"] {
            let path = dir.join(format!("UnityEngine.{module}Module.dll"));
            let asm = vm.load_assembly(&fs::read(&path)?)?;
            mcs.arg(format!("-r:{}", path.display()));
            if module == "Animation" && vm.find_type(asm, "UnityEngine.Experimental.Animations.IAnimationJob").is_ok() {
                mcs.arg("-define:EXPERIMENTAL");
            }
        }
        crate::burst::install(&mut vm);
        let e = session::empty_engine(&env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
        e.files()?.without_player();
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Locomotion", "Locomotion.unity", 0);
        e.world()?.active_scene = scene;
        *e.clock.lock().unwrap() = crate::native::Clock {
            time_scale: 1., maximum_delta: 0.25, fixed_delta: 0.02, ..Default::default()
        };

        let scratch = PathBuf::from(env::var("UNITY_QA_STATE")?)
            .join(format!("motion-nav-{}", std::process::id()));
        fs::create_dir_all(&scratch)?;
        let source = scratch.join("Locomotion.cs");
        fs::write(&source, r#"
using UnityEngine;
using UnityEngine.AI;
using UnityEngine.Animations;
using UnityEngine.Playables;
#if EXPERIMENTAL
using UnityEngine.Experimental.Animations;
#endif
public struct Walk : IAnimationJob {
    public float speed;
    public void ProcessRootMotion(AnimationStream stream) {
        stream.velocity = new Vector3(speed, 3f, -1f);
    }
    public void ProcessAnimation(AnimationStream stream) {}
}
public sealed class Locomotion : MonoBehaviour {
    public Animator anim;
    public NavMeshAgent agent;
    public Vector3 before, simulated, root, after, next;
    public int moves, enables, disables;
    bool detachParent;
    void OnEnable() { enables++; }
    void OnDisable() { disables++; }
    void OnBeforeTransformParentChanged() {
        if (detachParent) transform.parent.gameObject.SetActive(false);
    }
    static PlayableGraph graph;
    public static NavMeshData Data() { return new NavMeshData(0); }
    public static Locomotion Setup(NavMeshData data) {
        NavMesh.AddNavMeshData(data);
        var actor = new GameObject();
        actor.transform.SetParent(new GameObject().transform, false);
        var s = actor.AddComponent<Locomotion>();
        s.anim = actor.AddComponent<Animator>();
        s.anim.applyRootMotion = true;
        s.agent = actor.AddComponent<NavMeshAgent>();
        s.detachParent = true;
        actor.transform.SetParent(new GameObject().transform, false);
        s.detachParent = false;
        if (!s.agent.Warp(Vector3.zero)) throw new System.Exception("agent placement");
        s.agent.updateRotation = false;
        s.agent.updatePosition = false;
        s.agent.baseOffset = 0.25f;
        s.agent.velocity = new Vector3(-1f, 0f, 2f);
        actor.transform.position = new Vector3(1f, 7f, 1f);
        graph = PlayableGraph.Create("Locomotion");
        var walk = AnimationScriptPlayable.Create(graph, new Walk { speed = 2f }, 0);
        var output = AnimationPlayableOutput.Create(graph, "walk", s.anim);
        output.SetSourcePlayable(walk);
        graph.Play();
        return s;
    }
    public void Update() {
        before = transform.position;
        simulated = agent.nextPosition;
        agent.velocity = new Vector3(-1f, 0f, 2f);
    }
    public void OnAnimatorMove() {
        moves++;
        root = anim.rootPosition;
        var p = root;
        p.y = agent.nextPosition.y;
        transform.position = p;
    }
    public void LateUpdate() {
        after = transform.position;
        next = agent.nextPosition;
        if (moves == 1) agent.baseOffset = 0.75f;
    }
    static NavMeshAgent mover;
    static NavMeshObstacle blocker;
    public static bool Route(bool obstruct) {
        if (mover == null) {
            var go = new GameObject();
            go.transform.position = new Vector3(-2f, 0f, 0f);
            mover = go.AddComponent<NavMeshAgent>();
            blocker = new GameObject().AddComponent<NavMeshObstacle>();
            blocker.shape = NavMeshObstacleShape.Box;
            blocker.carving = false;
            blocker.size = new Vector3(0.75f, 2f, 0.75f);
            blocker.center = new Vector3(-2f, 1f, 1.5f);
        }
        blocker.enabled = obstruct;
        return mover.Warp(new Vector3(-2f, 0f, 0f)) && mover.SetDestination(new Vector3(-2f, 0f, 3f));
    }
    public static Vector3 Steering() { return mover.desiredVelocity; }
    public static void Block(float x, bool enabled) {
        blocker.enabled = enabled;
        blocker.carveOnlyStationary = false;
        blocker.carving = true;
        blocker.center = new Vector3(x, 1f, 1.5f);
    }
    public static int Inspect(float x) {
        NavMeshHit hit;
        int bits = NavMesh.SamplePosition(new Vector3(x, 0f, 1.5f), out hit, 0.2f, -1) ? 1 : 0;
        if (NavMesh.Raycast(new Vector3(x,0f,0f), new Vector3(x,0f,3f), out hit, -1)) bits |= 2;
        return bits;
    }
    public static void Close() { graph.Destroy(); }
}
"#)?;
        let built = mcs.current_dir(&scratch).args([
            "-target:library", "-r:Facades/netstandard", "-out:Locomotion.dll", "Locomotion.cs",
        ]).output()?;
        fs::remove_file(source)?;
        anyhow::ensure!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        let dll = scratch.join("Locomotion.dll");
        let probe = vm.load_assembly(&fs::read(&dll)?)?;
        fs::remove_file(dll)?;
        fs::remove_dir(scratch)?;

        // Register a flat built mesh through the retail NavMeshData wrapper.
        let data = vm.invoke_static(probe, "Locomotion", "Data", &[])?.context("data")?;
        let _data = vm.root(data.as_object()?)?;
        let asset = e.world()?.id(&data)?;
        let a = Vec3::new(-4., 0., -4.);
        let b = Vec3::new(-4., 0., 4.);
        let mesh = build(&[([a, b, -a], 0), ([a, -a, -b], 0)], &[],
            (Vec3::splat(-5.), Vec3::splat(5.)), &Settings {
                radius: 0.5, height: 2., slope_degrees: 45., climb: 0.4, cell: 0.1, min_region_area: 0.,
            });
        let floor = mesh.sample(Vec3::ZERO, 0.2, u32::MAX).context("walkable floor")?.point.y;
        test_hooks::replace_surface(&e, asset, mesh)?;
        let actor = vm.invoke_static(probe, "Locomotion", "Setup", &[data])?.context("actor")?.as_object()?;
        let _actor = vm.root(actor)?;
        let result = (|| -> anyhow::Result<()> {
            // The old parent was disabled by the pre-change callback.
            // The new one must re-enable the script as well as the agent.
            assert_eq!(vm.get_field(actor, "disables")?.as_i32()?, 1);
            assert_eq!(vm.get_field(actor, "enables")?.as_i32()?, 2);
            let mut previous = Vec3::new(1., 7., 1.);
            for frame in 1..=2 {
                e.clock.lock().unwrap().advance_frame(125, frame * 125);
                lifecycle::frame(&e, &mut vm)?;
                let t = frame as f32 * 0.125;
                let height = floor + if frame == 1 { 0.25 } else { 0.75 };
                let nav = Vec3::new(-t, height, 2. * t);
                let goal = previous + Vec3::new(2., 3., -1.) * 0.125;
                let after = Vec3::new(1. + 2. * t, height, 1. - t);
                anyhow::ensure!(vm.get_field(actor, "moves")?.as_i32()? == frame as i32,
                    "frame {frame} callback count, log {:?}", e.log.lock().unwrap());
                for (name, expected) in [
                    ("before", previous), ("simulated", nav), ("root", goal),
                    ("after", after), ("next", nav),
                ] {
                    let v = vm.get_field(actor, name)?;
                    let actual = e.layouts.vec3(&mut vm, &v)?;
                    anyhow::ensure!(actual.abs_diff_eq(expected, 1e-4),
                        "frame {frame} {name}: {actual} expected {expected}");
                }
                previous = after;
            }
            Ok(())
        })();
        vm.invoke_static(probe, "Locomotion", "Close", &[])?;
        result?;
        // Use the installed AI wrappers without depending on a specific
        // player's scenes, runtime initialization list or boot callbacks.
        for obstruct in [false, true, false] {
            let flag = crysirror_dotnet::clr::Value::I32(i32::from(obstruct));
            let ok = vm.invoke_static(probe, "Locomotion", "Route", &[flag])?.context("route")?;
            anyhow::ensure!(ok.as_i32()? != 0, "route rejected");
            bind::nav_settings::agent_frame(&e, 0.125)?;
            let v = vm.invoke_static(probe, "Locomotion", "Steering", &[])?.context("steering")?;
            let actual = e.layouts.vec3(&mut vm, &v)?;
            anyhow::ensure!(actual.z > 0. && (actual.x.abs() > 0.001) == obstruct,
                "obstacle enabled={obstruct} steering={actual}");
        }
        // Move the cut between otherwise open lanes. The untouched source
        // must become walkable again without re-registering the instance.
        for (x, enabled, expected) in [(-2., true, [2,1]), (2., true, [1,2]), (2., false, [1,1])] {
            use crysirror_dotnet::clr::Value;
            vm.invoke_static(probe, "Locomotion", "Block", &[Value::F32(x), Value::I32(i32::from(enabled))])?;
            bind::nav_settings::agent_frame(&e, 0.125)?;
            for (lane, want) in [-2., 2.].into_iter().zip(expected) {
                let bits = vm.invoke_static(probe, "Locomotion", "Inspect", &[Value::F32(lane)])?
                    .context("carved surface")?.as_i32()?;
                anyhow::ensure!(bits == want, "obstacle {x} enabled={enabled} lane={lane} sample/ray bits {bits}, expected {want}");
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "UNITY_FRAMEWORK_DIR (Mono Managed with sibling globalgamemanagers) and UNITY_FRAMEWORK_VERSION"]
    fn installed_animator_injected_play_crossfade_interruption() -> anyhow::Result<()> {
        use crate::{
            ObjectInfo, PPtr, SerializedFile,
            native::{assets::Source, bind::{self, core}, session, world::Kind},
        };
        use anyhow::Context;
        use crysirror_dotnet::clr::{Value, metadata::TypeSig};
        use std::{collections::HashMap, env, fs, path::PathBuf};

        const OWNER: &str = "UnityEngine.Animator";
        let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
        let version = env::var("UNITY_FRAMEWORK_VERSION")?;
        let manager = SerializedFile::open(crysirror_resource::io::memory(fs::read(
            dir.parent().context("missing player data directory")?.join("globalgamemanagers"),
        )?))?;
        assert_eq!(manager.unity_version, version);
        let platform = manager.platform;
        let e = session::empty_engine_for_target(&version, [64, 64], Some(platform));
        let external = vec![None; manager.externals.len()];
        let index = e.files()?.register_content(
            "globalgamemanagers".into(), manager, external, HashMap::new(),
        );
        e.bundles()?.resource_file = Some(index);
        let mut vm = Runtime::with_game_config(Default::default());
        for module in ["SharedInternals", "ManagedKernel", "Scripting", "Core", "Animation"] {
            let p = dir.join(format!("UnityEngine.{module}Module.dll"));
            if p.is_file() {
                vm.load_assembly(&fs::read(p)?)?;
            }
        }
        let asm = super::super::parameters::animator_module(&vm, &e).context("Animator module")?;
        bind::install(&mut vm, &e);
        let owner = vm.find_type(asm, OWNER)?;
        let injected = |name: &str, args: &[TypeSig]| -> anyhow::Result<_> {
            let method = vm.find_method(asm, OWNER, name, args.len())?;
            let def = vm.assembly(asm)?.method(method.token)?;
            assert_eq!(def.owner, owner.token);
            assert_eq!(def.name, name);
            assert_eq!(def.flags & 7, 1);
            assert!(bind::matches_static_icall(def, args, &TypeSig::Void), "{name}");
            assert!(vm.has_any_binding(OWNER, name, args.len(), true), "{name}");
            Ok(method)
        };
        let play_args = [TypeSig::I, TypeSig::I4, TypeSig::I4, TypeSig::R4];
        let fade_args = [TypeSig::I, TypeSig::I4, TypeSig::R4, TypeSig::I4, TypeSig::R4, TypeSig::R4];
        let play = injected("Play_Injected", &play_args)?;
        let fixed_play = injected("PlayInFixedTime_Injected", &play_args)?;
        let fade = injected("CrossFade_Injected", &fade_args)?;
        let fixed_fade = injected("CrossFadeInFixedTime_Injected", &fade_args)?;
        let update = if vm.has_any_binding(OWNER, "Update_Injected", 2, true) {
            Some(injected("Update_Injected", &[TypeSig::I, TypeSig::R4])?)
        } else {
            None
        };

        // Synthetic controller and decoded clip only. Use the normal file-backed
        // controller lookup and pending-command queue without a player level.
        let file = SerializedFile {
            unity_version: version.clone(), platform, format: 17, big_endian: false,
            types: vec![], ref_types: vec![], externals: vec![], external_guids: vec![],
            objects: vec![ObjectInfo {
                path_id: 1, offset: 0, size: 0, type_id: 91, class_id: 91, type_index: None,
            }],
            by_path: HashMap::from([(1, 0)]),
            source: crysirror_resource::io::memory(Vec::new()),
        };
        let file = e.files()?.register_content("play".into(), file, vec![], HashMap::new());
        let mut fields = Fields::default();
        props::set_field(&mut fields, "m_ClipBindingConstant.genericBindings", F::Array(vec![
            F::Struct(Fields(vec![("typeID".into(), F::Int(4)), ("attribute".into(), F::Int(1))])),
        ]));
        // Root Transform.localPosition.x = 4 * seconds for two seconds.
        props::set_field(&mut fields, "m_MuscleClip.m_StopTime", F::Float(2.));
        props::set_field(&mut fields, "m_MuscleClip.m_Clip.m_DenseClip", F::Struct(Fields(vec![
            ("m_FrameCount".into(), F::Int(2)),
            ("m_CurveCount".into(), F::Int(3)),
            ("m_SampleRate".into(), F::Float(0.5)),
            ("m_SampleArray".into(), F::Floats(vec![0., 0., 0., 8., 0., 0.])),
        ])));
        let motion = controller_with_states(Clip::decode(&fields)?, &[1, 2, 3])?.motion;
        e.animators()?.controllers.insert(Source { file, path_id: 1 }, Ok(motion));
        let scene = e.world()?.new_scene("Play", "Play.unity", 0);
        e.world()?.scene_mut(scene).unwrap().loaded = true;
        e.world()?.active_scene = scene;
        let go = core::create_game_object(&e, &mut vm, None, "Play", false)?;
        let id = core::add_component(&e, &mut vm, go, &owner)?;
        let tr = e.world()?.transform_of(go)?;
        {
            let mut w = e.world()?;
            let Kind::Component(c) = &mut w.obj_mut(id)?.kind else { unreachable!() };
            c.file = Some(file);
            props::set_field(&mut c.fields, "m_Controller", F::PPtr(PPtr { file_id: 0, path_id: 1 }));
        }
        let receiver = Value::NativeInt(id as isize);
        let tick = |vm: &mut Runtime, dt: f32| -> anyhow::Result<()> {
            if let Some(method) = &update {
                vm.invoke(method.clone(), &[receiver.clone(), Value::F32(dt)])?;
            } else {
                super::super::update(&e, vm, id, dt)?;
            }
            Ok(())
        };
        let pose = || -> anyhow::Result<_> {
            let x = e.world()?.local_position(tr)?.x;
            let animators = e.animators()?;
            let p = &animators.instances[&id].playback;
            Ok((x, p.state_cursor(0, false), p.state_cursor(0, true), p.fade(0)))
        };
        use Value::{F32, I32};
        tick(&mut vm, 0.)?;
        vm.invoke(play, &[receiver.clone(), I32(2), I32(0), F32(0.25)])?;
        assert_eq!(pose()?, (0., Some((0, 0.)), None, None));
        tick(&mut vm, 0.)?;
        assert_eq!(pose()?, (2., Some((1, 0.5)), None, None));
        vm.invoke(fade, &[receiver.clone(), I32(3), F32(0.5), I32(0), F32(0.75), F32(0.25)])?;
        tick(&mut vm, 0.)?;
        let mixed = (3., Some((1, 0.5)), Some((2, 1.5)), Some((0.25, 1.)));
        assert_eq!(pose()?, mixed);
        vm.invoke(fixed_fade, &[receiver.clone(), I32(1), F32(1.), I32(0), F32(0.), F32(0.)])?;
        assert_eq!(pose()?, mixed, "interruption must wait for evaluation");
        tick(&mut vm, 0.)?;
        assert_eq!(pose()?, (3., Some((1, 0.5)), Some((0, 0.)), Some((0., 1.))));
        tick(&mut vm, 0.25)?;
        // A frozen x=3 blended with x=1 at 25%, not either old moving cursor.
        assert_eq!(pose()?, (2.5, Some((1, 0.75)), Some((0, 0.25)), Some((0.25, 1.))));
        vm.invoke(fixed_play, &[receiver.clone(), I32(3), I32(0), F32(0.5)])?;
        tick(&mut vm, 0.)?;
        assert_eq!(pose()?, (2., Some((2, 0.5)), None, None));
        let route = if update.is_some() { "Update_Injected" } else { "native update fallback" };
        println!("{version} target={platform} {route}: injected Play and CrossFade (normalized + fixed), synthetic Transform x=0,2,3,3,2.5,2");
        Ok(())
    }

    fn controller_instance(c: Clip) -> anyhow::Result<Instance> {
        controller_with_states(c, &[1])
    }

    fn controller_with_states(c: Clip, ids: &[u32]) -> anyhow::Result<Instance> {
        use super::super::{Controller, Motion, Playback, info, layers, parameters};
        use crate::{animator::{Layer, State}, native::assets::Source};
        let controller = Controller {
            layers: vec![Layer {
                any_state: Vec::new(),
                states: ids.iter().map(|&id| State {
                    name_id: id,
                    path_id: id,
                    full_path_id: id,
                    clip: Some(0),
                    speed: 1.,
                    write_defaults: false,
                    transitions: vec![],
                }).collect(),
                default_state: 0,
                weight: 1.,
            }],
            ..Default::default()
        };
        let mut fields = Fields::default();
        let state = Fields(vec![("m_Loop".into(), F::Bool(c.looping))]);
        let machine = Fields(vec![("m_StateConstantArray".into(), F::Array(vec![F::Struct(state); ids.len()]))]);
        props::set_field(&mut fields, "m_Controller.m_LayerArray", F::Array(vec![F::Struct(Fields::default())]));
        props::set_field(&mut fields, "m_Controller.m_StateMachineArray", F::Array(vec![F::Struct(machine)]));
        let motion = Motion {
            layers: info::layers(&fields, &controller)?,
            parameters: parameters::Table::decode(&fields, &controller, &Default::default())?,
            trajectories: vec![Track::read(&c)],
            clips: vec![Some(c)],
            clip_assets: vec![None],
            controller,
            defaults: Default::default(),
            curve_parameters: vec![],
            trees: vec![],
            script_types: vec![],
            channels: Default::default(),
        };
        Ok(Instance {
            source: Source {
                file: 0,
                path_id: 1,
            },
            override_version: None,
            root_query: None,
            playback: Playback::new(&motion.controller),
            params: Default::default(),
            scalars: Default::default(),
            mixer: layers::Mixer::new(&motion.controller),
            pending_play: Default::default(),
            motion: std::sync::Arc::new(motion),
        })
    }

    #[test]
    #[ignore = "requires matching CoreModule and AnimationModule"]
    fn installed_animator_set_target_root_samples_world_pose() -> anyhow::Result<()> {
        use crate::native::{bind, session};
        use crysirror_dotnet::clr::Value;
        let mut vm = Runtime::with_game_config(Default::default());
        let path = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        vm.load_assembly(&std::fs::read(path.join("UnityEngine.CoreModule.dll"))?)?;
        let asm = vm.load_assembly(&std::fs::read(path.join("UnityEngine.AnimationModule.dll"))?)?;
        let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Prediction", "Prediction.unity", 0);
        e.world()?.active_scene = scene;
        let parent = bind::core::create_game_object(&e, &mut vm, None, "parent", false)?;
        let go = bind::core::create_game_object(&e, &mut vm, None, "root", false)?;
        let tr = e.world()?.transform_of(go)?;
        let start = Vec3::new(3., 4., 5.);
        let base = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        {
            let mut world = e.world()?;
            let pt = world.transform_of(parent)?;
            world.set_local_position(pt, start)?;
            world.set_local_rotation(pt, base)?;
            world.tr_mut(pt)?.scale = Vec3::splat(2.);
            world.mark_scale_changed(pt);
            world.set_parent(tr, Some(pt), false)?;
        }
        let name = "UnityEngine.Animator";
        let ty = vm.find_type(asm, name)?;
        let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
        let this = e.world()?.wrapper(id)?;
        let invoke = |vm: &mut Runtime, method: &str, args: &[Value]| -> anyhow::Result<_> {
            let m = vm.find_method(asm, name, method, args.len())?;
            let mut params = vec![this.clone()];
            params.extend_from_slice(args);
            Ok(vm.invoke(m, &params)?)
        };
        let query = |vm: &mut Runtime| -> anyhow::Result<(Vec3, Quat)> {
            let p = invoke(vm, "get_targetPosition", &[])?.unwrap();
            let q = invoke(vm, "get_targetRotation", &[])?.unwrap();
            Ok((e.layouts.vec3(vm, &p)?, e.layouts.quat(vm, &q)?))
        };
        let request = |vm: &mut Runtime, index: i32, time: f32| {
            invoke(vm, "SetTarget", &[Value::I32(index), Value::F32(time)])
        };
        invoke(&mut vm, "set_applyRootMotion", &[Value::I32(1)])?;
        e.animators()?.instances.insert(id, controller_instance(clip(false, true))?);
        request(&mut vm, 0, 1.)?;
        assert_eq!(query(&mut vm)?, (Vec3::ZERO, Quat::IDENTITY));
        // The clip advances one local metre along +Z and turns 90 degrees
        // about Y. Its authored (4,0,2) starting point must cancel.
        let sample = |vm: &mut Runtime| -> anyhow::Result<Step> {
            Ok(super::super::sample_controller(&e, vm, id, go, 0.25)?.2)
        };
        let step = sample(&mut vm)?;
        let (end, facing) = query(&mut vm)?;
        assert!(end.abs_diff_eq(start - Vec3::Y * 2., 1e-5), "{end}");
        assert!(facing.abs_diff_eq(base * Quat::from_rotation_y(std::f32::consts::FRAC_PI_2), 1e-5));
        assert!(e.world()?.world_position(tr)?.abs_diff_eq(start, 1e-5));
        finish(&e, &mut vm, id, go, step, 0.25, true)?;
        assert!(e.world()?.world_position(tr)?.abs_diff_eq(start - Vec3::Y * 0.5, 1e-5));
        request(&mut vm, 0, 0.5)?;
        assert_eq!(query(&mut vm)?, (end, facing));
        // Invalid target indices cannot replace the pending root request.
        request(&mut vm, 6, 1.)?;
        request(&mut vm, -1, 1.)?;
        let step = sample(&mut vm)?;
        let (middle, facing) = query(&mut vm)?;
        assert!(middle.abs_diff_eq(start - Vec3::Y, 1e-5), "{middle}");
        assert!(facing.abs_diff_eq(base * Quat::from_rotation_y(std::f32::consts::FRAC_PI_4), 1e-5));
        finish(&e, &mut vm, id, go, step, 0.25, true)?;
        assert!(e.world()?.world_position(tr)?.abs_diff_eq(middle, 1e-5));
        assert!(e.world()?.world_rotation(tr)?.abs_diff_eq(facing, 1e-5));
        request(&mut vm, 1, 0.75)?;
        assert!(e.animators()?.instances[&id].root_query.is_none());
        assert!(e.log.lock().unwrap().iter().any(|s| s.contains("AvatarTarget 1")));
        invoke(&mut vm, "set_applyRootMotion", &[Value::I32(0)])?;
        e.animators()?.instances.insert(id, controller_instance(clip(false, true))?);
        request(&mut vm, 0, 1.)?;
        sample(&mut vm)?;
        assert_eq!(query(&mut vm)?, (Vec3::ZERO, Quat::IDENTITY));
        Ok(())
    }

    #[test]
    #[ignore = "requires matching CoreModule and AnimationModule"]
    fn installed_animator_match_target_root_weights_and_interrupts() -> anyhow::Result<()> {
        match_target_fixture(false)
    }

    #[test]
    #[ignore = "requires CoreModule and AnimationModule with seven-argument MatchTarget"]
    fn installed_animator_match_target_root_complete_on_exit() -> anyhow::Result<()> {
        match_target_fixture(true)
    }

    fn match_target_fixture(seven: bool) -> anyhow::Result<()> {
        use crate::native::{bind, session};
        use crysirror_dotnet::clr::Value;
        let mut vm = Runtime::with_game_config(Default::default());
        let path = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        vm.load_assembly(&std::fs::read(path.join("UnityEngine.CoreModule.dll"))?)?;
        let asm = vm.load_assembly(&std::fs::read(path.join("UnityEngine.AnimationModule.dll"))?)?;
        let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Match", "Match.unity", 0);
        e.world()?.active_scene = scene;
        let go = bind::core::create_game_object(&e, &mut vm, None, "root", false)?;
        let tr = e.world()?.transform_of(go)?;
        let name = "UnityEngine.Animator";
        let ty = vm.find_type(asm, name)?;
        let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
        let this = e.world()?.wrapper(id)?;
        let invoke = |vm: &mut Runtime, method: &str, args: &[Value]| -> anyhow::Result<_> {
            let m = vm.find_method(asm, name, method, args.len())?;
            let mut params = vec![this.clone()];
            params.extend_from_slice(args);
            Ok(vm.invoke(m, &params)?)
        };
        let active = |vm: &mut Runtime| -> anyhow::Result<bool> {
            Ok(invoke(vm, "get_isMatchingTarget", &[])?.unwrap().as_i32()? != 0)
        };
        let request = |vm: &mut Runtime, target: i32, x: f32, start: f32| -> anyhow::Result<()> {
            let args = [
                e.layouts.new_vec3(vm, Vec3::new(x, 9., 5.))?,
                e.layouts.new_quat(vm, Quat::IDENTITY)?,
                Value::I32(target),
                e.layouts.make(vm, "UnityEngine.MatchTargetWeightMask", &[1., 0., 1., 0.])?,
                Value::F32(start),
            ];
            // Public managed overload supplies end=1 and passes all structs by reference.
            invoke(vm, "MatchTarget", &args)?;
            Ok(())
        };
        let tick = |vm: &mut Runtime, dt: f32| -> anyhow::Result<Vec3> {
            let step = super::super::sample_controller(&e, vm, id, go, dt)?.2;
            finish(&e, vm, id, go, step, dt, true)?;
            Ok(e.world()?.world_position(tr)?)
        };
        invoke(&mut vm, "set_applyRootMotion", &[Value::I32(1)])?;
        let reset = || -> anyhow::Result<()> {
            e.world()?.set_world_position(tr, Vec3::ZERO)?;
            e.animators()?.instances.insert(id, controller_with_states(clip(false, false), &[1, 2])?);
            Ok(())
        };
        let transition = |fade: bool| -> anyhow::Result<()> {
            // Isolate a cross-fade to the same state from a direct
            // switch to a different hash with no fade in progress.
            let mut animators = e.animators()?;
            let inst = animators.instances.get_mut(&id).unwrap();
            assert!(inst.playback.change_state(
                &inst.motion.controller,
                &|_| Some(1.),
                crate::animator::StateChange {
                    hash: if fade { 1 } else { 2 },
                    layer: 0,
                    time: 0.,
                    fixed_time: true,
                    fade: fade.then_some((1., 0.)),
                },
            )?);
            Ok(())
        };
        if seven {
            use crysirror_dotnet::clr::TypeHandle;
            let signature = [
                e.layouts.get(&mut vm, "UnityEngine.Vector3")?.ty,
                e.layouts.get(&mut vm, "UnityEngine.Quaternion")?.ty,
                vm.find_type(asm, "UnityEngine.AvatarTarget")?,
                vm.find_type(asm, "UnityEngine.MatchTargetWeightMask")?,
                TypeHandle::builtin(12),
                TypeHandle::builtin(12),
                TypeHandle::builtin(2),
            ];
            let method = vm.find_method_by_signature(&ty, "MatchTarget", &signature)?;
            let queue = |vm: &mut Runtime, x: f32, start: f32, complete: bool| -> anyhow::Result<()> {
                let args = [
                    this.clone(),
                    e.layouts.new_vec3(vm, Vec3::new(x, 9., 5.))?,
                    e.layouts.new_quat(vm, Quat::IDENTITY)?,
                    Value::I32(0),
                    e.layouts.make(vm, "UnityEngine.MatchTargetWeightMask", &[1., 0., 1., 0.])?,
                    Value::F32(start),
                    Value::F32(1.),
                    Value::I32(i32::from(complete)),
                ];
                vm.invoke(method.clone(), &args)?;
                Ok(())
            };
            let goal = Vec3::new(8., 0., 5.);
            for complete in [false, true] {
                for duplicate in [false, true] {
                    reset()?;
                    queue(&mut vm, 8., 0., complete)?;
                    assert!(active(&mut vm)?);
                    if duplicate {
                        queue(&mut vm, 80., 0., !complete)?;
                    }
                    transition(!duplicate)?;
                    let expected = if complete != duplicate { goal } else { Vec3::Z * 0.25 };
                    let p = tick(&mut vm, 0.25)?;
                    assert!(p.abs_diff_eq(expected, 1e-5), "complete={complete} duplicate={duplicate} {p}");
                    assert!(!active(&mut vm)?);
                }
            }
            // Cancellation on transition happens before the start gate.
            reset()?;
            queue(&mut vm, 8., 0.75, false)?;
            transition(true)?;
            assert_eq!(tick(&mut vm, 0.25)?, Vec3::Z * 0.25);
            assert!(!active(&mut vm)?);
            reset()?;
            queue(&mut vm, 8., 0., false)?;
            // Explicit completion still forces the goal on the next tick.
            invoke(&mut vm, "InterruptMatchTarget", &[Value::I32(1)])?;
            assert!(tick(&mut vm, 0.25)?.abs_diff_eq(goal, 1e-5));
            assert!(!active(&mut vm)?);
            reset()?;
            queue(&mut vm, 8., 0., false)?;
            // With no interruption completeMatch=false still reaches the goal.
            assert!(tick(&mut vm, 0.5)?.abs_diff_eq(goal * 0.5, 1e-5));
            assert!(active(&mut vm)?);
            assert!(tick(&mut vm, 0.5)?.abs_diff_eq(goal, 1e-5));
            assert!(!active(&mut vm)?);
            return Ok(());
        }
        reset()?;
        request(&mut vm, 0, 8., 0.)?;
        transition(true)?;
        assert!(tick(&mut vm, 0.25)?.abs_diff_eq(Vec3::new(8., 0., 5.), 1e-5));
        assert!(!active(&mut vm)?);
        reset()?;
        request(&mut vm, 1, 8., 0.)?;
        assert!(!active(&mut vm)?);
        assert!(e.log.lock().unwrap().iter().any(|s| s.contains("AvatarTarget 1")));
        request(&mut vm, 0, 8., 0.)?;
        assert!(active(&mut vm)?);
        request(&mut vm, 0, 80., 0.)?;
        // One metre authored on Z. Each tick adds the ordinary 0.25
        // plus one quarter of the four-metre residual. Y stays masked out.
        for i in 1..=4 {
            let p = tick(&mut vm, 0.25)?;
            assert!(p.abs_diff_eq(Vec3::new(2., 0., 1.25) * i as f32, 1e-5), "{p}");
            assert_eq!(active(&mut vm)?, i < 4);
            let target = invoke(&mut vm, "get_targetPosition", &[])?.unwrap();
            let target = e.layouts.vec3(&mut vm, &target)?;
            assert!(target.abs_diff_eq(p + Vec3::Z * (1. - 0.25 * i as f32), 1e-5));
        }
        request(&mut vm, 0, 80., 0.25)?;
        assert!(!active(&mut vm)?); // expired, non-looping
        e.world()?.set_world_position(tr, Vec3::ZERO)?;
        e.animators()?.instances.insert(id, controller_instance(clip(false, false))?);
        request(&mut vm, 0, 8., 0.5)?;
        assert!(active(&mut vm)?);
        invoke(&mut vm, "InterruptMatchTarget", &[])?;
        assert_eq!(tick(&mut vm, 0.25)?, Vec3::Z * 0.25);
        assert!(active(&mut vm)?);
        let p = tick(&mut vm, 0.25)?;
        assert!(p.abs_diff_eq(Vec3::new(8. / 3., 0., 0.5 + 4. / 3.), 1e-5));
        invoke(&mut vm, "InterruptMatchTarget", &[Value::I32(0)])?;
        assert!(!active(&mut vm)?);
        assert!(tick(&mut vm, 0.125)?.abs_diff_eq(p + Vec3::Z * 0.125, 1e-5));
        request(&mut vm, 0, 6., 0.)?; // already inside this window
        invoke(&mut vm, "InterruptMatchTarget", &[])?;
        assert!(active(&mut vm)?);
        assert!(e.world()?.world_position(tr)?.abs_diff_eq(p + Vec3::Z * 0.125, 1e-5));
        assert!(tick(&mut vm, 0.125)?.abs_diff_eq(Vec3::new(6., 0., 5.), 1e-5));
        assert!(!active(&mut vm)?);
        Ok(())
    }

    #[test]
    #[ignore = "requires matching CoreModule, AnimationModule, mcs and isolated UNITY_QA_STATE"]
    fn installed_animator_motion_delta_and_application() -> anyhow::Result<()> {
        use crate::native::{bind, session};
        let mut vm = Runtime::with_game_config(Default::default());
        let path = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        vm.load_assembly(&std::fs::read(path.join("UnityEngine.CoreModule.dll"))?)?;
        let asm = vm.load_assembly(&std::fs::read(
            path.join("UnityEngine.AnimationModule.dll"),
        )?)?;
        let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Motion", "Motion.unity", 0);
        e.world()?.active_scene = scene;
        let go = bind::core::create_game_object(&e, &mut vm, None, "root", false)?;
        let name = "UnityEngine.Animator";
        let ty = vm.find_type(asm, name)?;
        let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
        let w = e.world()?.wrapper(id)?;
        let tr = e.world()?.transform_of(go)?;
        let q = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        e.world()?.set_world_rotation(tr, q)?;
        let mut c = clip(true, false);
        c.bake_height = true;
        let mut instance = controller_instance(c)?;
        instance
            .playback
            .advance(&instance.motion.controller, &|_| Some(1.), 0.25);
        let step = evaluate(&instance, 0.25)?;
        e.animators()?.instances.insert(id, instance);
        let invoke = |vm: &mut Runtime, n: &str| -> anyhow::Result<_> {
            let method = vm.find_method(asm, name, n, 0)?;
            Ok(vm.invoke(method, std::slice::from_ref(&w))?)
        };
        finish(&e, &mut vm, id, go, step, 0.25, false)?;
        assert_eq!(e.world()?.world_position(tr)?, Vec3::ZERO);
        assert!(matches!(
            invoke(&mut vm, "get_gravityWeight")?,
            Some(crysirror_dotnet::clr::Value::F32(1.))
        ));
        let v = invoke(&mut vm, "get_deltaPosition")?.unwrap();
        assert_eq!(e.layouts.vec3(&mut vm, &v)?, Vec3::ZERO);
        finish(&e, &mut vm, id, go, step, 0.25, true)?;
        assert!(
            e.world()?
                .world_position(tr)?
                .abs_diff_eq(Vec3::X * 0.25, 1e-5)
        );
        for (n, expected) in [("get_deltaPosition", 0.25), ("get_velocity", 1.)] {
            let v = invoke(&mut vm, n)?.unwrap();
            assert!(
                e.layouts
                    .vec3(&mut vm, &v)?
                    .abs_diff_eq(Vec3::X * expected, 1e-5)
            );
        }
        let v = invoke(&mut vm, "get_deltaRotation")?.unwrap();
        assert_eq!(e.layouts.quat(&mut vm, &v)?, Quat::IDENTITY);
        invoke(&mut vm, "ApplyBuiltinRootMotion")?;
        assert!(
            e.world()?
                .world_position(tr)?
                .abs_diff_eq(Vec3::X * 0.5, 1e-5)
        );
        // Exercise an actual managed receiver, including a reentrant call
        // into the Animator while the host dispatches OnAnimatorMove.
        let scratch = std::path::PathBuf::from(std::env::var("UNITY_QA_STATE")?)
            .join(format!("motion-{}", std::process::id()));
        std::fs::create_dir_all(&scratch)?;
        let source = scratch.join("Receiver.cs");
        std::fs::write(
            &source,
            r#"
using UnityEngine;
public sealed class MotionReceiver : MonoBehaviour {
    public Animator target;
    public int calls;
    public float seen;
    public Vector3 goal;
    public Quaternion turn;
    public void OnAnimatorMove() {
        calls++;
        seen = target.deltaPosition.x;
        goal = target.rootPosition;
        turn = target.rootRotation;
        if (calls == 2) {
            target.ApplyBuiltinRootMotion();
            goal = target.rootPosition;
        }
        if (calls == 3) {
            // Use the animated XZ and a script-owned floor height.
            target.transform.position = new Vector3(goal.x, 4f, goal.z);
            throw new System.InvalidOperationException("motion receiver");
        }
        if (calls == 4) {
            target.rootPosition = new Vector3(3f, 5f, -2f);
            target.rootRotation = new Quaternion(0f, 0f, 1f, 0f);
            goal = target.rootPosition;
            turn = target.rootRotation;
        }
    }
}
public sealed class MotionObserver : MonoBehaviour {
    public Animator target;
    public Vector3 goal;
    public Quaternion turn;
    public float actualY;
    public void OnAnimatorMove() {
        actualY = target.transform.position.y;
        goal = target.rootPosition;
        turn = target.rootRotation;
    }
}
"#,
        )?;
        let built = std::process::Command::new("mcs")
            .current_dir(&scratch)
            .args([
                "-target:library",
                "-r:Facades/netstandard",
                "-out:Receiver.dll",
                "Receiver.cs",
            ])
            .arg(format!(
                "-r:{}",
                path.join("UnityEngine.CoreModule.dll").display()
            ))
            .arg(format!(
                "-r:{}",
                path.join("UnityEngine.AnimationModule.dll").display()
            ))
            .output()?;
        anyhow::ensure!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let probe = vm.load_assembly(&std::fs::read(scratch.join("Receiver.dll"))?)?;
        std::fs::remove_file(source)?;
        std::fs::remove_file(scratch.join("Receiver.dll"))?;
        std::fs::remove_dir(scratch)?;
        let listener_ty = vm.find_type(probe, "MotionReceiver")?;
        let listener = bind::core::add_component(&e, &mut vm, go, &listener_ty)?;
        let object = e.world()?.wrapper(listener)?.as_object()?;
        vm.set_field(object, "target", w.clone())?;
        lifecycle::run_starts(&e, &mut vm)?;
        for (call, auto, expected) in [(1, true, 0.5), (2, false, 0.75)] {
            finish(&e, &mut vm, id, go, step, 0.25, auto)?;
            assert_eq!(vm.get_field(object, "calls")?.as_i32()?, call);
            assert!(
                (crate::native::math::f32_arg(&vm.get_field(object, "seen")?)? - 0.25).abs() < 1e-5
            );
            let goal = vm.get_field(object, "goal")?;
            assert!(e.layouts.vec3(&mut vm, &goal)?.abs_diff_eq(Vec3::X * 0.75, 1e-5));
            let live = invoke(&mut vm, "get_rootPosition")?.unwrap();
            assert!(e.layouts.vec3(&mut vm, &live)?.abs_diff_eq(Vec3::X * expected, 1e-5));
            assert!(
                e.world()?
                    .world_position(tr)?
                    .abs_diff_eq(Vec3::X * expected, 1e-5)
            );
        }
        bind::core::set_behaviour_enabled(&e, &mut vm, listener, false, true)?;
        finish(&e, &mut vm, id, go, step, 0.25, true)?;
        assert_eq!(vm.get_field(object, "calls")?.as_i32()?, 2);
        assert!(e.world()?.world_position(tr)?.abs_diff_eq(Vec3::X, 1e-5));
        bind::core::set_behaviour_enabled(&e, &mut vm, listener, true, true)?;
        let observer_ty = vm.find_type(probe, "MotionObserver")?;
        let observer = bind::core::add_component(&e, &mut vm, go, &observer_ty)?;
        let other = e.world()?.wrapper(observer)?.as_object()?;
        vm.set_field(other, "target", w.clone())?;
        lifecycle::run_starts(&e, &mut vm)?;
        let turn = Quat::from_rotation_x(0.5);
        finish(&e, &mut vm, id, go, Step { rotation: turn, ..step }, 0.25, true)?;
        assert_eq!(vm.get_field(object, "calls")?.as_i32()?, 3);
        assert!(e.log.lock().unwrap().iter().any(|line|
            line.contains("InvalidOperationException") && line.contains("OnAnimatorMove")
        ));
        assert_eq!(crate::native::math::f32_arg(&vm.get_field(other, "actualY")?)?, 4.);
        for receiver in [object, other] {
            let goal = vm.get_field(receiver, "goal")?;
            let rotation = vm.get_field(receiver, "turn")?;
            assert!(e.layouts.vec3(&mut vm, &goal)?.abs_diff_eq(Vec3::X * 1.25, 1e-5));
            assert!(e.layouts.quat(&mut vm, &rotation)?.abs_diff_eq(q * turn, 1e-5));
        }
        let live = invoke(&mut vm, "get_rootPosition")?.unwrap();
        let rotation = invoke(&mut vm, "get_rootRotation")?.unwrap();
        assert!(e.layouts.vec3(&mut vm, &live)?.abs_diff_eq(Vec3::new(1.25, 4., 0.), 1e-5));
        assert!(e.layouts.quat(&mut vm, &rotation)?.abs_diff_eq(q, 1e-5));
        // Animator property writes are visible both immediately and to
        // the next listener, without teleporting the agent's Transform.
        finish(&e, &mut vm, id, go, step, 0.25, false)?;
        assert_eq!(vm.get_field(object, "calls")?.as_i32()?, 4);
        for receiver in [object, other] {
            let goal = vm.get_field(receiver, "goal")?;
            let rotation = vm.get_field(receiver, "turn")?;
            assert_eq!(e.layouts.vec3(&mut vm, &goal)?, Vec3::new(3., 5., -2.));
            assert_eq!(e.layouts.quat(&mut vm, &rotation)?, Quat::from_xyzw(0., 0., 1., 0.));
        }
        assert_eq!(crate::native::math::f32_arg(&vm.get_field(other, "actualY")?)?, 4.);
        assert!(e.world()?.world_position(tr)?.abs_diff_eq(Vec3::new(1.25, 4., 0.), 1e-5));
        assert!(e.world()?.world_rotation(tr)?.abs_diff_eq(q, 1e-5));
        assert!(!e.animators()?.root_targets.contains_key(&id));
        let set = vm.find_method(asm, name, "set_applyRootMotion", 1)?;
        let enabled = invoke(&mut vm, "get_applyRootMotion")?.unwrap().as_i32()?;
        vm.invoke(set, &[w, crysirror_dotnet::clr::Value::I32(enabled ^ 1)])?;
        assert!(!e.animators()?.instances.contains_key(&id));
        Ok(())
    }
}
