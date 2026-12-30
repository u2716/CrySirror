// SPDX-License-Identifier: MPL-2.0
//! Joint components and articulation links as shared six-axis joints.
//!
//! HingeJoint and articulation angles are the body's, seen from what it is
//! connected to. CharacterJoint and ConfigurableJoint keep PhysX's D6 order,
//! the connected frame seen from the body's own, so that their targets and
//! asymmetric twist limits read reversed from the body.
//! Not simulated: preprocessing, projection, mass scales, limit bounciness
//! and contact distance, articulation joint friction.
#[cfg(test)]
mod tests;
use super::*;
use crate::managed::{Fields, Value as Field};
use crate::native::{bind::{contacts, on, props}, lifecycle, loader::ASSET_SCENE, world::Kind};
use crysirror_dotnet::clr::Value;
use crysirror_physics::{AxisDrive, AxisJoint, AxisMotion, JointHandle, Motor};
use glam::{Mat3, Quat};

pub(super) const HINGE: i32 = 59;
const FIXED: i32 = 138;
const CHARACTER: i32 = 144;
const SPRING: i32 = 145;
const CONFIGURABLE: i32 = 153;
use crate::native::world::ARTICULATION;

/// Everything a joint component says, before the bodies' poses.
#[derive(Clone, PartialEq)]
struct Plan {
    anchor: Vec3,
    /// Frame axes in the body's local space (or the world's).
    axes: Quat,
    world_axes: bool,
    other: Other,
    joint: AxisJoint,
    /// The body's own frame comes first.
    own_first: bool,
    limits: [f32; 2],
}

#[derive(Clone, Copy, PartialEq)]
enum Other {
    /// Where the body's frame is when the joint is made.
    Auto,
    /// Its own anchor, with the axes the joint is made with.
    Anchor(Vec3),
    Frame(Pose),
}

pub(super) struct Linked {
    pub joint: JointHandle,
    /// The own body and what it is connected to, as `frames`.
    pub ends: [BodyHandle; 2],
    plan: Plan,
    pub frames: [Pose; 2],
    pub reduced: Option<Box<articulation::StepState>>,
}

fn find<'a>(f: &'a Fields, key: &str) -> Option<&'a Field> {
    f.0.iter().find(|(n, _)| n.strip_prefix("m_").unwrap_or(n).eq_ignore_ascii_case(key)).map(|(_, v)| v)
}
fn num(f: &Fields, key: &str, default: f32) -> f32 {
    props::num(find(f, key)).map_or(default, |v| v as f32)
}
pub(super) fn part(f: &Fields, key: &str, inner: &str, default: f32) -> f32 {
    match find(f, key) {
        Some(Field::Struct(s)) => num(s, inner, default),
        _ => default,
    }
}
fn vec3(f: &Fields, key: &str, default: Vec3) -> Vec3 {
    props::floats(find(f, key), 3).map_or(default, |v| Vec3::from_slice(&v))
}
fn quat(f: &Fields, key: &str) -> Quat {
    let q = props::floats(find(f, key), 4).map_or(Quat::IDENTITY, |v| Quat::from_slice(&v));
    if q.length_squared() > 1e-12 { q.normalize() } else { Quat::IDENTITY }
}

/// X along the axis, Y along the part of the secondary axis across it.
fn axes(axis: Vec3, secondary: Vec3) -> Quat {
    let x = axis.try_normalize().unwrap_or(Vec3::X);
    let y = secondary.reject_from_normalized(x).try_normalize().unwrap_or_else(|| x.any_orthonormal_vector());
    Quat::from_mat3(&Mat3::from_cols(x, y, x.cross(y))).normalize()
}

