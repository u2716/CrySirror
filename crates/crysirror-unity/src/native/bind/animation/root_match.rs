// SPDX-License-Identifier: MPL-2.0
//! Animator.MatchTarget for explicit base-layer Root trajectories.
//! RVAs refer to Unity 2019.4 Win64 unless otherwise noted.
use super::{
    Engine, R, Runtime, Value, f32_arg, props,
    root_motion::{RootQuery, Step},
};
use crate::native::bind::extras::get_field;
use glam::{Quat, Vec3};

#[derive(Clone, Copy)]
pub(super) struct Match {
    pub state: u32,
    start: f32,
    goal: Vec3,
    rotation: Quat,
    axes: Vec3,
    turn: f32,
    complete_on_exit: bool,
    complete: bool,
}

// BC2A0..BC347, BC3C7..BC3F4. A request inside a still-open
// window begins now. A missed window moves to the following loop.
fn window(now: f32, start: f32, end: f32, loops: bool) -> Option<(f32, f32)> {
    let (n, phase) = (now.trunc(), now.fract());
    let (begin, mut finish) = if start >= phase {
        (n + start, n + end)
    } else if phase < end {
        (now, n + end)
    } else {
        (n + start + 1., n + end + 1.)
    };
    if begin < 0. || (!loops && begin > end) {
        return None;
    }
    if begin > finish {
        finish += 1.;
    }
    Some((begin, finish))
}

pub(super) fn request(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let id = e.world()?.id(&a[0])?;
    // 2017.4 7B7DD1 and 2019.4 C1C2A always force completion on exit.
    // 2021.3 8F10D2 stores the extra flag before the index and busy
    // checks. A second request can change the policy but not the goal.
    let complete_on_exit = a.get(7).map(crate::native::math::bool_arg).transpose()?.unwrap_or(true);
    let mut animators = e.animators()?;
    let Some(inst) = animators.instances.get_mut(&id) else { return Ok(None) };
    if let Some(active) = inst.root_query.as_mut().and_then(|q| q.matching.as_mut()) {
        active.complete_on_exit = complete_on_exit;
        return Ok(None);
    }
    let index = a[3].as_i32()?;
    if !(0..=5).contains(&index) {
        return Ok(None);
    }
    if index != 0 {
        e.warn(format!("Animator.MatchTarget: AvatarTarget {index} is not evaluated"));
        return Ok(None);
    }
    let goal = e.layouts.vec3(vm, &a[1])?;
    let rotation = e.layouts.quat(vm, &a[2])?;
    let xyz = get_field(vm, &a[4], "m_PositionXYZWeight")?;
    let axes = e.layouts.vec3(vm, &xyz)?;
    let turn = f32_arg(&get_field(vm, &a[4], "m_RotationWeight")?)?;
    let (start, end) = (f32_arg(&a[5])?, f32_arg(&a[6])?);
    if !goal.is_finite() || !rotation.is_finite() || !axes.is_finite()
        || !turn.is_finite() || !start.is_finite() || !end.is_finite()
    {
        e.warn("Animator.MatchTarget: non-finite request");
        return Ok(None);
    }
    // BC1D0: the controller must already be initialized. No second
    // queue slot and no new request during a base-layer transition.
    if inst.playback.fade(0).is_some() {
        return Ok(None);
    }
    let Some((index, time)) = inst.playback.state_cursor(0, false) else { return Ok(None) };
    let Some(state) = inst.motion.controller.layers[0].states.get(index) else { return Ok(None) };
    let Some(slot) = state.clip else { return Ok(None) };
    let Some(length) = inst.motion.length(slot, &inst.params) else { return Ok(None) };
    let layer = &inst.motion.layers[0];
    if props::get_num(e, id, "m_ApplyRootMotion", 0.)? == 0. {
        e.warn("Animator.MatchTarget(Root) requires applyRootMotion");
        return Ok(None);
    }
    if !layer.has_plain_clock(index) || length <= 0. || !inst.explicit_trajectory(slot) {
        e.warn("Animator.MatchTarget(Root) requires a plain state clock and explicit root trajectory");
        return Ok(None);
    }
    let Some(loops) = layer.loops(index) else { return Ok(None) };
    let Some((start, end)) = window(time / length, start, end, loops) else { return Ok(None) };
    let matching = Match {
        state: state.name_id,
        start,
        goal,
        rotation: if rotation.length_squared() > 0. { rotation } else { Quat::IDENTITY },
        axes,
        turn,
        complete_on_exit,
        complete: false,
    };
    inst.set_root_target(end).matching = Some(matching);
    Ok(None)
}

