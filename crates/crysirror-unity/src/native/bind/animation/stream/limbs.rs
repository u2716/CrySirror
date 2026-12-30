// SPDX-License-Identifier: MPL-2.0
//! Humanoid animation streams keep the sampled contact point, an optional
//! goal override and the actual end bone separate. Unity 2019.4 Win64
//! AnimationHumanStream local accessors, goal frame and pose queries
//! (1060A0, 109DE0, D18120, D18170, D181D0).
use super::super::{avatar, runtime_state};
use super::*;
mod look;
type Frame = (Vec3, Quat);

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Goal {
    pub sample: Option<Frame>,
    pub target: Option<Frame>,
    pub position_weight: f32,
    pub rotation_weight: f32,
}

// Native Human indices, including UpperChest before Neck.
const LIMBS: [[usize; 3]; 4] = [[1, 3, 5], [2, 4, 6], [14, 16, 18], [15, 17, 19]];

fn align(i: usize) -> Quat {
    let k = std::f32::consts::FRAC_1_SQRT_2;
    match i {
        0 | 1 => Quat::from_xyzw(0.5, -0.5, 0.5, 0.5),
        2 => Quat::from_xyzw(k, 0., k, 0.),
        3 => Quat::from_xyzw(0., k, 0., k),
        _ => unreachable!(),
    }
}

pub(in crate::native::bind::animation) fn channel(b: &Binding) -> Option<(usize, usize)> {
    if b.class_id != 95 || b.path != 0 || b.custom != 8 || b.pptr || b.curves != 1 {
        return None;
    }
    let offset = b.attribute.checked_sub(14)? as usize;
    (offset < 28).then_some((offset / 7, offset % 7))
}

// Only claim a complete T.xyz Q.xyzw. Sparse or ambiguous samples stay
// visible to the usual unsupported-curve diagnostics.
pub(super) fn sample(values: &mut Vec<(Binding, usize, f32)>) -> [Option<Frame>; 4] {
    let mut lanes = [[0f32; 7]; 4];
    let mut mask = [0u8; 4];
    for (b, k, x) in values.iter() {
        let Some((i, j)) = channel(b) else { continue };
        if *k != 0 || !x.is_finite() || mask[i] & (1 << j) != 0 {
            mask[i] |= 128;
            continue;
        }
        lanes[i][j] = *x;
        mask[i] |= 1 << j;
    }
    let samples = std::array::from_fn(|i| {
        if mask[i] != 127 {
            return None;
        }
        let q = Quat::from_slice(&lanes[i][3..]);
        valid(q).then(|| (Vec3::from_slice(&lanes[i]), q.normalize()))
    });
    if samples.iter().any(Option::is_some) {
        values.retain(|(b, _, _)| channel(b).is_none_or(|(i, _)| samples[i].is_none()));
    }
    samples
}

fn valid(q: Quat) -> bool {
    q.length_squared().is_finite() && q.length_squared() > 1e-12
}

fn joint(
    w: &crate::native::world::World,
    root: i32,
    f: &crate::managed::Fields,
    role: usize,
) -> R<i32> {
    let path =
        runtime_state::bone_path(f, role).ok_or_else(|| host("missing Avatar limb mapping"))?;
    if path.is_empty() {
        return Err(host("Avatar limb mapped to root"));
    }
    w.find_child(root, path)
        .ok_or_else(|| host("unbound Avatar limb"))
}

fn post(f: &crate::managed::Fields, i: usize) -> R<Quat> {
    post_axis(f, LIMBS[i][2])
}

pub(super) fn post_axis(f: &crate::managed::Fields, role: usize) -> R<Quat> {
    let a = avatar::axes(f, role).ok_or_else(|| host("missing limb axes"))?;
    let v = props::floats(props::field(a, "m_PostQ"), 4)
        .ok_or_else(|| host("missing limb post rotation"))?;
    let q = Quat::from_slice(v.get(..4).ok_or_else(|| host("short limb post rotation"))?);
    if !valid(q) {
        return Err(host("invalid limb post rotation"));
    }
    Ok(q.normalize())
}

pub(super) fn from_pose(e: &Engine, id: isize, i: usize) -> R<Frame> {
    human_stream::flush(e, id)?;
    let (animator, go) = stream(e, id, |s| (s.animator, s.root))?;
    let f = runtime_state::avatar(e, animator)?.ok_or_else(|| host("missing human avatar"))?;
    let t = {
        let w = e.world()?;
        joint(&w, w.transform_of(go)?, &f, LIMBS[i][2])?
    };
    let (m, q) = stream(e, id, |s| stream_frame(e, s, t))??;
    Ok((
        m.w_axis.truncate(),
        (q * post(&f, i)? * align(i)).normalize(),
    ))
}