fn spring(f: &Fields, key: &str) -> Option<[f32; 2]> {
    let stiffness = part(f, key, "spring", 0.);
    (stiffness > 0.).then(|| [stiffness, part(f, key, "damper", 0.).max(0.)])
}
fn limited(lo: f32, hi: f32, spring: Option<[f32; 2]>) -> AxisMotion {
    AxisMotion::Limited { range: [lo.min(hi), hi.max(lo)], spring }
}
fn motor(target_position: f32, target_velocity: f32, stiffness: f32, damping: f32, max_force: f32, acceleration: bool) -> Option<AxisDrive> {
    let max_force = if max_force.is_nan() { 0. } else { max_force.clamp(0., f32::MAX) };
    let motor = Motor { target_position, target_velocity, stiffness: stiffness.max(0.), damping: damping.max(0.), max_force };
    (max_force > 0. && (motor.stiffness > 0. || motor.damping > 0.)).then_some(AxisDrive { motor, acceleration })
}
/// A `JointDrive`; before 5.x its mode enables position (1) and velocity (2).
fn drive(f: &Fields, key: &str, position: f32, velocity: f32) -> Option<AxisDrive> {
    let mode = part(f, key, "mode", 3.) as i32;
    let of = |bit: i32, name| if mode & bit != 0 { part(f, key, name, 0.) } else { 0. };
    motor(
        position,
        // Position-only drives still damp motion about their target, but
        // they must not track the disabled target velocity channel.
        if mode & 2 != 0 { velocity } else { 0. },
        of(1, "positionSpring"), of(3, "positionDamper"),
        part(f, key, "maximumForce", f32::MAX), part(f, key, "useAcceleration", 0.) != 0.,
    )
}

const FREE: AxisMotion = AxisMotion::Free;
const LOCKED: AxisMotion = AxisMotion::Locked;
/// A motor without a spring holds its speed, up to its force.
const SPEED_GAIN: f32 = 1e5;

/// Free-spinning hinge motors can accelerate toward their target but
/// cannot apply the opposite torque to slow a faster hinge down.
fn coasting(angular_speed: f32, target: f32) -> bool {
    target == 0. || angular_speed * target.signum() >= target.abs()
}

fn local_anchor(f: &Fields) -> Vec3 {
    vec3(f, "anchor", Vec3::ZERO)
}

fn connected_frame(f: &Fields) -> Other {
    if num(f, "autoConfigureConnectedAnchor", 1.) != 0. {
        Other::Auto
    } else {
        Other::Anchor(vec3(f, "connectedAnchor", Vec3::ZERO))
    }
}

