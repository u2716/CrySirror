// SPDX-License-Identifier: MPL-2.0
//! A generic clip may contain both local Transform curves and a second,
//! animator-relative recording of the motion bone (RootT/Q). Keep the
//! authored local tracks when present. Resolve missing tracks through the
//! sampled parent chain, never through the previous frame's world matrix.
use super::*;

pub(super) struct Chain {
    // Excludes the Animator itself.
    paths: Vec<u32>,
}

fn index(v: &F) -> Option<usize> {
    let F::Int(i) = v else { return None };
    usize::try_from(*i).ok()
}

impl Chain {
    pub(super) fn read(f: &Fields) -> Option<Self> {
        let bone = index(props::field(f, "m_Avatar.m_RootMotionBoneIndex")?)?;
        let ids = field_array(f, "m_Avatar.m_AvatarSkeleton.data.m_ID")?;
        let chain = field_array(f, "m_Avatar.m_RootMotionSkeletonIndexArray")?;
        if chain.len() < 2
            || chain.len() > ids.len()
            || index(chain.first()?)? != 0
            || index(chain.last()?)? != bone
        {
            return None;
        }
        let mut paths = Vec::with_capacity(chain.len() - 1);
        let mut prev = 0;
        for item in &chain[1..] {
            let i = index(item)?;
            let F::Int(id) = ids.get(i)? else { return None };
            let hash = *id as u32;
            if i <= prev || hash == 0 || paths.contains(&hash) {
                return None;
            }
            paths.push(hash);
            prev = i;
        }
        Some(Self { paths })
    }

    pub(super) fn apply(
        &self,
        e: &Engine,
        go: i32,
        values: &mut Vec<Sample>,
        step: Option<&mut crate::native::bind::animation::root_motion::Step>,
    ) -> R<()> {
        let mut channels = [None; 7];
        for (b, k, x) in values.iter() {
            if let Some(i @ 0..=6) = lane(b)
                && (*k != 0 || !x.is_finite() || channels[i].replace(*x).is_some())
            {
                return Ok(());
            }
        }
        let position = match channels[..3] {
            [Some(x), Some(y), Some(z)] => Some(Vec3::new(x, y, z)),
            [None, None, None] => None,
            _ => return Ok(()),
        };
        let rotation = match channels[3..] {
            [Some(x), Some(y), Some(z), Some(w)] => {
                let q = Quat::from_xyzw(x, y, z, w);
                if !q.length_squared().is_normal() {
                    return Ok(());
                }
                Some(q.normalize())
            }
            [None, None, None, None] => None,
            _ => return Ok(()),
        };
        if position.is_none() && rotation.is_none() {
            return Ok(());
        }
        let mut bound = slots::Root::open(e, go)?;
        let mut parent = e.world()?.transform_of(go)?;
        let shift = step.as_ref().map_or(Vec3::ZERO, |s| s.remove_from_pose);
        let mut point = position.map(|p| p - shift);
        // When both tracks exist, remove the projected displacement from
        // the authored local pose. It is a vector, so ancestor translations
        // must not participate in its conversion to bone-local coordinates.
        let mut local_shift = shift;
        let mut orientation = rotation;
        let trace = pose_trace::active();
        if trace {
            pose_trace::rig(e, format_args!("go={go} root_tr={parent} paths={:?} root_position={position:?} root_rotation={rotation:?} shift={shift:?}", self.paths));
        }
        for (i, &path) in self.paths.iter().enumerate() {
            let Some(node) = bound.target(path)? else {
                return Ok(());
            };
            let world = e.world()?;
            let tr = world.transform_of(node)?;
            let t = world.tr(tr)?;
            if t.rect.is_some() || t.parent != Some(parent) {
                return Ok(());
            }
            parent = tr;
            let mut local = [0.; 10];
            local[..3].copy_from_slice(&t.position.to_array());
            local[3..7].copy_from_slice(&t.rotation.to_array());
            local[7..].copy_from_slice(&t.scale.to_array());
            let mut mask = 0u16;
            for (b, k, v) in values.iter() {
                if b.path != path || b.class_id != 4 {
                    continue;
                }
                let slot = match (b.attribute, b.curves, *k) {
                    (1, 3, 0..=2) => *k,
                    (2, 4, 0..=3) => 3 + *k,
                    (3, 3, 0..=2) => 7 + *k,
                    _ => return Ok(()),
                };
                if !v.is_finite() || mask & (1 << slot) != 0 {
                    return Ok(());
                }
                mask |= 1 << slot;
                local[slot] = *v;
            }
            if trace {
                // local starts at the live pre-retarget value. Only masked
                // lanes have actually been overwritten by sampled tracks.
                let tip = i + 1 == self.paths.len();
                pose_trace::rig(e, format_args!("go={go} path={path} tr={tr} tip={tip} mask={mask:#05x} live_local={:?} sampled_local={local:?} point={point:?} orientation={orientation:?}",
                    (t.position, t.rotation, t.scale)));
            }
            if i + 1 == self.paths.len() {
                if !matches!(mask & 7, 0 | 7) || !matches!(mask & 120, 0 | 120) {
                    return Ok(());
                }
                // Only the verified chain can consume extracted motion.
                // Converted local tracks include the parent inverse scale
                // and rotation. Never subtract an animator-space vector
                // directly from a local channel.
                if point.is_some()
                    && let Some(delta) = step
                {
                    delta.position += delta.extracted;
                }
                let replace = shift != Vec3::ZERO && point.is_some() && mask & 7 != 0;
                if replace {
                    point = Some(Vec3::from_slice(&local) - local_shift);
                }
                if trace {
                    pose_trace::rig(e, format_args!("go={go} motion_tr={tr} replace={replace} emit_position={} emit_rotation={}",
                        point.is_some() && (replace || mask & 7 == 0), orientation.is_some() && mask & 120 == 0));
                }
                values.retain(|(b, _, _)| {
                    !matches!(lane(b), Some(0..=6))
                        && !(replace && b.path == path && b.class_id == 4 && b.attribute == 1)
                });
                let mut emit = |attribute, data: &[f32]| {
                    let b = Binding {
                        path,
                        attribute,
                        class_id: 4,
                        script: Default::default(),
                        pptr: false,
                        custom: 0,
                        curves: data.len(),
                    };
                    values.extend(data.iter().enumerate().map(|(k, &v)| (b.clone(), k, v)));
                };
                if let Some(p) = point
                    && (replace || mask & 7 == 0)
                {
                    emit(1, &p.to_array());
                }
                if let Some(q) = orientation
                    && mask & 120 == 0
                {
                    emit(2, &q.to_array());
                }
                return Ok(());
            }
            let q = Quat::from_slice(&local[3..7]);
            if !q.length_squared().is_normal() {
                return Ok(());
            }
            let inv = q.normalize().conjugate();
            let s = Vec3::from_slice(&local[7..]);
            if let Some(p) = point {
                let next = (inv * (p - Vec3::from_slice(&local))) / s;
                if shift != Vec3::ZERO {
                    local_shift = (inv * local_shift) / s;
                }
                if !next.is_finite() || !local_shift.is_finite() {
                    return Ok(());
                }
                point = Some(next);
            }
            // Undo the same axial-vector reflection used by the forward
            // Transform composition, using this frame's sampled scale.
            orientation = orientation.map(|q| {
                crate::native::world::World::reflect_rotation((inv * q).normalize(), s.signum())
            });
        }
        Ok(())
    }
}

