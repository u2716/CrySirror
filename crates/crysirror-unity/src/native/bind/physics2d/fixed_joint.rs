// SPDX-License-Identifier: MPL-2.0
//! Unity's Fixed Joint 2D manual specifies a rigid weld at frequency zero.
//! Keep both local frames for the lifetime of the constraint: constructing
//! a fresh weld at each step would silently adopt drift or a teleported pose.
use super::*;
use crate::native::bind::props;
use crysirror_physics::{JointDesc, JointHandle};
mod axes;
pub(super) mod breaking;
mod loads;
use axes::Plan;
use loads::{Load, FRICTION, TARGET, RELATIVE};
pub(super) use loads::apply_loads;
pub(super) use axes::{HINGE, DISTANCE, SPRING, SLIDER, WHEEL, motion, effort};

pub(super) const CLASS: i32 = 255;
pub(super) const SUPPORTED: &[i32] = &[CLASS, HINGE, DISTANCE, SPRING, SLIDER, WHEEL, FRICTION, TARGET, RELATIVE];

#[derive(Clone, Copy, PartialEq)]
struct Anchors {
    local: Vec2,
    connected: Option<Vec2>,
    scale: Vec2,
    other_scale: Vec2,
}

pub(super) struct Link {
    pub(super) ends: [BodyHandle; 2],
    owners: [Option<i32>; 2],
    reaction: (Vec2, f32),
    joint: JointHandle,
    anchors: Anchors,
    plan: Plan,
    connected: Vec2,
    captured: Option<f32>,
    relative: Quat,
    contacts: bool,
}

fn frames(anchors: Anchors, a: Pose, b: Pose, relative: Quat, contacts_enabled: bool)
    -> (JointDesc, Vec2)
{
    let first = Pose::at((anchors.local * anchors.scale).extend(0.));
    let offset = b.rotation.inverse()
        * (a.translation - b.translation + a.rotation * first.translation);
    let connected = anchors.connected.unwrap_or_else(|| {
        let inv = World::inverse_scale_axes(anchors.other_scale.extend(1.));
        (inv * offset).truncate()
    });
    let second = Pose {
        translation: (anchors.other_scale * connected).extend(0.),
        rotation: relative,
    };
    (JointDesc::Fixed { local_frame1: first, local_frame2: second, contacts_enabled }, connected)
}

fn disconnect(s: &mut Sim, id: i32) -> R<()> {
    if let Some(old) = s.fixed_joints.remove(&id) {
        s.world.remove_joint(old.joint).map_err(anyhow_err)?;
    }
    Ok(())
}