fn plan(class: i32, f: &Fields) -> Plan {
    let mut joint = AxisJoint { contacts_enabled: num(f, "enableCollision", 0.) != 0., ..Default::default() };
    let mut secondary = Vec3::Y;
    let mut world_axes = false;
    let mut own_first = true;
    match class {
        HINGE => {
            own_first = false;
            joint.motion[3] = if num(f, "useLimits", 0.) != 0. {
                let of = |name| part(f, "limits", name, 0.).clamp(-360., 360.).to_radians();
                limited(of("min"), of("max"), None)
            } else {
                FREE
            };
            joint.drives[3] = if num(f, "useMotor", 0.) != 0. {
                let of = |name| part(f, "motor", name, 0.);
                motor(0., of("targetVelocity").to_radians(), 0., SPEED_GAIN, of("force"), false)
            } else if num(f, "useSpring", 0.) != 0. {
                let of = |name| part(f, "spring", name, 0.);
                motor(of("targetPosition").to_radians(), 0., of("spring"), of("damper"), f32::MAX, num(f, "useAcceleration", 0.) != 0.)
            } else {
                None
            };
        }
        SPRING => {
            let (lo, hi) = (num(f, "minDistance", 0.).max(0.), num(f, "maxDistance", 0.).max(0.));
            let stiffness = num(f, "spring", 10.).max(0.);
            let motion = AxisMotion::Limited { range: [lo.min(hi), hi], spring: Some([stiffness, num(f, "damper", 0.2).max(0.)]) };
            joint.motion = [motion, motion, motion, FREE, FREE, FREE];
            joint.radial = true;
        }
        CHARACTER => {
            secondary = vec3(f, "swingAxis", Vec3::Y);
            let limit = |key| part(f, key, "limit", 0.).to_radians();
            joint.motion[3] = limited(limit("lowTwistLimit"), limit("highTwistLimit"), spring(f, "twistLimitSpring"));
            let swing = spring(f, "swingLimitSpring");
            let (y, z) = (limit("swing1Limit").abs(), limit("swing2Limit").abs());
            joint.motion[4] = limited(-y, y, swing);
            joint.motion[5] = limited(-z, z, swing);
            joint.cone = y == z;
        }
        CONFIGURABLE => {
            secondary = vec3(f, "secondaryAxis", Vec3::Y);
            world_axes = num(f, "configuredInWorldSpace", 0.) != 0.;
            own_first = num(f, "swapBodies", 0.) == 0.;
            joint.radial = true;
            let reach = part(f, "linearLimit", "limit", 0.).abs();
            let angle = |key| part(f, key, "limit", 0.).to_radians();
            let (y, z) = (angle("angularYLimit").abs(), angle("angularZLimit").abs());
            joint.cone = y == z;
            let swing = spring(f, "angularYZLimitSpring");
            let slack = spring(f, "linearLimitSpring");
            let bounds = [
                ("xMotion", limited(0., reach, slack)),
                ("yMotion", limited(0., reach, slack)),
                ("zMotion", limited(0., reach, slack)),
                ("angularXMotion", limited(angle("lowAngularXLimit"), angle("highAngularXLimit"), spring(f, "angularXLimitSpring"))),
                ("angularYMotion", limited(-y, y, swing)),
                ("angularZMotion", limited(-z, z, swing)),
            ];
            for (i, (key, bound)) in bounds.into_iter().enumerate() {
                joint.motion[i] = match num(f, key, 2.) as i32 {
                    0 => LOCKED,
                    1 => bound,
                    _ => FREE,
                };
            }
            let (position, velocity) = (vec3(f, "targetPosition", Vec3::ZERO), vec3(f, "targetVelocity", Vec3::ZERO));
            let turn = quat(f, "targetRotation");
            let turn = if turn.w < 0. { -turn } else { turn };
            let angles = [turn.x, turn.y, turn.z].map(|v| 2. * v.atan2(turn.w));
            let spin = vec3(f, "targetAngularVelocity", Vec3::ZERO);
            let slerp = num(f, "rotationDriveMode", 0.) as i32 == 1;
            for (i, key) in ["xDrive", "yDrive", "zDrive"].into_iter().enumerate() {
                joint.drives[i] = drive(f, key, position[i], velocity[i]);
            }
            for i in 0..3 {
                let key = if slerp { "slerpDrive" } else if i == 0 { "angularXDrive" } else { "angularYZDrive" };
                joint.drives[3 + i] = drive(f, key, angles[i], spin[i]);
            }
            for i in 0..6 {
                if joint.motion[i] == LOCKED {
                    joint.drives[i] = None;
                }
            }
            // A driven limited axis keeps its own range.
            let limited: Vec<usize> = (0..3).filter(|&i| matches!(joint.motion[i], AxisMotion::Limited { .. })).collect();
            if limited.len() == 1 || limited.iter().any(|&i| joint.drives[i].is_some()) {
                for i in limited {
                    joint.motion[i] = AxisMotion::Limited { range: [-reach, reach], spring: slack };
                }
            }
        }
        _ => {}
    }
    let limit = |key| {
        let v = num(f, key, f32::INFINITY);
        if v.is_nan() { f32::INFINITY } else { v }
    };
    Plan {
        anchor: local_anchor(f),
        axes: axes(vec3(f, "axis", Vec3::X), secondary),
        world_axes,
        other: connected_frame(f),
        joint,
        own_first,
        limits: [limit("breakForce"), limit("breakTorque")],
    }
}

/// The degrees of freedom of an articulation joint, in reduced order.
pub(super) fn freedoms(f: &Fields) -> Vec<usize> {
    let free = |key| num(f, key, 0.) as i32 != 0;
    match num(f, "articulationJointType", 0.) as i32 {
        1 => ["linearX", "linearY", "linearZ"].into_iter().position(free).into_iter().collect(),
        // Limits and freedom of the one axis; it is never locked.
        2 => vec![3],
        3 => [("twist", 3), ("swingY", 4), ("swingZ", 5)].into_iter().filter(|(k, _)| free(k)).map(|(_, i)| i).collect(),
        _ => Vec::new(),
    }
}

/// Which drive moves an axis.
pub(super) fn drive_of(f: &Fields, axis: usize) -> &'static str {
    let revolute = num(f, "articulationJointType", 0.) as i32 == 2;
    if revolute { "xDrive" } else { ["xDrive", "yDrive", "zDrive"][axis % 3] }
}

