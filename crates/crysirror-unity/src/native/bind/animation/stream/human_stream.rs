// SPDX-License-Identifier: MPL-2.0
//! Keep human job channels independent of scene writes until the stream is
//! committed. Animation clips and job edits share the same avatar solver.
use super::super::human_pose::lifetime2017::{HumanoidPose as Pose, incoming};
use super::*;

pub(super) fn id(vm: &mut Runtime, args: &[Value]) -> R<isize> {
    let v = crate::native::math::deref(vm, &args[0])?;
    human_of(vm, &v)
}

pub(super) fn index((part, dof): (i32, i32)) -> R<usize> {
    let invalid = || host("invalid muscle handle");
    let p = usize::try_from(part).map_err(|_| invalid())?;
    let base = *PART_FIRST.get(p).ok_or_else(invalid)?;
    let limit = PART_FIRST
        .get(p + 1)
        .copied()
        .unwrap_or(crate::humanoid::MUSCLES);
    let offset = usize::try_from(dof).map_err(|_| invalid())?;
    (offset < limit - base)
        .then_some(base + offset)
        .ok_or_else(invalid)
}

fn missing() -> crysirror_dotnet::clr::Error {
    host("AnimationHumanStream needs a supported bound human avatar")
}

pub(super) fn scale(e: &Engine, id: isize) -> R<f32> {
    let (animator, scale) = stream(e, id, |s| (s.animator, pose(s).map(|p| p.scale)))?;
    if let Some(scale) = scale {
        return Ok(scale);
    }
    super::super::runtime_state::human_scale(e, animator)?.ok_or_else(missing)
}

fn pose(s: &Stream) -> Option<&Pose> {
    s.human.as_ref()?.pose.as_ref()
}

fn ensure_pose(e: &Engine, id: isize) -> R<()> {
    let pending = stream(e, id, |s| -> R<_> {
        let human = s.human.as_ref().ok_or_else(missing)?;
        Ok(human.pose.is_none().then_some((s.animator, s.root)))
    })??;
    if let Some((animator, root)) = pending {
        let p = incoming(e, animator, root)?.ok_or_else(missing)?;
        stream(e, id, |s| {
            s.human
                .as_mut()
                .ok_or_else(missing)
                .map(|h| h.pose = Some(p))
        })??;
    }
    Ok(())
}

pub(super) fn read<T>(e: &Engine, id: isize, f: impl FnOnce(&Pose) -> T) -> R<T> {
    ensure_pose(e, id)?;
    stream(e, id, |s| pose(s).map(f))?.ok_or_else(missing)
}

pub(super) fn edit(e: &Engine, id: isize, f: impl FnOnce(&mut Pose)) -> R<()> {
    ensure_pose(e, id)?;
    stream(e, id, |s| {
        let h = s.human.as_mut().ok_or_else(missing)?;
        let p = h.pose.as_mut().ok_or_else(missing)?;
        f(p);
        h.edited = true;
        Ok(())
    })?
}

pub(super) fn flush(e: &Engine, id: isize) -> R<()> {
    let channels = stream(e, id, |s| {
        s.human
            .as_ref()
            .filter(|h| h.edited)
            .and_then(|h| h.pose.as_ref())
            .map(Pose::channels)
    })?;
    if let Some(channels) = channels {
        write_sample(e, id, channels, &[], None)?;
        if stream(e, id, |s| s.human.as_ref().is_some_and(|h| h.edited))? {
            return Err(missing());
        }
    }
    Ok(())
}