fn connect(e: &Engine, vm: &mut Runtime, s: &mut Sim, id: i32) -> R<bool> {
    let (own, scene, mut anchors, contacts, plan) = {
        let w = e.world()?;
        let Kind::Component(c) = &w.obj(id)?.kind else { return Ok(false) };
        let go = w.go(c.go)?;
        if !c.enabled || !w.active_in_hierarchy(c.go) || go.scene == crate::native::loader::ASSET_SCENE {
            return Ok(false);
        }
        let Some(&own) = go.components.iter().find(|k|
            w.objects.get(k).is_some_and(|o| o.class == CLASS_RIGIDBODY_2D)
        ) else { return Ok(false) };
        let f = &c.fields;
        let Some(plan) = Plan::read(e, w.obj(id)?.class, f) else { return Ok(false) };
        let (auto_key, point_key) = match plan {
            Plan::Load(Load::Target { .. }) => ("m_AutoConfigureTarget", "m_Target"),
            Plan::Load(Load::Relative { .. }) => ("m_AutoConfigureOffset", "m_LinearOffset"),
            _ => ("m_AutoConfigureConnectedAnchor", "m_ConnectedAnchor"),
        };
        let auto = f.bool(auto_key).unwrap_or(true);
        let anchors = Anchors {
            local: if matches!(plan, Plan::Load(Load::Relative { .. })) { Vec2::ZERO } else { v2(f, "m_Anchor", Vec2::ZERO) },
            connected: (!auto).then(|| v2(f, point_key, Vec2::ZERO)),
            scale: w.lossy_scale(w.transform_of(c.go)?)?.truncate(),
            other_scale: Vec2::ONE,
        };
        (own, go.scene, anchors, f.bool("m_EnableCollision").or_else(|| f.bool("m_CollideConnected")).unwrap_or(false), plan)
    };
    let Some(a) = s.bodies.get(&own).filter(|b| b.desc.enabled) else { return Ok(false) };
    let a = a.handle;
    let target = matches!(plan, Plan::Load(Load::Target { .. }));
    let connected_body = if target { None } else { props::object_id(e, vm, id, "m_ConnectedRigidBody")? };
    let b = match connected_body {
        Some(other) => {
            let Some(b) = s.bodies.get(&other).filter(|b| b.desc.enabled) else { return Ok(false) };
            let Some(tr) = b.transform else { return Ok(false) };
            let w = e.world()?;
            if other == own || w.go(w.owner(other)?)?.scene != scene { return Ok(false); }
            if !matches!(plan, Plan::Load(Load::Relative { .. })) {
                anchors.other_scale = w.lossy_scale(tr)?.truncate();
            }
            b.handle
        }
        // No connected Rigidbody2D means a world-space anchor. As in the
        // shared 3D adapter, one collider-free static body represents world.
        None => match s.world.handle(key(0)) {
            Some(ground) => ground,
            None => s.world.upsert(key(0), &BodyDesc { mass: Some(1.), ..Default::default() }, &[])
                .map_err(anyhow_err)?,
        },
    };
    let ends = [a, b];
    let kept = s.fixed_joints.get(&id).filter(|link| link.ends == ends);
    if matches!(plan, Plan::Weld | Plan::Hinge { .. } | Plan::Load(_))
        && kept.is_some_and(|link| link.anchors == anchors && link.contacts == contacts && link.plan == plan) {
        return Ok(true);
    }
    let pa = s.world.state(a).map_err(anyhow_err)?.pose;
    let pb = s.world.state(b).map_err(anyhow_err)?.pose;
    let recapture = matches!(plan, Plan::Load(Load::Relative { angle: None, .. }))
        && kept.is_some_and(|l| l.anchors.connected.is_some());
    let relative = kept.filter(|_| !recapture)
        .map_or_else(|| (pb.rotation.inverse() * pa.rotation).normalize(), |link| link.relative);
    // Changing a motor or a limit must not recapture a drifting auto-anchor.
    let resolved = match kept.filter(|l| l.anchors == anchors) {
        Some(l) => Anchors { connected: Some(l.connected), ..anchors },
        None if target && anchors.connected.is_none() =>
            Anchors { connected: Some(pa.translation.truncate()), ..anchors },
        None => anchors,
    };
    let (desc, connected) = frames(resolved, pa, pb, relative, contacts);
    let new_anchors = kept.is_none_or(|l| l.anchors != anchors);
    if new_anchors && anchors.connected.is_none() {
        props::update_fields(e, id, |f| {
            let key = if target {
                "m_Target"
            } else if matches!(plan, Plan::Load(Load::Relative { .. })) {
                props::set_field(f, "m_AngularOffset", managed::Value::Float(f64::from(angle_of(relative).to_degrees())));
                "m_LinearOffset"
            } else {
                "m_ConnectedAnchor"
            };
            props::set_field(f, key, managed::Value::Floats(connected.to_array().to_vec()));
        })?;
    }
    let mass = |id: i32| -> R<f32> {
        let Some(o) = s.bodies.get(&id).filter(|o| o.desc.kind == BodyKind::Dynamic) else {
            return Ok(0.);
        };
        let m = s.world.local_mass(o.handle).map_err(anyhow_err)?;
        if matches!(plan, Plan::SpringWeld { .. }) {
            let axis = m.inertia_rotation.inverse() * Vec3::Z;
            Ok(if o.desc.locked_rotation[2] { 0. } else { (axis * axis).dot(m.inertia) })
        } else {
            Ok(m.mass)
        }
    };
    let kg = if matches!(plan, Plan::Span { hz, .. } | Plan::Wheel { hz, .. } | Plan::SpringWeld { hz, .. } if hz > 0.) {
        [mass(own)?, connected_body.map(mass).transpose()?.unwrap_or(0.)]
    } else {
        [0., 0.]
    };
    let (axis, captured) = if let Plan::Span { distance, .. } = plan {
        let prev = kept.filter(|l| !new_anchors && matches!(l.plan, Plan::Span { distance: None, .. }))
            .and_then(|l| l.captured);
        let direction = pb.rotation.inverse()
            * (pa.translation - pb.translation + pa.rotation * (anchors.local * anchors.scale).extend(0.))
            - (connected * anchors.other_scale).extend(0.);
        let rest = distance.or(prev).unwrap_or_else(|| direction.length());
        if distance.is_none() && prev.is_none() {
            props::update_fields(e, id, |f| {
                props::set_field(f, "m_Distance", managed::Value::Float(f64::from(rest)));
            })?;
        }
        (Some(plan.span(&desc, direction.truncate(), rest, kg)), Some(rest))
    } else if matches!(plan, Plan::Slider { .. } | Plan::Wheel { .. }) {
        let angle = match plan {
            Plan::Wheel { angle, .. } | Plan::Slider { angle: Some(angle), .. } => angle,
            _ => match kept.filter(|l| !new_anchors && matches!(l.plan, Plan::Slider { angle: None, .. }))
                .and_then(|l| l.captured)
            {
                Some(angle) => angle,
                None => {
                    let delta = pa.translation - pb.translation + pa.rotation * (anchors.local * anchors.scale).extend(0.)
                        - pb.rotation * (connected * anchors.other_scale).extend(0.);
                    let angle = if delta.length_squared() <= 1e-12 { 0. } else { delta.y.atan2(delta.x).to_degrees() };
                    props::update_fields(e, id, |f| {
                        props::set_field(f, "m_Angle", managed::Value::Float(f64::from(angle)));
                    })?;
                    angle
                }
            },
        };
        let local = pb.rotation.inverse() * Quat::from_rotation_z(angle.to_radians());
        (Some(plan.track(&desc, local, kg)), Some(angle))
    } else if matches!(plan, Plan::SpringWeld { .. }) {
        (Some(plan.track(&desc, relative, kg)), None)
    } else {
        (plan.axes(&desc), None)
    };
    // Rigid welds use a fixed joint in attached-first order, whereas
    // drives use connected-first coordinates. A mode switch rebuilds
    // only the solver joint, retaining the two captured local frames.
    let old = kept.filter(|l| (l.plan == Plan::Weld) == (plan == Plan::Weld)).map(|l| l.joint);
    if old.is_none() { disconnect(s, id)?; }
    let joint = match (old, axis) {
        (Some(h), None) => {
            s.world.update_joint(h, &desc).map_err(anyhow_err)?;
            h
        }
        (None, None) => s.world.create_joint(a, b, &desc).map_err(anyhow_err)?,
        (Some(h), Some(axis)) => {
            s.world.update_axis_joint(h, &axis).map_err(anyhow_err)?;
            h
        }
        (None, Some(axis)) => s.world.create_axis_joint(b, a, &axis).map_err(anyhow_err)?,
    };
    s.fixed_joints.insert(id, Link {
        ends, joint, anchors, relative, contacts, plan, connected, captured,
        owners: [Some(own), connected_body], reaction: (Vec2::ZERO, 0.),
    });
    Ok(true)
}

