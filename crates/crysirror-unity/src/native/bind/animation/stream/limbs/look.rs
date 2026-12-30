// SPDX-License-Identifier: MPL-2.0
//! Human stream look-at. UnityPlayer 2019.4 (x64) D13A70: constrain
//! the target once, then solve torso, neck, head and each eye. D157E0
//! weights the imaginary part of the shortest-arc quaternion before
//! normalizing it, rather than interpolating the target position.
use super::*;
use crate::managed::Fields;

#[derive(Clone, Copy)]
struct Bone {
    transform: i32,
    post: Quat,
}

impl Bone {
    fn resolve(e: &Engine, s: &Stream, f: &Fields, role: usize) -> R<Option<Self>> {
        if runtime_state::bone_path(f, role).is_none() {
            return Ok(None);
        }
        let w = e.world()?;
        let transform = joint(&w, w.transform_of(s.root)?, f, role)?;
        Ok(Some(Self {
            transform,
            post: post_axis(f, role)?,
        }))
    }

    fn frame(self, e: &Engine, s: &Stream) -> R<Frame> {
        let (m, q) = stream_frame(e, s, self.transform)?;
        Ok((m.w_axis.truncate(), (q * self.post).normalize()))
    }
}

fn constrained(origin: Vec3, forward: Vec3, target: Vec3, clamp: f32) -> R<Vec3> {
    let offset = target - origin;
    if clamp <= 0. || offset.length_squared() == 0. {
        return Ok(target);
    }
    // At full clamp Unity specifies no look-at, including when
    // the target is behind the head. A residual turn would accumulate
    // over the three successive head iterations.
    if clamp >= 1. {
        return Ok(origin + forward * offset.length());
    }
    let q = arc(forward, offset)?;
    let limit = ((1. - clamp) * std::f32::consts::FRAC_PI_2).cos();
    if q.w.abs() >= limit {
        return Ok(target);
    }
    // The native SSE path blends toward identity when cos(theta/2)
    // drops below the threshold. Its vector rotation does not renormalize.
    let t = q.w.abs() / limit;
    let xyz = q.xyz() * q.w.signum() * t;
    let w = 1. + (q.w.abs() - 1.) * t;
    let v = forward * offset.length();
    Ok(origin + v + 2. * xyz.cross(w * v + xyz.cross(v)))
}

fn aim(pivot: Vec3, origin: Vec3, forward: Vec3, target: Vec3, weight: f32) -> R<Quat> {
    let reach = target.distance(origin);
    let from = (origin - pivot) + forward * reach;
    let to = target - pivot;
    if weight <= 0. || reach == 0. || from.length_squared() == 0. || to.length_squared() == 0. {
        return Ok(Quat::IDENTITY);
    }
    let turn = arc(from, to)?;
    let q = Quat::from_xyzw(turn.x * weight, turn.y * weight, turn.z * weight, turn.w);
    if !valid(q) {
        return Err(host("invalid humanoid look-at rotation"));
    }
    Ok(q.normalize())
}

pub(super) fn solve(e: &Engine, s: &mut Stream, f: &Fields, look: (Vec3, [f32; 4])) -> R<()> {
    let (target, weights) = look;
    if !target.is_finite() || weights.iter().any(|w| !w.is_finite()) {
        return Err(host("non-finite humanoid look-at request"));
    }
    let [clamp, body, head, eyes] = weights.map(|w| w.clamp(0., 1.));
    if clamp >= 1. {
        return Ok(());
    }
    let skull = Bone::resolve(e, s, f, 11)?.ok_or_else(|| host("missing Avatar head"))?;
    let ocular = [Bone::resolve(e, s, f, 22)?, Bone::resolve(e, s, f, 23)?];
    let gaze = |s: &Stream, eye_center: bool| -> R<(Vec3, Vec3)> {
        let (mut pivot, orientation) = skull.frame(e, s)?;
        if eye_center && let [Some(left), Some(right)] = ocular {
            pivot = (left.frame(e, s)?.0 + right.frame(e, s)?.0) * 0.5;
        }
        Ok((pivot, orientation * Vec3::NEG_Y))
    };
    let (origin, forward) = gaze(s, true)?;
    let target = constrained(origin, forward, target, clamp)?;
    let turn = |s: &mut Stream, t: i32, origin: Vec3, forward: Vec3, weight: f32| -> R<()> {
        let (m, q) = stream_frame(e, s, t)?;
        let delta = aim(m.w_axis.truncate(), origin, forward, target, weight)?;
        rotate_to(e, s, t, delta * q)
    };
    if body > 0. {
        for role in 7..=9 {
            let Some(t) = runtime_state::bone_path(f, role) else {
                break;
            };
            let joint_id = {
                let w = e.world()?;
                w.find_child(w.transform_of(s.root)?, t)
                    .ok_or_else(|| host("unbound Avatar spine"))?
            };
            let weight = if role < 9 && runtime_state::bone_path(f, role + 1).is_some() {
                body * 0.5
            } else {
                body
            };
            let (p, v) = gaze(s, false)?;
            turn(s, joint_id, p, v, weight)?;
        }
    }
    if head > 0. {
        if let Some(path) = runtime_state::bone_path(f, 10) {
            let neck = {
                let w = e.world()?;
                w.find_child(w.transform_of(s.root)?, path)
                    .ok_or_else(|| host("unbound Avatar neck"))?
            };
            let (p, v) = gaze(s, true)?;
            turn(s, neck, p, v, head * 0.5)?;
        }
        for _ in 0..3 {
            let (p, v) = gaze(s, true)?;
            turn(s, skull.transform, p, v, head * head)?;
        }
    }
    if eyes > 0. {
        for eye in ocular.into_iter().flatten() {
            let (p, q) = eye.frame(e, s)?;
            turn(s, eye.transform, p, q * Vec3::X, eyes)?;
        }
    }
    Ok(())
}

#[test]
fn gaze_weights_scale_the_shortest_arc_and_clamp_to_forward() {
    let o = Vec3::new(7., 1., -3.);
    let eye = aim(o, o, Vec3::X, o + Vec3::Z, 1.).unwrap();
    assert!((eye * Vec3::X).abs_diff_eq(Vec3::Z, 1e-5));
    let half = aim(o, o, Vec3::X, o + Vec3::Z, 0.5).unwrap();
    assert!((half * Vec3::X).abs_diff_eq(Vec3::new(0.6, 0., 0.8), 1e-5));
    assert_eq!(aim(o, o, Vec3::X, o, 1.).unwrap(), Quat::IDENTITY);
    assert_eq!(
        constrained(o, Vec3::X, o + Vec3::Z, 0.).unwrap(),
        o + Vec3::Z
    );
    assert!(
        constrained(o, Vec3::X, o + Vec3::Z, 1.)
            .unwrap()
            .abs_diff_eq(o + Vec3::X, 1e-5)
    );
    let small = o + Vec3::new(1., 0., 0.2);
    assert_eq!(constrained(o, Vec3::X, small, 0.5).unwrap(), small);
}