// AnimationHumanStream::InternalGetHintPosition, 2019.4 Win64
// 106720 -> D18430. The first query captures all unset poles from the
// stream, including edits not yet published to scene Transforms.
pub(super) fn hint(e: &Engine, id: isize, i: usize) -> R<Vec3> {
    let (animator, go, mut ready, mut positions) = stream(e, id, |s| {
        s.human
            .as_ref()
            .map(|h| (s.animator, s.root, h.hint_set, h.hints))
    })?
    .ok_or_else(|| host("missing human stream"))?;
    if ready[i] {
        return Ok(positions[i].0);
    }
    human_stream::flush(e, id)?;
    let f = runtime_state::avatar(e, animator)?.ok_or_else(|| host("missing human avatar"))?;
    let scale = human_stream::scale(e, id)?;
    for j in 0..4 {
        if ready[j] {
            continue;
        }
        let (mid, foot) = {
            let w = e.world()?;
            let root = w.transform_of(go)?;
            let mid = joint(&w, root, &f, LIMBS[j][1])?;
            let foot = (j < 2)
                .then(|| joint(&w, root, &f, LIMBS[j][2]))
                .transpose()?;
            (mid, foot)
        };
        let mut p = stream(e, id, |s| stream_frame(e, s, mid))??
            .0
            .w_axis
            .truncate();
        if let Some(foot) = foot {
            // The knee pole lies a quarter human scale away from the
            // joint, along -Y of the foot's post-rotation frame.
            let q = stream(e, id, |s| stream_frame(e, s, foot))??.1;
            p -= (q * post(&f, j)?).normalize() * Vec3::Y * (scale * 0.25);
        }
        positions[j].0 = p;
        ready[j] = true;
    }
    stream(e, id, |s| {
        let h = s
            .human
            .as_mut()
            .ok_or_else(|| host("missing human stream"))?;
        h.hints = positions;
        h.hint_set = ready;
        Ok(positions[i].0)
    })?
}

fn local_position(e: &Engine, id: isize, p: Vec3) -> R<Vec3> {
    let (m, _) = human_stream::frame(e, id)?;
    if m.determinant() == 0. {
        return Err(host("singular animation root"));
    }
    Ok(m.inverse().transform_point3(p) / human_stream::scale(e, id)?)
}

fn local_rotation(e: &Engine, id: isize, i: usize, q: Quat) -> R<Quat> {
    let r = human_stream::frame(e, id)?.1;
    Ok((r.conjugate() * q * align(i).conjugate()).normalize())
}

pub(super) fn get(e: &Engine, id: isize, i: usize, global: bool) -> R<Frame> {
    let (animator, goal) = stream(e, id, |s| {
        s.human.as_ref().map(|h| (s.animator, h.goals[i]))
    })?
    .ok_or_else(|| host("missing human stream"))?;
    let (p, q) = if let Some(t) = goal.target {
        t
    } else if let Some((mut p, q)) = goal.sample {
        if i < 2 {
            let offset = runtime_state::foot_height(e, animator, i == 0)?
                .ok_or_else(|| host("missing foot height"))?;
            p -= q * (Vec3::X * offset);
        }
        (p, q)
    } else {
        let (p, q) = from_pose(e, id, i)?;
        if global {
            return Ok((p, q));
        }
        (local_position(e, id, p)?, local_rotation(e, id, i, q)?)
    };
    if !global {
        return Ok((p, q));
    }
    let (m, r) = human_stream::frame(e, id)?;
    Ok((
        m.transform_point3(p * human_stream::scale(e, id)?),
        (r * q * align(i)).normalize(),
    ))
}

pub(super) fn set(
    e: &Engine,
    id: isize,
    i: usize,
    global: bool,
    p: Option<Vec3>,
    q: Option<Quat>,
) -> R<()> {
    // The first write freezes the complementary component (including the
    // current foot offset). Subsequent rotation edits cannot move the goal.
    let (mut position, mut rotation) = get(e, id, i, false)?;
    if let Some(p) = p {
        position = if global { local_position(e, id, p)? } else { p };
    }
    if let Some(q) = q {
        if !valid(q) {
            return Err(host("invalid IK rotation"));
        }
        rotation = if global {
            local_rotation(e, id, i, q)?
        } else {
            q
        };
    }
    if !position.is_finite() {
        return Err(host("invalid IK position"));
    }
    stream(e, id, |s| {
        let h = s
            .human
            .as_mut()
            .ok_or_else(|| host("missing human stream"))?;
        h.goals[i].target = Some((position, rotation));
        Ok(())
    })?
}