fn articulation(f: &Fields) -> Plan {
    let mut joint = AxisJoint::default();
    for axis in freedoms(f) {
        let key = drive_of(f, axis);
        let of = |name, default| part(f, key, name, default);
        let unit = |v: f32| if axis < 3 { v } else { v.to_radians() };
        let lock = ["linearX", "linearY", "linearZ", "twist", "swingY", "swingZ"][axis];
        joint.motion[axis] = if num(f, lock, 2.) as i32 == 1 {
            limited(unit(of("lowerLimit", 0.)), unit(of("upperLimit", 0.)), None)
        } else {
            FREE
        };
        let (mut stiffness, mut damping, mut acceleration) = (of("stiffness", 0.), of("damping", 0.), false);
        match of("driveType", 0.) as i32 {
            1 => acceleration = true,
            2 => (stiffness, damping) = (SPEED_GAIN, SPEED_GAIN / 10.),
            3 => (stiffness, damping) = (0., SPEED_GAIN),
            _ => {}
        }
        joint.drives[axis] = motor(unit(of("target", 0.)), unit(of("targetVelocity", 0.)), stiffness, damping, of("forceLimit", f32::MAX), acceleration);
    }
    let matched = num(f, "matchAnchors", num(f, "computeParentAnchor", 1.)) != 0.;
    let parent = Pose { translation: vec3(f, "parentAnchorPosition", Vec3::ZERO), rotation: quat(f, "parentAnchorRotation") };
    Plan {
        anchor: vec3(f, "anchorPosition", Vec3::ZERO),
        axes: quat(f, "anchorRotation"),
        world_axes: false,
        other: if matched { Other::Auto } else { Other::Frame(parent) },
        joint,
        own_first: false,
        limits: [f32::INFINITY; 2],
    }
}

pub(super) fn compose(a: Pose, b: Pose) -> Pose {
    Pose { translation: a.translation + a.rotation * b.translation, rotation: (a.rotation * b.rotation).normalize() }
}
pub(super) fn inverse(p: Pose) -> Pose {
    let rotation = p.rotation.inverse();
    Pose { translation: rotation * -p.translation, rotation }
}

/// Scale and shear of a transform, in the axes of its rotation.
fn basis(w: &crate::native::world::World, tr: i32) -> R<Mat3> {
    Ok(Mat3::from_quat(w.world_rotation(tr)?.inverse()) * Mat3::from_mat4(w.world_matrix(tr)?))
}

fn connected_body(e: &Engine, vm: &mut Runtime, id: i32) -> R<Option<i32>> {
    match props::object_id(e, vm, id, "m_ConnectedBody")? {
        Some(body) => Ok(Some(body)),
        None => props::object_id(e, vm, id, "m_ConnectedArticulationBody"),
    }
}

fn connected_anchor(e: &Engine, id: i32) -> R<Vec3> {
    props::with_fields(e, id, |fields, _| {
        match fields.components("m_ConnectedAnchor") {
            Some(values) if values.len() == 3 => Ok(Vec3::from_slice(&values)),
            _ => Err(host("missing or malformed joint connected anchor")),
        }
    })?
}

/// The articulation body the link at `go` hangs from.
pub(super) fn parent_link(w: &crate::native::world::World, go: i32) -> R<Option<i32>> {
    let mut at = w.tr(w.transform_of(go)?)?.parent;
    while let Some(tr) = at {
        let t = w.tr(tr)?;
        let link = w.go(t.go)?.components.iter().copied().find(|c| w.objects.get(c).is_some_and(|o| o.class == ARTICULATION));
        if link.is_some() {
            return Ok(link);
        }
        at = t.parent;
    }
    Ok(None)
}

impl Dynamics {
    pub(super) fn sync_joints(&mut self, e: &Engine, vm: &mut Runtime) -> R<()> {
        let ids: Vec<i32> = e.world()?.joints.iter().copied().collect();
        let gone: Vec<i32> = self.joints.keys().filter(|id| ids.binary_search(id).is_err()).copied().collect();
        for id in gone {
            self.unlink(id);
        }
        for id in ids {
            if !self.link(e, vm, id)? {
                self.unlink(id);
            }
        }
        Ok(())
    }

    fn unlink(&mut self, id: i32) {
        if let Some(old) = self.joints.remove(&id) {
            // The joint is already gone when one of its bodies is.
            let _ = self.world.remove_joint(old.joint);
        }
    }