// Root translation, rotation and scale include changes already written
// through transform stream handles. Rotation is independent of shear.
pub(super) fn frame(e: &Engine, id: isize) -> R<(Mat4, Quat)> {
    let owner = stream(e, id, |s| s.root)?;
    let go = e.world()?.transform_of(owner)?;
    let trs = stream(e, id, |s| s.trs.get(&go).copied())?;
    let world = e.world()?;
    let Some(local) = trs else {
        return Ok((world.world_matrix(go)?, world.world_rotation(go)?));
    };
    let mut m = Mat4::from_scale_rotation_translation(local.scale, local.rotation, local.position);
    let mut q = local.rotation;
    if let Some(parent) = world.tr(go)?.parent {
        m = world.world_matrix(parent)? * m;
        q = world.rotation_from_local(go, q)?;
    }
    Ok((m, q))
}

pub(super) fn body(e: &Engine, id: isize, global: bool) -> R<(Vec3, Quat)> {
    let (p, q, scale) = read(e, id, |s| (s.position, s.rotation, s.scale))?;
    if !global {
        return Ok((p, q));
    }
    let (m, r) = frame(e, id)?;
    Ok((m.transform_point3(p * scale), (r * q).normalize()))
}
pub(super) fn set_position(e: &Engine, id: isize, global: bool, mut p: Vec3) -> R<()> {
    if global {
        let (m, _) = frame(e, id)?;
        if m.determinant() == 0. {
            return Err(host("singular animation root"));
        }
        p = m.inverse().transform_point3(p) / scale(e, id)?;
    }
    if !p.is_finite() {
        return Err(host("invalid body position"));
    }
    edit(e, id, |v| v.position = p)
}
pub(super) fn set_rotation(e: &Engine, id: isize, global: bool, mut q: Quat) -> R<()> {
    if global {
        q = frame(e, id)?.1.conjugate() * q;
    }
    if !q.length_squared().is_finite() || q.length_squared() < 1e-12 {
        return Err(host("invalid body rotation"));
    }
    edit(e, id, |v| v.rotation = q.normalize())
}

// Only mix channels present on a supported avatar. Missing input weight
// comes from the incoming pose, not a zero quaternion or a guessed stance.
pub(super) fn mix(
    e: &Engine,
    out: &mut Stream,
    inputs: &[(Stream, f32)],
    scale: f32,
    rest: f32,
) -> R<()> {
    if out.human.is_none() {
        return Ok(());
    }
    limbs::mix(
        out,
        inputs.iter().map(|(s, w)| (s, *w * scale, false)),
        false,
    );
    let mut active = inputs
        .iter()
        .filter_map(|(s, w)| Some((pose(s)?, w.max(0.) * scale)))
        .filter(|(_, w)| *w > 0.);
    let Some((first, w)) = active.next() else {
        return Ok(());
    };
    let mut result = first.clone();
    let mut total = w;
    for (p, w) in active {
        total += w;
        blend(&mut result, p, w / total);
    }
    let missing_weight = rest
        + inputs
            .iter()
            .filter(|(s, _)| pose(s).is_none())
            .map(|(_, w)| w.max(0.) * scale)
            .sum::<f32>();
    if missing_weight > 0. {
        let Some(base) = incoming(e, out.animator, out.root)? else {
            return Ok(());
        };
        blend(
            &mut result,
            &base,
            missing_weight / (total + missing_weight),
        );
    }
    if let Some(h) = &mut out.human {
        h.pose = Some(result);
        h.edited = false;
    }
    Ok(())
}

fn blend(a: &mut Pose, b: &Pose, t: f32) {
    a.position = a.position.lerp(b.position, t);
    a.rotation = a.rotation.slerp(b.rotation, t).normalize();
    for (x, y) in a.muscles.iter_mut().zip(b.muscles) {
        *x += (y - *x) * t;
    }
}

