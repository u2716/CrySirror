// SPDX-License-Identifier: MPL-2.0
//! A FrictionJoint2D or TargetJoint2D has a single force cap on the
//! planar vector. Independent X/Y motor caps would permit sqrt(2) times
//! the specified force on a diagonal. Solve the two rows together.
use super::*;
use glam::Mat2;

pub(super) const FRICTION: i32 = 256;
pub(super) const TARGET: i32 = 257;
pub(super) const RELATIVE: i32 = 254;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Load {
    Friction { force: f32, torque: f32 },
    Target { hz: f32, ratio: f32, force: f32 },
    Relative { angle: Option<f32>, correction: f32, force: f32, torque: f32 },
}

struct End {
    handle: BodyHandle,
    p: Vec2,
    arm: Vec2,
    velocity: Vec2,
    omega: f32,
    angle: f32,
    inv_mass: Vec2,
    inv_i: f32,
    kg: f32,
}

fn inverse(v: f32) -> f32 {
    if v > 0. { v.recip() } else { 0. }
}

impl End {
    fn at(world: &PhysicsWorld, body: Option<&Body2>, handle: BodyHandle, anchor: Vec2) -> R<Self> {
        let state = world.state(handle).map_err(anyhow_err)?;
        let p = (state.pose.translation + state.pose.rotation * anchor.extend(0.)).truncate();
        let arm = p - world.center_of_mass(handle).map_err(anyhow_err)?.truncate();
        let mut end = Self {
            handle, p, arm, velocity: state.linear_velocity.truncate(), omega: state.angular_velocity.z,
            angle: angle_of(state.pose.rotation), inv_mass: Vec2::ZERO, inv_i: 0., kg: 0.,
        };
        if let Some(b) = body.filter(|b| b.desc.kind == BodyKind::Dynamic) {
            let m = world.local_mass(handle).map_err(anyhow_err)?;
            end.kg = m.mass;
            for i in 0..2 {
                if !b.desc.locked_translation[i] { end.inv_mass[i] = inverse(m.mass); }
            }
            if !b.desc.locked_rotation[2] {
                let axis = m.inertia_rotation.inverse() * Vec3::Z;
                end.inv_i = (axis * axis).dot(Vec3::from_array(m.inertia.to_array().map(inverse)));
            }
        }
        Ok(end)
    }

    fn matrix(&self) -> Mat2 {
        let t = self.arm.perp();
        Mat2::from_diagonal(self.inv_mass) + Mat2::from_cols(t * t.x, t * t.y) * self.inv_i
    }

    fn apply(&self, world: &mut PhysicsWorld, j: Vec2, spin: f32) -> R<()> {
        if self.kg <= 0. { return Ok(()); }
        if j != Vec2::ZERO { world.impulse(self.handle, j.extend(0.), Some(self.p.extend(0.))).map_err(anyhow_err)?; }
        if spin != 0. { world.torque(self.handle, Vec3::Z * spin, true).map_err(anyhow_err)?; }
        Ok(())
    }
}

// A locked axis can make K singular. On its one-dimensional image use
// the reciprocal of the non-zero eigenvalue and project out the nullspace.
fn solve(k: Mat2, rhs: Vec2, cap: f32) -> Vec2 {
    if cap <= 0. { return Vec2::ZERO; }
    let trace = k.x_axis.x + k.y_axis.y;
    if trace <= 0. { return Vec2::ZERO; }
    let j = if k.determinant() > f32::EPSILON * trace * trace {
        k.inverse() * rhs
    } else {
        k * rhs / (trace * trace)
    };
    j.clamp_length_max(cap)
}

impl Load {
    fn impulse(self, a: &End, b: &End, reference: f32, dt: f32) -> (Vec2, f32) {
        let mut turn = 0.;
        let (force, torque, bias, softness) = match self {
            Self::Friction { force, torque } => (force, torque, Vec2::ZERO, 0.),
            Self::Relative { angle, correction, force, torque } => {
                // A Box2D motor joint corrects a fraction of the position
                // error per step, separately from its velocity damping.
                let rate = correction / dt;
                let error = b.angle + angle.unwrap_or(reference) - a.angle;
                turn = error.sin().atan2(error.cos()) * rate;
                (force, torque, (b.p - a.p) * rate, 0.)
            }
            Self::Target { hz, ratio, force } => {
                if a.kg <= 0. { return (Vec2::ZERO, 0.); }
                // Implicit point spring (Box2D b2MouseJoint). At zero Hz
                // Unity requests the rigid limit with the same force cap.
                let omega = std::f32::consts::TAU * hz;
                let stiffness = a.kg * omega * omega;
                let damping = 2. * a.kg * ratio * omega;
                let gamma = inverse(dt * (damping + dt * stiffness));
                let beta = if hz == 0. { dt.recip() } else { dt * stiffness * gamma };
                (force, 0., (b.p - a.p) * beta, gamma)
            }
        };
        // As in b2FrictionJoint, solve the angular row first, then use
        // the resulting anchor velocities for the capped linear impulse.
        let spin = ((b.omega - a.omega + turn) * inverse(a.inv_i + b.inv_i)).clamp(-dt * torque, dt * torque);
        let va = a.velocity + a.arm.perp() * (a.omega + spin * a.inv_i);
        let vb = b.velocity + b.arm.perp() * (b.omega - spin * b.inv_i);
        let k = a.matrix() + b.matrix() + Mat2::from_diagonal(Vec2::splat(softness));
        (solve(k, vb - va + bias, force * dt), spin)
    }
}

pub(in super::super) fn apply_loads(s: &mut Sim, dt: f32) -> R<()> {
    for link in s.fixed_joints.values_mut() {
        let Plan::Load(load) = link.plan else { continue };
        let [a, b] = link.ends;
        let [own, other] = link.owners;
        let a = End::at(&s.world, own.and_then(|k| s.bodies.get(&k)), a, link.anchors.local * link.anchors.scale)?;
        let b = End::at(&s.world, other.and_then(|k| s.bodies.get(&k)), b, link.connected * link.anchors.other_scale)?;
        let (j, spin) = load.impulse(&a, &b, angle_of(link.relative), dt);
        a.apply(&mut s.world, j, spin)?;
        b.apply(&mut s.world, -j, -spin)?;
        link.reaction = (j / dt, spin / dt);
    }
    Ok(())
}

#[test]
fn physics2d_friction_joint_vector_cap_and_locked_axis() {
    let impulse = solve(Mat2::IDENTITY, Vec2::new(-3., -4.), 0.5);
    assert!(impulse.distance(Vec2::new(-0.3, -0.4)) < 1e-6);
    assert_eq!(solve(Mat2::from_diagonal(Vec2::Y), Vec2::ONE, 2.), Vec2::Y);
    assert_eq!(solve(Mat2::ZERO, Vec2::ONE, 2.), Vec2::ZERO);
    assert_eq!(solve(Mat2::IDENTITY, Vec2::ONE, 0.), Vec2::ZERO);
}