// A two-segment limb is determined by the endpoint and the plane of
// flexion. Work in the upper joint's parent frame so that root scaling
// (even nonuniform scaling) does not change the authored segment lengths.
fn bend(
    a: Vec3,
    b: Vec3,
    c: Vec3,
    target: Vec3,
    hint: Option<(Vec3, f32)>,
) -> Option<(Vec3, Vec3)> {
    let u = b - a;
    let v = c - b;
    let (l, r) = (u.length(), v.length());
    if !l.is_finite() || !r.is_finite() || l < 1e-7 || r < 1e-7 {
        return None;
    }
    let delta = target - a;
    let axis = delta
        .try_normalize()
        .or_else(|| (c - a).try_normalize())
        .unwrap_or(u / l);
    let dist = delta.length().clamp((l - r).abs(), l + r);
    let proj = |x: Vec3| (x - axis * x.dot(axis)).try_normalize();
    let pole = hint.and_then(|(p, w)| Some((proj(p - a)?, w.clamp(0., 1.))));
    let mut dir = proj(u)
        .or_else(|| proj(-v))
        .or_else(|| pole.map(|x| x.0))
        .unwrap_or_else(|| axis.any_orthonormal_vector());
    if let Some((p, w)) = pole {
        let angle = axis.dot(dir.cross(p)).atan2(dir.dot(p));
        dir = Quat::from_axis_angle(axis, angle * w) * dir;
    }
    let along = if dist > 0. {
        ((l - r) * (l + r) + dist * dist) / (2. * dist)
    } else {
        0.
    };
    let height = ((l - along) * (l + along)).max(0.).sqrt();
    Some((a + axis * along + dir * height, a + axis * dist))
}

fn rotate_to(e: &Engine, s: &mut Stream, t: i32, world: Quat) -> R<()> {
    let mut x = local_of(e, s, t)?;
    let (_, parent, signs) = parent_frame(e, s, t)?;
    let q = World::reflect_rotation(parent.conjugate() * world, signs);
    if !valid(q) {
        return Err(host("invalid solved limb rotation"));
    }
    x.rotation = q.normalize();
    x.mask |= 2;
    s.trs.insert(t, x);
    Ok(())
}

fn arc(from: Vec3, to: Vec3) -> R<Quat> {
    let err = || host("degenerate humanoid limb");
    let u = from.try_normalize().ok_or_else(err)?;
    let v = to.try_normalize().ok_or_else(err)?;
    let cross = u.cross(v);
    let sin = cross.length();
    if sin > 1e-7 {
        Ok(Quat::from_axis_angle(cross / sin, sin.atan2(u.dot(v))))
    } else {
        Ok(Quat::from_rotation_arc(u, v))
    }
}

fn solve_limb(
    e: &Engine,
    s: &mut Stream,
    f: &crate::managed::Fields,
    i: usize,
    target: Frame,
    weights: (f32, f32),
    pole: Option<(Vec3, f32)>,
) -> R<()> {
    let (pw, rw) = weights;
    let [upper, mid, end] = {
        let w = e.world()?;
        let root = w.transform_of(s.root)?;
        let [a, b, c] = LIMBS[i];
        [
            joint(&w, root, f, a)?,
            joint(&w, root, f, b)?,
            joint(&w, root, f, c)?,
        ]
    };
    let (tip, original) = stream_frame(e, s, end)?;
    if pw > 0. || pole.is_some() {
        let (parent, base, signs) = parent_frame(e, s, upper)?;
        if parent.determinant() == 0. {
            return Err(host("singular humanoid limb parent"));
        }
        let inv = parent.inverse();
        let p = |m: Mat4| inv.transform_point3(m.w_axis.truncate());
        let (ma, qa) = stream_frame(e, s, upper)?;
        let (mb, qb) = stream_frame(e, s, mid)?;
        let (a, b, c) = (p(ma), p(mb), p(tip));
        let t = c.lerp(inv.transform_point3(target.0), pw);
        let hint = pole.map(|(h, w)| (inv.transform_point3(h), w));
        let (next_b, next_c) =
            bend(a, b, c, t, hint).ok_or_else(|| host("degenerate humanoid limb"))?;
        let proximal = arc(b - a, next_b - a)?;
        let distal = arc(proximal * (c - b), next_c - next_b)?;
        let swing = base * World::reflect_rotation(proximal, signs) * base.conjugate();
        rotate_to(e, s, upper, swing * qa)?;
        rotate_to(e, s, mid, base * World::reflect_rotation(distal, signs) * base.conjugate() * swing * qb)?;
    }
    // Preserve wrist/ankle orientation for a pure position request.
    let q = if rw > 0. {
        let axis = post(f, i)? * align(i);
        original.slerp((target.1 * axis.conjugate()).normalize(), rw)
    } else {
        original
    };
    rotate_to(e, s, end, q)
}