pub(super) fn layers(e: &Engine, out: &mut Stream, layers: &[(Stream, f32, bool)], masks: &[mask::Weights]) -> R<()> {
    limbs::mix(out, layers.iter().map(|(s, w, add)| (s, *w, *add)), true);
    let Some(h) = &mut out.human else {
        return Ok(());
    };
    let mut base = None;
    for (i, (layer, w, add)) in layers.iter().enumerate() {
        let Some(p) = pose(layer) else { continue };
        let w = w.clamp(0., 1.);
        if w == 0. {
            continue;
        }
        let mask = masks.get(i).filter(|m| !m.unrestricted());
        if mask.is_none() && (!*add || i == 0) && w == 1. {
            h.pose = Some(p.clone());
            continue;
        }
        let additive = *add && i > 0;
        if (additive || h.pose.is_none()) && base.is_none() {
            base = incoming(e, out.animator, out.root)?;
        }
        if h.pose.is_none() { h.pose.clone_from(&base); }
        let Some(a) = h.pose.as_mut() else { continue };
        if additive {
            let Some(reference) = base.as_ref() else { continue };
            if mask.is_none_or(|m| m.part(0)) {
                a.position += (p.position - reference.position) * w;
                a.rotation = (Quat::IDENTITY.slerp(p.rotation * reference.rotation.conjugate(), w)
                    * a.rotation).normalize();
            }
            for j in 0..a.muscles.len() {
                if mask.is_none_or(|m| m.muscle(j)) {
                    a.muscles[j] += (p.muscles[j] - reference.muscles[j]) * w;
                }
            }
        } else if let Some(mask) = mask {
            if mask.part(0) {
                a.position = a.position.lerp(p.position, w);
                a.rotation = a.rotation.slerp(p.rotation, w).normalize();
            }
            for (j, val) in a.muscles.iter_mut().enumerate() {
                if mask.muscle(j) { *val += (p.muscles[j] - *val) * w; }
            }
        } else {
            blend(a, p, w);
        }
    }
    Ok(())
}

pub(super) fn reset(e: &Engine, id: isize) -> R<()> {
    let (animator, root) = stream(e, id, |s| (s.animator, s.root))?;
    let (rows, pose) =
        super::super::human_pose::lifetime2017::stance(e, animator, root)?.ok_or_else(missing)?;
    stream(e, id, |s| {
        let h = s.human.as_mut().ok_or_else(missing)?;
        h.pose = pose;
        h.edited = false;
        for (id, position, rotation, scale) in rows {
            s.trs.insert(
                id,
                Trs {
                    position,
                    rotation,
                    scale,
                    mask: 7,
                },
            );
        }
        Ok(())
    })?
}