    /// Makes or updates the joint of component `id`; false when it has none.
    fn link(&mut self, e: &Engine, vm: &mut Runtime, id: i32) -> R<bool> {
        let (class, own, tr) = {
            let w = e.world()?;
            let o = w.obj(id)?;
            let Kind::Component(c) = &o.kind else { return Ok(false) };
            let go = w.go(c.go)?;
            if go.scene == ASSET_SCENE || !w.active_in_hierarchy(c.go) {
                return Ok(false);
            }
            let own = if o.class == ARTICULATION {
                Some(id)
            } else {
                go.components.iter().copied().find(|b| w.objects.get(b).is_some_and(|o| o.class == 54))
            };
            (o.class, own, w.transform_of(c.go)?)
        };
        let Some(own) = own else { return Ok(false) };
        let linked = if class == ARTICULATION {
            let w = e.world()?;
            let go = w.owner(id)?;
            let Some(parent) = parent_link(&w, go)? else { return Ok(false) };
            Some(parent)
        } else {
            connected_body(e, vm, id)?
        };
        let Some(b) = self.bodies.get(&own).filter(|b| b.desc.enabled) else { return Ok(false) };
        let own_body = b.handle;
        let (other_body, other_tr) = match linked {
            Some(l) if l != own => match self.bodies.get(&l).filter(|b| b.desc.enabled) {
                Some(b) => (b.handle, Some(b.transform)),
                None => return Ok(false),
            },
            Some(_) => return Ok(false),
            None => (self.ground()?, None),
        };
        let (mut plan, free_spin) = props::with_fields(e, id, |f, _| {
            let plan = if class == ARTICULATION { articulation(f) } else { plan(class, f) };
            let free_spin = class == HINGE && num(f, "useMotor", 0.) != 0.
                && part(f, "motor", "freeSpin", 0.) != 0.;
            (plan, free_spin)
        })?;
        let ends = [own_body, other_body];
        let kept = self.joints.get(&id).filter(|l| {
            l.ends == ends && l.plan.own_first == plan.own_first && l.plan.axes == plan.axes
                && l.plan.world_axes == plan.world_axes
                && (class != ARTICULATION || l.plan.anchor == plan.anchor && l.plan.other == plan.other)
        });
        let frames = match kept {
            Some(l) if class == ARTICULATION => l.frames,
            _ => {
                let (own_basis, other_basis) = {
                    let w = e.world()?;
                    (basis(&w, tr)?, other_tr.map_or(Ok(Mat3::IDENTITY), |t| basis(&w, t))?)
                };
                let at = |h| self.world.state(h).map(|s| s.pose).map_err(anyhow_err);
                let (own_pose, other_pose) = (at(own_body)?, at(other_body)?);
                let rotation = if plan.world_axes { own_pose.rotation.inverse() * plan.axes } else { plan.axes };
                let mut frame = Pose { translation: own_basis * plan.anchor, rotation: rotation.normalize() };
                let mut other = compose(inverse(other_pose), compose(own_pose, frame));
                if let Some(old) = kept {
                    // Changing an anchor's translation does not redefine the
                    // zero angle of a hinge or a D6 rotation target.
                    frame.rotation = old.frames[0].rotation;
                    other.rotation = old.frames[1].rotation;
                }
                match plan.other {
                    Other::Auto if class != ARTICULATION => {
                        let configured = kept.is_some_and(|l| {
                            l.plan.other == Other::Auto && l.plan.anchor == plan.anchor
                                && frame.translation.abs_diff_eq(l.frames[0].translation, 1e-6)
                        });
                        if configured {
                            let anchor = connected_anchor(e, id)?;
                            other.translation = other_basis * anchor;
                        } else {
                            let world = own_pose.translation + own_pose.rotation * frame.translation;
                            let anchor = match other_tr {
                                Some(tr) => e.world()?.world_to_local(tr)?.transform_point3(world),
                                None => world,
                            };
                            other.translation = other_basis * anchor;
                            props::update_fields(e, id, |f| props::set_field(f, "m_ConnectedAnchor", Field::Floats(anchor.to_array().to_vec())))?;
                        }
                    }
                    Other::Auto => {}
                    Other::Anchor(p) => other.translation = other_basis * p,
                    Other::Frame(p) => other = Pose { translation: other_basis * p.translation, rotation: p.rotation },
                }
                let mut frames = [frame, other];
                if let Some(old) = kept {
                    for (new, old) in frames.iter_mut().zip(old.frames) {
                        if new.translation.abs_diff_eq(old.translation, 1e-6) {
                            new.translation = old.translation;
                        }
                    }
                }
                frames
            }
        };
        if free_spin && let Some(drive) = plan.joint.drives[3] {
            // AxisJointState uses the first solver frame. For hinges this
            // is the connected body, including a moving/rotating parent.
            let own = self.world.state(own_body).map_err(anyhow_err)?;
            let other = self.world.state(other_body).map_err(anyhow_err)?;
            let axis = (other.pose.rotation * frames[1].rotation) * Vec3::X;
            let speed = axis.dot(own.angular_velocity - other.angular_velocity);
            if coasting(speed, drive.motor.target_velocity) {
                plan.joint.drives[3] = None;
            }
        }
        if kept.is_some_and(|l| l.plan == plan && l.frames == frames) {
            return Ok(true);
        }
        let (mut order, mut pair) = (ends, frames);
        if !plan.own_first {
            order.reverse();
            pair.reverse();
        }
        let desc = AxisJoint { frames: pair, ..plan.joint };
        let reduced = (class == ARTICULATION).then(|| kept.and_then(|l| l.reduced.clone()).unwrap_or_default());
        let joint = match kept.map(|l| l.joint) {
            Some(joint) => {
                self.world.update_axis_joint(joint, &desc).map_err(anyhow_err)?;
                joint
            }
            None => {
                self.unlink(id);
                self.world.create_axis_joint(order[0], order[1], &desc).map_err(anyhow_err)?
            }
        };
        self.joints.insert(id, Linked { joint, ends, plan, frames, reduced });
        Ok(true)
    }