pub(super) fn sync(e: &Engine, vm: &mut Runtime, s: &mut Sim) -> R<()> {
    let ids = {
        let w = e.world()?;
        SUPPORTED.iter().flat_map(|&k| w.component_ids(k).iter().copied()).collect::<Vec<_>>()
    };
    if !s.fixed_joints.is_empty() {
        let removed: Vec<_> = {
            let w = e.world()?;
            s.fixed_joints.keys().copied().filter(|id|
                w.objects.get(id).is_none_or(|o| !SUPPORTED.contains(&o.class))
            ).collect()
        };
        for id in removed { disconnect(s, id)?; }
    }
    for id in ids {
        if !connect(e, vm, s, id)? { disconnect(s, id)?; }
    }
    Ok(())
}

pub(super) fn reference(e: &Engine, id: i32) -> R<Option<f32>> {
    Ok(sim(e)?.as_ref().and_then(|s| s.fixed_joints.get(&id))
        .map(|link| angle_of(link.relative).to_degrees()))
}

pub(super) fn reaction(e: &Engine, id: i32, dt: Option<f32>) -> R<Option<(Vec2, f32)>> {
    let slot = sim(e)?;
    let Some(s) = slot.as_ref() else { return Ok(None) };
    let Some(link) = s.fixed_joints.get(&id) else { return Ok(None) };
    let scale = match dt {
        None => 1.,
        Some(step) if step > 0. => s.world.fixed_dt() / step,
        _ => return Err(host("Joint2D reaction requires a positive time step")),
    };
    let (force, torque) = last_reaction(s, link)?;
    Ok(Some((force * scale, torque * scale)))
}