#[cfg(test)]
pub(in crate::native::bind::animation) fn verify_human_job(
    e: &Shared,
    vm: &mut Runtime,
    asm: usize,
    animator: i32,
    pose: &Pose,
    ids: &[i32],
    roles: [i32; 25],
) -> anyhow::Result<()> {
    use crysirror_dotnet::clr::value::ManagedByRef;
    let id = new_stream(e, animator, 0.02)?;
    write_sample(e, id, pose.channels(), &[], None)?;
    let ns = "UnityEngine.Animations";
    let receiver = |vm: &mut Runtime, value: Value, ty: &str| -> R<Value> {
        let ty = vm.find_type(asm, ty)?;
        Ok(Value::ByRef(ManagedByRef::Boxed(
            vm.box_value(value, &ty)?.as_object()?,
        )))
    };
    let stream_name = "UnityEngine.Animations.AnimationStream";
    let human_name = "UnityEngine.Animations.AnimationHumanStream";
    let input = stream_value(e, vm, id)?;
    let input = receiver(vm, input, stream_name)?;
    let method = vm.find_method(asm, stream_name, "AsHuman", 0)?;
    let hv = vm.invoke(method, &[input])?.unwrap();
    let h = receiver(vm, hv, human_name)?;
    let call = |vm: &mut Runtime, name: &str, args: &[Value]| -> R<Option<Value>> {
        let m = vm.find_method(asm, human_name, name, args.len())?;
        let mut a = vec![h.clone()];
        a.extend_from_slice(args);
        vm.invoke(m, &a)
    };
    for (name, expected) in [
        ("get_leftFootHeight", 0.087f32),
        ("get_rightFootHeight", 0.126),
        ("get_humanScale", pose.scale),
    ] {
        assert_eq!(f32_arg(&call(vm, name, &[])?.unwrap())?, expected, "{name}");
    }
    let before = ids
        .iter()
        .map(|&i| e.world()?.tr(i).map(|x| (x.position, x.rotation)))
        .collect::<R<Vec<_>>>()?;
    let get_vec = |vm: &mut Runtime, name: &str| -> R<Vec3> {
        let value = call(vm, name, &[])?.unwrap();
        e.layouts.vec3(vm, &value)
    };
    let feet = [Vec3::new(-0.01, 0.02, 0.), Vec3::new(0.03, 0., -0.02)];
    let step = super::super::root_motion::Step {
        feet,
        ..Default::default()
    };
    write_sample(e, id, vec![], &[], Some(step))?;
    for dt in [0.02, 0., -0.04, 0.02] {
        stream(e, id, |s| s.delta = dt)?;
        for (name, delta) in ["get_leftFootVelocity", "get_rightFootVelocity"]
            .into_iter()
            .zip(feet)
        {
            let v = get_vec(vm, name)?;
            assert!(v.abs_diff_eq(if dt == 0. { Vec3::ZERO } else { delta / dt }, 1e-5));
        }
    }
    let start = get_vec(vm, "get_bodyLocalPosition")?;
    assert!(pose.position.abs_diff_eq(start, 1e-5));
    let root = e.world()?.world_matrix(ids[0])?;
    let initial = root.transform_point3(start * pose.scale);
    assert!(initial.abs_diff_eq(get_vec(vm, "get_bodyPosition")?, 1e-5));
    let goal = initial + Vec3::new(0.6, -0.3, 0.1);
    let v = e.layouts.new_vec3(vm, goal)?;
    call(vm, "set_bodyPosition", &[v])?;
    assert!(
        (root.inverse().transform_point3(goal) / pose.scale)
            .abs_diff_eq(get_vec(vm, "get_bodyLocalPosition")?, 1e-5)
    );

    let get_rotation = |vm: &mut Runtime, name: &str| -> R<Quat> {
        let value = call(vm, name, &[])?.unwrap();
        e.layouts.quat(vm, &value)
    };
    let turn = Quat::from_rotation_x(0.4);
    let global = e.world()?.world_rotation(ids[0])? * turn;
    let rot = e.layouts.new_quat(vm, global)?;
    call(vm, "set_bodyRotation", &[rot])?;
    assert!(turn.dot(get_rotation(vm, "get_bodyLocalRotation")?).abs() > 0.99999);
    let rot = e.layouts.new_quat(vm, pose.rotation)?;
    call(vm, "set_bodyLocalRotation", &[rot])?;
    let expected = e.world()?.world_rotation(ids[0])? * pose.rotation;
    assert!(expected.dot(get_rotation(vm, "get_bodyRotation")?).abs() > 0.99999);

    let m = new_handle(
        e,
        vm,
        ns,
        "MuscleHandle",
        &[
            ("<humanPartDof>k__BackingField", Value::I32(0)),
            ("<dof>k__BackingField", Value::I32(1)),
        ],
    )?;
    let a = f32_arg(&call(vm, "GetMuscle", std::slice::from_ref(&m))?.unwrap())?;
    assert_eq!(a, pose.muscles[1]);
    let changed = if a > 0. { -0.3 } else { 0.3 };
    call(vm, "SetMuscle", &[m.clone(), Value::F32(changed)])?;
    assert_eq!(f32_arg(&call(vm, "GetMuscle", &[m])?.unwrap())?, changed);

    let sampled = snapshot(e, id)?;
    flush(e, id)?;
    let solved = snapshot(e, id)?;
    assert!(solved.trs.iter().any(|(k, x)| {
        sampled
            .trs
            .get(k)
            .is_some_and(|y| x.rotation.dot(y.rotation).abs() < 0.99999)
    }));
    for (&i, &(p, q)) in ids.iter().zip(&before) {
        let w = e.world()?;
        assert_eq!(p, w.tr(i)?.position);
        assert_eq!(q, w.tr(i)?.rotation);
    }
    apply(e, vm, id, 1., false)?;
    for (&i, t) in &solved.trs {
        let w = e.world()?;
        assert!(w.tr(i)?.position.abs_diff_eq(t.position, 1e-5));
        assert!(w.tr(i)?.rotation.dot(t.rotation).abs() > 0.99999);
    }
    // The same rig exercises both asymmetric feet and arm axes, with
    // rotation, nonunit scale and a translated root.
    let position = |vm: &mut Runtime, name: &str, i: i32| -> R<Vec3> {
        let v = call(vm, name, &[Value::I32(i)])?.unwrap();
        e.layouts.vec3(vm, &v)
    };
    let rotation = |vm: &mut Runtime, name: &str, i: i32| -> R<Quat> {
        let v = call(vm, name, &[Value::I32(i)])?.unwrap();
        e.layouts.quat(vm, &v)
    };
    let root_q = e.world()?.world_rotation(ids[0])?;
    let sample_q = Quat::from_rotation_z(0.3);
    let contact = Vec3::new(0.1, -0.2, 0.4);
    let mut channels = Vec::new();
    for i in 0..4 {
        for (j, v) in contact
            .to_array()
            .into_iter()
            .chain(sample_q.to_array())
            .enumerate()
        {
            let mut b = pose.channels()[0].0.clone();
            b.attribute = 14 + i * 7 + j as u32;
            channels.push((b, 0, v));
        }
    }
    write_sample(e, id, channels, &[], None)?;
    let k = std::f32::consts::FRAC_1_SQRT_2;
    let foot = Quat::from_xyzw(0.5, -0.5, 0.5, 0.5);
    let manual = Vec3::new(0.8, 1.5, -0.2);
    let explicit = e.layouts.new_vec3(vm, manual)?;
    call(vm, "SetHintPosition", &[Value::I32(3), explicit])?;
    for (i, role) in [3, 4, 16, 17].into_iter().enumerate() {
        let mid = e.world()?.world_position(ids[roles[role] as usize])?;
        let expected = if i < 2 {
            let q = rotation(vm, "GetGoalRotationFromPose", i as i32)?;
            mid - q * foot.inverse() * Vec3::Y * (0.25 * pose.scale)
        } else if i == 3 {
            manual
        } else {
            mid
        };
        let got = position(vm, "GetHintPosition", i as i32)?;
        assert!(
            got.abs_diff_eq(expected, 1e-5),
            "hint {i}: {got:?} vs {expected:?}"
        );
    }
    for i in 0..4i32 {
        let goal = Value::I32(i);
        let n = i as usize;
        let bone = ids[roles[[5, 6, 18, 19][n]] as usize];
        let actual = e.world()?.world_position(bone)?;
        let before_q = rotation(vm, "GetGoalRotationFromPose", i)?;
        assert!(position(vm, "GetGoalPositionFromPose", i)?.abs_diff_eq(actual, 1e-4));
        let local = contact - sample_q * Vec3::X * [0.087, 0.126, 0., 0.][n];
        assert!(position(vm, "GetGoalLocalPosition", i)?.abs_diff_eq(local, 1e-5));
        let axis = [
            foot,
            foot,
            Quat::from_xyzw(k, 0., k, 0.),
            Quat::from_xyzw(0., k, 0., k),
        ][n];
        assert!(
            rotation(vm, "GetGoalRotation", i)?
                .dot(root_q * sample_q * axis)
                .abs()
                > 0.99999
        );
        let desired = Quat::from_rotation_y(0.41);
        let v = e.layouts.new_quat(vm, desired)?;
        call(vm, "SetGoalRotation", &[goal.clone(), v])?;
        assert!(rotation(vm, "GetGoalRotation", i)?.dot(desired).abs() > 0.99999);
        assert!(
            rotation(vm, "GetGoalLocalRotation", i)?
                .dot(root_q.inverse() * desired * axis.inverse())
                .abs()
                > 0.99999
        );
        assert!(
            position(vm, "GetGoalPosition", i)?
                .abs_diff_eq(root.transform_point3(local * pose.scale), 1e-5)
        );
        let target = actual + Vec3::new(-0.13, 0.05, 0.1);
        let v = e.layouts.new_vec3(vm, target)?;
        call(vm, "SetGoalPosition", &[goal.clone(), v])?;
        assert!(
            position(vm, "GetGoalLocalPosition", i)?
                .abs_diff_eq(root.inverse().transform_point3(target) / pose.scale, 1e-5)
        );
        assert!(position(vm, "GetGoalPosition", i)?.abs_diff_eq(target, 1e-5));
        assert!(position(vm, "GetGoalPositionFromPose", i)?.abs_diff_eq(actual, 1e-5));
        assert!(
            rotation(vm, "GetGoalRotationFromPose", i)?
                .dot(before_q)
                .abs()
                > 0.99999
        );
    }
    call(vm, "SolveIK", &[])?;
    // Exercise the public wrappers with a scaled, rotated root. This
    // rig has neck/chest but no eyes, so eye-only writes must be inert.
    let saved = snapshot(e, id)?;
    let skull = ids[roles[11] as usize];
    let neck = ids[roles[10] as usize];
    let spine = ids[roles[7] as usize];
    let avatar = super::super::runtime_state::avatar(e, animator)?.unwrap();
    let post = limbs::post_axis(&avatar, 11)?;
    let gaze = |s: &Stream| -> R<(Vec3, Vec3)> {
        let (m, r) = stream_frame(e, s, skull)?;
        Ok((m.w_axis.truncate(), r * post * Vec3::NEG_Y))
    };
    let (origin, forward) = gaze(&saved)?;
    let goal = origin + Quat::from_rotation_y(0.65) * forward * 4.;
    let target = e.layouts.new_vec3(vm, goal)?;
    call(vm, "SetLookAtPosition", &[target.clone()])?;
    call(vm, "SetLookAtEyesWeight", &[Value::F32(1.)])?;
    call(vm, "SolveIK", &[])?;
    assert!(gaze(&snapshot(e, id)?)?.1.abs_diff_eq(forward, 1e-5));
    call(vm, "SetLookAtHeadWeight", &[Value::F32(1.)])?;
    call(vm, "SetLookAtClampWeight", &[Value::F32(1.)])?;
    call(vm, "SolveIK", &[])?;
    assert!(gaze(&snapshot(e, id)?)?.1.abs_diff_eq(forward, 1e-5));
    call(vm, "SetLookAtClampWeight", &[Value::F32(0.)])?;
    call(vm, "SolveIK", &[])?;
    let turned = snapshot(e, id)?;
    let (o, v) = gaze(&turned)?;
    assert!(v.dot((goal - o).normalize()) > 0.99999);
    assert!(
        turned.trs[&neck]
            .rotation
            .dot(saved.trs[&neck].rotation)
            .abs()
            < 0.9999
    );
    assert!(
        turned.trs[&spine]
            .rotation
            .dot(saved.trs[&spine].rotation)
            .abs()
            > 0.99999
    );
    stream(e, id, |s| *s = saved.clone())?;
    call(vm, "SetLookAtPosition", &[target])?;
    call(vm, "SetLookAtBodyWeight", &[Value::F32(0.8)])?;
    call(vm, "SolveIK", &[])?;
    let torso = snapshot(e, id)?;
    assert!(
        torso.trs[&spine]
            .rotation
            .dot(saved.trs[&spine].rotation)
            .abs()
            < 0.99999
    );
    assert!(
        torso.trs[&skull]
            .rotation
            .dot(saved.trs[&skull].rotation)
            .abs()
            > 0.99999
    );
    let (o, v) = gaze(&torso)?;
    assert!(v.dot((goal - o).normalize()) > forward.dot((goal - origin).normalize()));
    stream(e, id, |s| *s = saved)?;
    let mut desired = [Vec3::ZERO; 4];
    for (n, role) in [1, 2, 14, 15].into_iter().enumerate() {
        let i = n as i32;
        let tip = position(vm, "GetGoalPositionFromPose", i)?;
        let anchor = e.world()?.world_position(ids[roles[role] as usize])?;
        let target = tip.lerp(anchor, 0.15);
        let weight = if n % 2 == 0 { 1. } else { 0.5 };
        desired[n] = tip.lerp(target, weight);
        let v = e.layouts.new_vec3(vm, target)?;
        call(vm, "SetGoalPosition", &[Value::I32(i), v])?;
        call(
            vm,
            "SetGoalWeightPosition",
            &[Value::I32(i), Value::F32(weight)],
        )?;
        call(
            vm,
            "SetGoalWeightRotation",
            &[Value::I32(i), Value::F32(1.)],
        )?;
    }
    call(vm, "SolveIK", &[])?;
    for (n, target) in desired.into_iter().enumerate() {
        let actual = position(vm, "GetGoalPositionFromPose", n as i32)?;
        assert!(
            actual.abs_diff_eq(target, 1e-4),
            "goal {n}: {actual:?} vs {target:?}"
        );
        assert!(
            rotation(vm, "GetGoalRotationFromPose", n as i32)?
                .dot(Quat::from_rotation_y(0.41))
                .abs()
                > 0.99999
        );
    }
    let limbs = snapshot(e, id)?;
    for (&t, row) in &solved.trs {
        assert_eq!(limbs.trs[&t].position, row.position);
        assert_eq!(limbs.trs[&t].scale, row.scale);
    }
    let mut base = sampled;
    base.human.as_mut().unwrap().pose = Some(pose.clone());
    let mut mixed = Stream {
        animator,
        root: base.root,
        human: Some(Box::default()),
        ..Stream::default()
    };
    blend_into(
        e,
        &mut mixed,
        &[(base.clone(), 0.75), (solved.clone(), 0.25)],
        true,
    )?;
    let want = a + (changed - a) * 0.25;
    assert!((mixed.human.as_ref().unwrap().pose.as_ref().unwrap().muscles[1] - want).abs() < 1e-5);
    layer_into(e, &mut mixed, &[(base, 1., false), (solved, 0.25, false)])?;
    assert!((mixed.human.as_ref().unwrap().pose.as_ref().unwrap().muscles[1] - want).abs() < 1e-5);
    call(vm, "ResetToStancePose", &[])?;
    let reset = snapshot(e, id)?;
    assert!(reset.trs.values().all(|t| t.mask == 7));
    for (&i, &(p, q)) in ids.iter().zip(&before).skip(1) {
        let x = reset.trs[&i];
        assert!(p.abs_diff_eq(x.position, 1e-5));
        assert!(q.dot(x.rotation).abs() > 0.99999);
    }
    free_stream(e, id)?;
    super::foot_tests::verify(e, vm, animator, ids, roles, pose.scale)?;
    controller_ik::verify(e, vm, animator, ids, roles)?;
    Ok(())
}

#[test]
fn muscle_handles_do_not_wrap_into_the_next_body_part() {
    let mut n = 0;
    for p in 0..16 {
        let mut dof = 0;
        while let Ok(i) = index((p, dof)) {
            assert_eq!(i, n);
            n += 1;
            dof += 1;
        }
        assert!(index((p, -1)).is_err());
    }
    assert_eq!(n, 95);
    assert!(index((16, 0)).is_err());
}