// Execute the installed AnimationModule methods for both building and assigning
// a rig. Use a rotated, non-uniformly scaled parent which also moves this frame.
#[test]
#[ignore = "requires original Unity player modules"]
fn installed_generic_avatar_motion_bone_uses_sampled_parent() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::Value;
    let path = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(path.join("UnityEngine.CoreModule.dll"))?)?;
    let asm = vm.load_assembly(&std::fs::read(
        path.join("UnityEngine.AnimationModule.dll"),
    )?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [128, 96]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Generic", "Generic.unity", 0);
    e.world()?.active_scene = scene;
    let mut create = |name| bind::core::create_game_object(&e, &mut vm, None, name, false);
    let go = create("root")?;
    let arm = create("pivot")?;
    let tip = create("tip")?;
    let tr = e.world()?.transform_of(go)?;
    let a = e.world()?.transform_of(arm)?;
    let b = e.world()?.transform_of(tip)?;
    {
        let mut w = e.world()?;
        w.set_parent(a, Some(tr), false)?;
        w.set_parent(b, Some(a), false)?;
        w.set_world_position(tr, Vec3::splat(5.))?;
    }
    let ty = vm.find_type(asm, "UnityEngine.Animator")?;
    let animator = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let make = vm.find_method(asm, "UnityEngine.AvatarBuilder", "BuildGenericAvatar", 2)?;
    let name = Value::Object(vm.string("pivot/tip")?);
    let obj = e.world()?.wrapper(go)?;
    let avatar = vm.invoke(make, &[obj, name])?.unwrap();
    let set = vm.find_method(asm, "UnityEngine.Animator", "set_avatar", 1)?;
    let owner = e.world()?.wrapper(animator)?;
    vm.invoke(set, &[owner, avatar])?;
    let q = Quat::from_rotation_y(0.72);
    let lq = Quat::from_rotation_z(0.83);
    let mut frame = vec![];
    for (attribute, data) in [
        (1, vec![1., -1., 0.]),
        (2, q.to_array().to_vec()),
        (3, vec![2., 3., 4.]),
    ] {
        let binding = Binding {
            path: crc32("pivot"),
            attribute,
            class_id: 4,
            script: Default::default(),
            custom: 0,
            pptr: false,
            curves: data.len(),
        };
        for (k, y) in data.into_iter().enumerate() {
            frame.push((binding.clone(), k, y));
        }
    }
    let point = Vec3::new(1., -1., 0.) + q * Vec3::new(2., 6., 12.);
    for (k, y) in point
        .to_array()
        .into_iter()
        .chain((q * lq).to_array())
        .enumerate()
    {
        frame.push((
            Binding {
                path: 0,
                attribute: k as u32 + 7,
                class_id: 95,
                script: Default::default(),
                custom: 8,
                pptr: false,
                curves: 1,
            },
            0,
            y,
        ));
    }
    let mut mirrored = frame.clone();
    for (binding, k, value) in &mut mirrored {
        if binding.class_id == 4 && binding.attribute == 3 && *k == 0 {
            *value = -*value;
        }
    }
    let mut sparse = frame.clone();
    sparse.pop();
    let before = sparse.clone();
    retarget(&e, animator, go, &mut sparse)?;
    assert_eq!(sparse, before);
    let mut full = frame.clone();
    retarget(&e, animator, go, &mut frame)?;
    assert!(frame.iter().all(|(b, _, _)| b.class_id == 4));
    bind::animation::pose::apply(&e, &mut vm, go, &[], &frame)?;
    {
        let w = e.world()?;
        assert!(
            w.local_position(b)?
                .abs_diff_eq(Vec3::new(1., 2., 3.), 1e-5)
        );
        assert!(w.tr(b)?.rotation.dot(lq).abs() > 0.99999);
        assert!(
            w.world_position(b)?
                .abs_diff_eq(Vec3::splat(5.) + point, 1e-5)
        );
    }
    full.extend(
        frame
            .iter()
            .filter(|(b, _, _)| b.path == crc32("pivot/tip"))
            .cloned(),
    );
    for (b, _, v) in &mut full {
        if b.class_id == 95 && b.attribute == 7 {
            *v += 0.0001;
        }
    }
    retarget(&e, animator, go, &mut full)?;
    assert_eq!(full, frame);
    // A projected root must move the character once, even with an
    // explicit local curve for the motion bone. A failed binding must not
    // move it at all.
    let slide = Vec3::new(0.8, 0., 0.5);
    let mut shifted = sparse.clone();
    let mut step = crate::native::bind::animation::root_motion::Step {
        extracted: slide,
        remove_from_pose: slide,
        ..Default::default()
    };
    retarget_motion(&e, animator, go, &mut shifted, Some(&mut step))?;
    assert_eq!(step.position, Vec3::ZERO);
    let mut shifted = before.clone();
    shifted.push((
        Binding {
            path: 0,
            attribute: 13,
            class_id: 95,
            script: Default::default(),
            custom: 8,
            pptr: false,
            curves: 1,
        },
        0,
        (q * lq).w,
    ));
    shifted.extend(
        frame
            .iter()
            .filter(|(b, _, _)| b.path == crc32("pivot/tip"))
            .cloned(),
    );
    let mut projected = shifted.clone();
    retarget_motion(&e, animator, go, &mut shifted, Some(&mut step))?;
    bind::animation::pose::apply(&e, &mut vm, go, &[], &shifted)?;
    assert_eq!(step.position, slide);
    let w = e.world()?;
    assert!((w.world_position(b)? + step.position).abs_diff_eq(Vec3::splat(5.) + point, 1e-5));
    drop(w);

    // A baked height is independent of horizontal root extraction. Here
    // the two recordings intentionally disagree on height, as can happen
    // when a character is scaled relative to the source recording.
    for (binding, k, v) in &mut projected {
        if binding.path == crc32("pivot/tip") && binding.attribute == 1 && *k == 1 {
            *v += 0.25;
        }
    }
    step.position = Vec3::ZERO;
    retarget_motion(&e, animator, go, &mut projected, Some(&mut step))?;
    bind::animation::pose::apply(&e, &mut vm, go, &[], &projected)?;
    let position = e.world()?.world_position(b)?;
    assert!((position + step.position).abs_diff_eq(Vec3::splat(5.) + point + Vec3::Y * 0.75, 1e-5));

    retarget(&e, animator, go, &mut mirrored)?;
    bind::animation::pose::apply(&e, &mut vm, go, &[], &mirrored)?;
    let w = e.world()?;
    assert!(w.world_position(b)?.abs_diff_eq(Vec3::splat(5.) + point, 1e-5));
    assert!(w.world_rotation(b)?.dot(q * lq).abs() > 0.99999);

    Ok(())
}