fn last_reaction(s: &Sim, link: &Link) -> R<(Vec2, f32)> {
    if matches!(link.plan, Plan::Load(_)) { return Ok(link.reaction); }
    let (force, torque) = s.world.joint_reaction(link.joint).map_err(anyhow_err)?;
    // Axis joints store the attached body second for relative coordinates.
    let sign = if link.plan == Plan::Weld { 1. } else { -1. };
    Ok((force.truncate() * sign, torque.z * sign))
}

#[test]
fn physics2d_fixed_joint_scaled_frames_and_solver_release() -> anyhow::Result<()> {
    let a = Pose { translation: Vec3::new(3., 4., 0.), rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2) };
    let b = Pose::at(Vec3::new(1., 2., 0.));
    let anchors = Anchors { local: Vec2::X, scale: Vec2::splat(2.), connected: None, other_scale: Vec2::new(2., 4.) };
    let (desc, anchor) = frames(anchors, a, b, a.rotation, false);
    assert!(anchor.distance(Vec2::ONE) < 1e-5, "{anchor}");
    let (manual, _) = frames(Anchors { connected: Some(Vec2::ONE), ..anchors }, a, b, a.rotation, false);
    let JointDesc::Fixed { local_frame2, .. } = manual else { unreachable!() };
    assert_eq!(local_frame2.translation, Vec3::new(2., 4., 0.));

    let dt = 0.02;
    let mut world = PhysicsWorld::new(2, WorldConfig { fixed_dt: dt, gravity: Vec3::ZERO, ..Default::default() })?;
    let dynamic = world.upsert(key(1), &BodyDesc {
        pose: a, kind: BodyKind::Dynamic, mass: Some(1.),
        locked_translation: [false, false, true], locked_rotation: [true, true, false],
        ..Default::default()
    }, &[ColliderDesc { shape: Shape::Ball { radius: 0.5 }, ..Default::default() }])?;
    let base = world.upsert(key(2), &BodyDesc { pose: b, mass: Some(1.), ..Default::default() }, &[])?;
    let joint = world.create_joint(dynamic, base, &desc)?;
    for _ in 0..24 {
        world.impulse(dynamic, Vec3::Y * 0.2, None)?;
        world.torque(dynamic, Vec3::Z * 0.02, true)?;
        world.step_fixed(dt)?;
    }
    let held = world.state(dynamic)?.pose;
    assert!(held.translation.distance(a.translation) < 0.01, "{held:?}");
    assert!(held.rotation.dot(a.rotation).abs() > 0.999);
    world.remove_joint(joint)?;
    world.impulse(dynamic, Vec3::Y, None)?;
    world.torque(dynamic, Vec3::Z * 0.1, true)?;
    for _ in 0..10 { world.step_fixed(dt)?; }
    let free = world.state(dynamic)?.pose;
    assert!(free.translation.y > held.translation.y + 0.1);
    assert!(free.rotation.dot(held.rotation).abs() < 0.999);
    Ok(())
}