    /// The immovable body that joints without a connected one hang from.
    fn ground(&mut self) -> R<BodyHandle> {
        if let Some(h) = self.ground {
            return Ok(h);
        }
        let desc = BodyDesc { mass: Some(1.), ..Default::default() };
        let h = self.world.upsert(key(0), &desc, &[]).map_err(anyhow_err)?;
        self.ground = Some(h);
        Ok(h)
    }

    /// Force and torque of a joint on its own body in the last step.
    fn reaction(&self, id: i32) -> R<(Vec3, Vec3)> {
        let Some(l) = self.joints.get(&id) else { return Ok((Vec3::ZERO, Vec3::ZERO)) };
        let (force, torque) = self.world.joint_reaction(l.joint).map_err(anyhow_err)?;
        Ok(if l.plan.own_first { (force, torque) } else { (-force, -torque) })
    }

    /// Joints whose last step exceeded their break force or torque.
    pub(super) fn broken(&self) -> R<Vec<(i32, f32)>> {
        let mut out = Vec::new();
        for (&id, l) in &self.joints {
            let [force, torque] = l.plan.limits;
            if force.is_infinite() && torque.is_infinite() {
                continue;
            }
            let (f, t) = self.reaction(id)?;
            if f.length() > force {
                out.push((id, f.length()));
            } else if t.length() > torque {
                out.push((id, t.length()));
            }
        }
        Ok(out)
    }
}

/// `OnJointBreak`, then the component goes.
pub(super) fn release_broken(e: &Engine, vm: &mut Runtime, broken: Vec<(i32, f32)>) -> R<()> {
    for (id, force) in broken {
        let go = {
            let mut w = e.world()?;
            // A preceding callback may already have destroyed another
            // broken joint. Take this one out of the simulation index
            // before a nested Physics.Simulate can dispatch it again.
            if !w.joints.remove(&id) {
                continue;
            }
            w.owner(id)?
        };
        if let Some(sim) = lock(e)?.as_mut() {
            sim.unlink(id);
        }
        let delivered = contacts::deliver(e, vm, go, "OnJointBreak", &Value::F32(force));
        // The callback observes the component until it returns, including
        // when a script raises an exception or destroys the joint itself.
        let removed = lifecycle::destroy_now(e, vm, id);
        delivered?;
        removed?;
    }
    Ok(())
}