// Unity's "Mecanim humanoids" (IK Solver) describes Foot IK as restoring
// the authored contact position and rotation after retargeting. Only
// complete foot samples are eligible. Leave the hand goals, user weights
// and OnAnimatorIK requests untouched.
pub(super) fn solve_clip_feet(e: &Engine, id: isize) -> R<()> {
    let Some((mut out, feet)) = stream(e, id, |s| {
        let human = s.human.as_ref()?;
        let feet = [human.goals[0].sample.is_some(), human.goals[1].sample.is_some()];
        if !feet.contains(&true) { return None; }
        // Stage the bones only. Release the stream lock before querying
        // the rig and publish both legs together after successful solves.
        Some((Stream {
            animator: s.animator,
            root: s.root,
            trs: s.trs.clone(),
            ..Default::default()
        }, feet))
    })? else {
        return Ok(());
    };
    let fields = runtime_state::avatar(e, out.animator)?
        .ok_or_else(|| host("missing humanoid avatar"))?;
    for (i, sampled) in feet.into_iter().enumerate() {
        if !sampled { continue; }
        let target = get(e, id, i, true)?;
        solve_limb(e, &mut out, &fields, i, target, (1., 1.), None)?;
    }
    stream(e, id, |s| s.trs = out.trs)
}

pub(super) fn solve(e: &Engine, id: isize) -> R<()> {
    human_stream::flush(e, id)?;
    let mut out = snapshot(e, id)?;
    let h = out
        .human
        .as_ref()
        .ok_or_else(|| host("missing human stream"))?;
    let (goals, hints, provided, look) = (h.goals, h.hints, h.hint_set, h.look_at);
    let mut f = None;
    if look.1[1..].iter().any(|w| *w > 0.) {
        f = runtime_state::avatar(e, out.animator)?;
        let fields = f.as_ref().ok_or_else(|| host("missing humanoid avatar"))?;
        look::solve(e, &mut out, fields, look)?;
    }
    for (i, g) in goals.into_iter().enumerate() {
        let (pw, rw) = (
            g.position_weight.clamp(0., 1.),
            g.rotation_weight.clamp(0., 1.),
        );
        let pole = (provided[i] && hints[i].1 > 0.).then_some(hints[i]);
        if pw == 0. && rw == 0. && pole.is_none() {
            continue;
        }
        if f.is_none() {
            f = runtime_state::avatar(e, out.animator)?;
        }
        let fields = f.as_ref().ok_or_else(|| host("missing humanoid avatar"))?;
        let target = get(e, id, i, true)?;
        solve_limb(e, &mut out, fields, i, target, (pw, rw), pole)?;
    }
    if f.is_some() {
        stream(e, id, |s| s.trs = out.trs)?;
    }
    Ok(())
}

#[test]
fn limb_reach_preserves_lengths_and_bend_plane() {
    let a = Vec3::ZERO;
    let b = Vec3::Y;
    let c = b + Vec3::X;
    for (t, reach) in [(Vec3::X, 1.), (Vec3::ZERO, 0.), (Vec3::X * 6., 2.)] {
        let (k, end) = bend(a, b, c, t, None).unwrap();
        assert!((k.length() - 1.).abs() < 1e-5 && (end.distance(k) - 1.).abs() < 1e-5);
        assert!((end.length() - reach).abs() < 1e-5);
    }
    let (k, end) = bend(a, b, c, Vec3::X, Some((Vec3::Z, 1.))).unwrap();
    assert!(k.z > 0.86 && k.y.abs() < 1e-5 && end == Vec3::X);
    assert!(bend(a, a, c, Vec3::X, None).is_none());
}

// Keep an IK callback request even where the source contributes only
// transform channels. A shared clip reachable from multiple ports asks for
// one pass per layer, not a callback per edge.
pub(super) fn mix<'a>(
    out: &mut Stream,
    inputs: impl Iterator<Item = (&'a Stream, f32, bool)>,
    layered: bool,
) {
    let Some(dst) = out.human.as_mut() else {
        return;
    };
    let mut sums = [0.; 4];
    for (s, w, add) in inputs {
        if w <= 0. {
            continue;
        }
        for &layer in &s.ik_layers {
            if !out.ik_layers.contains(&layer) {
                out.ik_layers.push(layer)
            }
        }
        let Some(h) = &s.human else { continue };
        for (i, src) in h.goals.iter().enumerate() {
            let Some((p, q)) = src.sample else { continue };
            sums[i] += w;
            let t = if layered { w.min(1.) } else { w / sums[i] };
            let g = &mut dst.goals[i];
            g.sample = Some(match g.sample {
                None => (p, q),
                Some((base, r)) if add => {
                    (base + p * t, (Quat::IDENTITY.slerp(q, t) * r).normalize())
                }
                Some((base, r)) => (base.lerp(p, t), r.slerp(q, t).normalize()),
            });
        }
    }
}