impl RootQuery {
    // 2021.3 8F6656..8F6668. An automatic interruption obeys the
    // request policy. Explicit InterruptMatchTarget has its own flag.
    pub(super) fn state_exit(&mut self) {
        if let Some(m) = self.matching {
            self.interrupt(m.complete_on_exit);
        }
    }

    pub(super) fn interrupt(&mut self, complete: bool) {
        // BBC50: completing is deferred until evaluation. Cancelling
        // releases only the match, preserving the controller's target.
        if !complete {
            self.matching = None;
        } else if let Some(m) = &mut self.matching {
            m.complete = true;
        }
    }
}

impl Match {
    pub(super) fn advance(&mut self, now: f32, dt: f32, end: f32) -> Option<(f32, bool)> {
        // E30C3 consumes the one-shot flag even before the window opens.
        let complete = std::mem::take(&mut self.complete);
        if now < self.start {
            return None;
        }
        // C1FFF..C2099 apportions the residual over the time left
        // *before* this tick. The start is a gate, not a lerp origin.
        let remaining = end - (now - dt);
        let weight = if complete || remaining <= 0. { 1. } else { (dt / remaining).clamp(0., 1.) };
        Some((weight, complete))
    }

    pub(super) fn correct(&self, step: &mut Step, future: Step, weight: f32, p: Vec3, q: Quat, scale: Vec3) {
        // C23EF..C28B9: the mask is in the space *after* this tick's
        // uncorrected motion. Subtract the remaining authored trajectory
        // there, then compose the correction onto the current delta.
        let origin = p + q * (scale * step.position);
        let inverse = (q * step.rotation).normalize().conjugate();
        let reciprocal = Vec3::select(scale.abs().cmplt(Vec3::splat(1e-9)), Vec3::ZERO, scale.recip());
        let error = (inverse * (self.goal - origin)) * reciprocal - future.position;
        step.position += step.rotation * (error * (self.axes * weight));
        let mut turn = inverse * self.rotation * future.rotation.conjugate();
        if turn.w < 0. {
            turn = -turn;
        }
        let offset = Quat::IDENTITY + (turn - Quat::IDENTITY) * (weight * self.turn);
        step.rotation = (step.rotation * offset).normalize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_match_window_preserves_open_and_wrapped_intervals() {
        assert_eq!(window(0.5, 0.25, 0.75, false), Some((0.5, 0.75)));
        assert_eq!(window(0.75, 0.25, 0.75, false), None);
        assert_eq!(window(3.75, 0.25, 0.75, true), Some((4.25, 4.75)));
        assert_eq!(window(2.5, 0.5, 1.25, true), Some((2.5, 3.25)));
        assert_eq!(window(0.5, 0.75, 0.25, true), Some((0.75, 1.25)));
        assert_eq!(window(0.5, 0.75, 0.25, false), None);
    }

    #[test]
    fn root_match_mask_is_in_post_step_space_and_rotation_uses_shortest_nlerp() {
        let quarter = std::f32::consts::FRAC_PI_2;
        let pos = Vec3::new(1., 2., 3.);
        let base = Quat::from_rotation_y(quarter);
        let mut step = Step {
            position: Vec3::Z,
            rotation: base,
            gravity: 0.75,
            ..Step::default()
        };
        let future = Step {
            position: Vec3::X,
            rotation: Quat::from_rotation_z(quarter),
            ..Step::default()
        };
        // The current frame ends at (3,2,3), facing -Z. In that
        // frame the goal is (7,8,10), with (1,0,0) still authored.
        let matching = Match {
            state: 1,
            start: 0.,
            goal: Vec3::new(-11., 18., -17.),
            rotation: -(base * base * Quat::from_rotation_x(quarter) * future.rotation),
            axes: Vec3::new(0.5, 0., 1.),
            turn: 0.5,
            complete_on_exit: true,
            complete: false,
        };
        matching.correct(&mut step, future, 0.25, pos, base, Vec3::splat(2.));
        assert!(step.position.abs_diff_eq(Vec3::new(2.5, 0., 0.25), 1e-5));
        assert_eq!(step.gravity, 0.75);
        let s = std::f32::consts::FRAC_1_SQRT_2 * 0.125;
        let expected = Quat::from_xyzw(s, 0., 0., 0.875 + s).normalize();
        assert!(step.rotation.abs_diff_eq(base * expected, 1e-5));
    }
}