/// Runs `f` on the simulation holding joint or link `id`, up to date.
pub(super) fn with_joints<T>(e: &Engine, vm: &mut Runtime, f: impl FnOnce(&mut Dynamics) -> R<T>) -> R<T> {
    let mut slot = lock(e)?;
    let dt = e.clock()?.fixed_delta;
    f(prepare(&mut slot, e, vm, dt)?)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    use props::P;
    const JOINT: &str = "UnityEngine.Joint";
    props::table(vm, e, JOINT, &[
        ("axis", "m_Axis", P::Vec3([1., 0., 0.])),
        ("autoConfigureConnectedAnchor", "m_AutoConfigureConnectedAnchor", P::Bool(true)),
        ("breakForce", "m_BreakForce", P::Float(f32::INFINITY)),
        ("breakTorque", "m_BreakTorque", P::Float(f32::INFINITY)),
        ("enablePreprocessing", "m_EnablePreprocessing", P::Bool(true)),
        ("massScale", "m_MassScale", P::Float(1.)),
        ("connectedMassScale", "m_ConnectedMassScale", P::Float(1.)),
    ]);
    props::table(vm, e, "UnityEngine.SpringJoint", &[
        ("spring", "m_Spring", P::Float(10.)),
        ("damper", "m_Damper", P::Float(0.2)),
        ("tolerance", "m_Tolerance", P::Float(0.025)),
    ]);
    props::table(vm, e, "UnityEngine.CharacterJoint", &[("swingAxis", "m_SwingAxis", P::Vec3([0., 1., 0.]))]);
    props::table(vm, e, "UnityEngine.ConfigurableJoint", &[
        ("secondaryAxis", "m_SecondaryAxis", P::Vec3([0., 1., 0.])),
        ("xMotion", "m_XMotion", P::Int(2)),
        ("yMotion", "m_YMotion", P::Int(2)),
        ("zMotion", "m_ZMotion", P::Int(2)),
        ("angularXMotion", "m_AngularXMotion", P::Int(2)),
        ("angularYMotion", "m_AngularYMotion", P::Int(2)),
        ("angularZMotion", "m_AngularZMotion", P::Int(2)),
        ("targetRotation", "m_TargetRotation", P::Quat),
    ]);
    // Serialized getters cannot see an automatically generated anchor
    // until the joint frames have been established. A first read may
    // precede the first FixedUpdate, or follow a change of connected body.
    on(vm, e, JOINT, &["get_connectedAnchor_Injected", "INTERNAL_get_connectedAnchor"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let frame = props::with_fields(e, id, |f, _| connected_frame(f))?;
        let anchor = if let Other::Anchor(anchor) = frame {
            anchor
        } else if with_joints(e, vm, |sim| Ok(sim.joints.contains_key(&id)))? {
            connected_anchor(e, id)?
        } else {
            // An inactive component has no solver frame. Its anchor can
            // still be expressed in the connected transform's local space.
            let body = connected_body(e, vm, id)?;
            let local = props::with_fields(e, id, |f, _| local_anchor(f))?;
            let w = e.world()?;
            let tr = w.transform_of(w.owner(id)?)?;
            let world = w.world_matrix(tr)?.transform_point3(local);
            match body {
                Some(body) => w.world_to_local(w.transform_of(w.owner(body)?)?)?.transform_point3(world),
                None => world,
            }
        };
        e.layouts.put_vec3(vm, &a[1], anchor)?;
        Ok(None)
    });
    const HINGE_JOINT: &str = "UnityEngine.HingeJoint";
    for (name, velocity) in [("get_angle", false), ("get_velocity", true)] {
        on(vm, e, HINGE_JOINT, &[name], 0, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let value = with_joints(e, vm, |sim| {
                let Some(l) = sim.joints.get(&id) else { return Ok(0.) };
                let state = sim.world.axis_joint_state(l.joint).map_err(anyhow_err)?;
                Ok(if velocity { state.velocity[3] } else { state.position[3] })
            })?;
            Ok(Some(Value::F32(value.to_degrees())))
        });
    }
    on(vm, e, JOINT, &["GetCurrentForces"], 2, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let (force, torque) = with_joints(e, vm, |sim| sim.reaction(id))?;
        e.layouts.put_vec3(vm, &a[1], force)?;
        e.layouts.put_vec3(vm, &a[2], torque)?;
        Ok(None)
    });
    for (name, turning) in [("INTERNAL_get_currentForce", false), ("INTERNAL_get_currentTorque", true)] {
        on(vm, e, JOINT, &[name], 1, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let (force, torque) = with_joints(e, vm, |sim| sim.reaction(id))?;
            e.layouts.put_vec3(vm, &a[1], if turning { torque } else { force })?;
            Ok(None)
        });
    }
}

pub(crate) const fn is_joint(class: i32) -> bool {
    matches!(class, HINGE | FIXED | CHARACTER | SPRING | CONFIGURABLE | ARTICULATION)
}
