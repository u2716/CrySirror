// SPDX-License-Identifier: MPL-2.0
//! Local steering over the simultaneous crowd snapshot. A swept-disc
//! velocity obstacle in the ground plane, clipped to overlapping vertical
//! spans. Quality controls the angular search precision. This approximates
//! the native solver; the contract is priority, desired velocity and the
//! distinction between affected and explicitly velocity-controlled agents.
use super::super::obstacle;
use super::*;
use glam::Vec2;

#[derive(Clone, Copy)]
struct Body {
    id: i32,
    floor: Vec3,
    velocity: Vec3,
    radius: f32,
    height: f32,
    priority: u8,
    quality: u8,
    agent_type: i32,
}

fn flat(v: Vec3) -> Vec2 {
    Vec2::new(v.x, v.z)
}

struct Neighbour {
    offset: Vec2,
    velocity: Vec2,
    radius: f32,
}

impl Body {
    fn neighbour(&self, other: &Body, inverse: Quat) -> Option<Neighbour> {
        if other.id == self.id
            || other.agent_type != self.agent_type
            || other.priority < self.priority
        {
            return None;
        }
        let offset = inverse * (other.floor - self.floor);
        if offset.y >= self.height || -offset.y >= other.height {
            return None;
        }
        Some(Neighbour {
            offset: flat(offset),
            velocity: flat(inverse * other.velocity),
            radius: self.radius + other.radius,
        })
    }
}

impl Neighbour {
    // First inward crossing of the combined-radius circle in relative space.
    // Rationalize the near root to retain precision just before contact.
    fn contact_time(&self, velocity: Vec2) -> f32 {
        let relative = velocity - self.velocity;
        let closing = self.offset.dot(relative);
        if closing <= 0. {
            return f32::INFINITY;
        }
        let gap = self.offset.length_squared() - self.radius * self.radius;
        if gap <= 0. {
            return 0.;
        }
        let discriminant = closing * closing - gap * relative.length_squared();
        if discriminant <= 0. {
            return f32::INFINITY;
        }
        gap / (closing + discriminant.sqrt())
    }
}

#[derive(Default)]
pub(super) struct Crowd(Vec<Body>, Vec<obstacle::Obstacle>);

#[cfg(test)]
pub(in crate::native::bind::nav_settings) fn measured_body(e: &Engine, id: i32) -> R<Option<(f32, f32)>> {
    Ok(Crowd::capture(e, vec![])?.0.into_iter().find(|b| b.id == id).map(|b| (b.radius, b.height)))
}

impl Crowd {
    pub(super) fn capture(e: &Engine, obstacles: Vec<obstacle::Obstacle>) -> R<Self> {
        let mut result = Self::default();
        // Don't simulate dormant components merely because another agent
        // moved. They can still take up room on the same navmesh.
        let ids = {
            let w = e.world()?;
            let ids = w.component_ids(195);
            if ids.is_empty() || (ids.len() < 2 && obstacles.is_empty()) {
                return Ok(result);
            }
            ids.to_vec()
        };
        for id in ids {
            {
                let w = e.world()?;
                if !matches!(&w.obj(id)?.kind,crate::native::world::Kind::Component(c)
                    if c.enabled && w.active_in_hierarchy(c.go) && w.go(c.go)?.scene != crate::native::loader::ASSET_SCENE)
                {
                    continue;
                }
            }
            if unbound(e, id)? {
                continue;
            }
            let velocity = {
                let state = data(e)?;
                match state.agent_runtime.agents.get(&id) {
                    Some(s) if s.crossing.is_some() => continue,
                    Some(s) => s.requested_velocity.unwrap_or(s.velocity),
                    None => Vec3::ZERO,
                }
            };
            let floor = position(e, id)?;
            let (radius, height) = dimensions(e, id, transform(e, id)?)?;
            let agent_type = agent_type(e, id)?;
            if !floor.is_finite() || !velocity.is_finite() || !height.is_finite() || !radius.is_finite() {
                continue;
            }
            if baked::placement(e, floor, height, Some(agent_type), areas(e, id)?)?.is_none() {
                continue;
            }
            // Same conversion as UpdateAgentParameters in Unity 2019.4
            // (A0C4FB). The component stores the original integer.
            let priority =
                99u8.wrapping_sub(props::get_num(e, id, "avoidancePriority", 50.)? as i32 as u8);
            let quality = props::get_num(e, id, "m_ObstacleAvoidanceType", 4.)? as u8;
            result.0.push(Body {
                id,
                floor,
                velocity,
                radius,
                height,
                priority,
                quality,
                agent_type,
            });
        }
        result.1 = obstacles;
        Ok(result)
    }

    pub(super) fn steer(&self, id: i32, desired: Vec3, dt: f32, basis: Quat) -> Vec3 {
        if desired == Vec3::ZERO {
            return desired;
        }
        let Some(agent) = self.0.iter().find(|b| b.id == id) else {
            return desired;
        };
        if agent.quality == 0 {
            return desired;
        }
        let local = |v: Vec3| basis.conjugate() * v;
        let goal = flat(local(desired));
        let speed = goal.length();
        if !speed.is_normal() {
            return desired;
        }
        // Look ahead by at least a diameter and one integration step.
        let horizon = (2. * agent.radius / speed).max(dt).max(1.);
        let neighbours: Vec<_> = self
            .0
            .iter()
            .filter_map(|o| agent.neighbour(o, basis.conjugate()))
            .filter(|o| {
                let r = o.radius + (speed + o.velocity.length()) * horizon;
                o.offset.length_squared() <= r * r
            })
            .collect();
        let nearby: Vec<_> = self
            .1
            .iter()
            .filter_map(|object| {
                object.project(
                    agent.floor,
                    agent.height,
                    agent.radius,
                    basis,
                    speed,
                    horizon,
                )
            })
            .collect();
        let clear = |v: Vec2| {
            neighbours.iter().all(|o| o.contact_time(v) >= horizon)
                && nearby.iter().all(|o| o.clear(v, horizon))
        };
        if clear(goal) {
            return desired;
        }
        // Prefer the least deviation from the original request. Start on
        // the local right for a deterministic tie when meeting head-on.
        let right = Vec2::new(goal.y, -goal.x);
        let steps = 2usize << agent.quality.min(4);
        let mut best = Vec2::ZERO;
        let mut cost = f32::INFINITY;
        for i in 1..steps {
            let (s, c) = (std::f32::consts::FRAC_PI_2 * i as f32 / steps as f32).sin_cos();
            let candidate = goal * c;
            let offset = right * s;
            // With oncoming traffic a slower turn can remain inside
            // the velocity obstacle even if a full speed turn is clear.
            let a = candidate + offset;
            let b = candidate - offset;
            for v in [a * c, b * c, a, b] {
                let penalty = (v - goal).length_squared();
                if penalty < cost && clear(v) {
                    cost = penalty;
                    best = v;
                }
            }
            if cost <= goal.length_squared() * s * s {
                break;
            }
        }
        for i in (1..steps).rev() {
            let v = goal * (i as f32 / steps as f32);
            if (v - goal).length_squared() >= cost {
                break;
            }
            if clear(v) {
                best = v;
                break;
            }
        }
        if best == Vec2::ZERO {
            // A forward-only search can leave an initially overlapping
            // obstacle blocking every candidate forever.
            for outward in nearby.iter().filter_map(|shape| shape.escape()) {
                let v = outward * speed;
                if clear(v) {
                    best = v;
                    break;
                }
            }
        }
        basis * Vec3::new(best.x, local(desired).y, best.y)
    }

    /// The selected velocity and the actual accelerated velocity need not
    /// agree. Sweep the latter through the frame, including obstacle motion.
    pub(super) fn step(&self, id: i32, velocity: Vec3, dt: f32, basis: Quat, to: Vec3) -> Vec3 {
        let up = basis * Vec3::Y;
        let vertical = up * velocity.dot(up) * dt;
        let mut step = velocity * dt - vertical;
        if step.length_squared() > to.length_squared() {
            // Limit travel without turning an avoidance arc back into the
            // original, obstructed straight line to the next corner.
            step = step.normalize_or_zero() * to.length();
        }
        if step == Vec3::ZERO || dt <= 0. {
            return step + vertical;
        }
        let Some(body) = self.0.iter().find(|b| b.id == id && b.quality != 0) else {
            return step + vertical;
        };
        let v = flat(basis.conjugate() * step) / dt;
        let mut until = self
            .0
            .iter()
            .filter_map(|o| body.neighbour(o, basis.conjugate()))
            .map(|o| o.contact_time(v))
            .fold(dt, f32::min);
        for obstacle in &self.1 {
            let Some(shape) =
                obstacle.project(body.floor, body.height, body.radius, basis, v.length(), dt)
            else {
                continue;
            };
            if shape.clear(v, until) {
                continue;
            }
            let mut lo = 0.;
            let mut hi = until;
            for _ in 0..16 {
                let mid = (lo + hi) * 0.5;
                if shape.clear(v, mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            until = lo;
        }
        (step + vertical) * (until / dt)
    }
}

#[test]
fn steering_is_order_independent_and_respects_vertical_extent() {
    let body = Body {
        id: 1,
        floor: Vec3::NEG_X,
        velocity: Vec3::X,
        radius: 0.5,
        height: 1.8,
        priority: 49,
        quality: 4,
        agent_type: 0,
    };
    let other = Body {
        id: 2,
        floor: Vec3::X,
        velocity: -Vec3::X,
        ..body
    };
    let solve = |b: Body| Crowd(vec![body, b], vec![]).steer(1, Vec3::X, 0.02, Quat::IDENTITY);
    let a = solve(other);
    assert!(a.z.abs() > 0. && a.x > 0. && a.length() <= 1.);
    assert_eq!(
        Crowd(vec![other, body], vec![]).steer(2, Vec3::NEG_X, 0.02, Quat::IDENTITY),
        -a
    );
    let basis = Quat::from_rotation_x(1.2);
    let rotated = Crowd(vec![body, other], vec![]).steer(1, Vec3::X, 0.02, basis);
    assert!(rotated.abs_diff_eq(basis * a, 1e-5));
    for b in [
        Body {
            floor: other.floor + Vec3::Y * 2.,
            ..other
        },
        Body {
            agent_type: 1,
            ..other
        },
        Body {
            priority: 48,
            ..other
        },
        Body {
            velocity: Vec3::X,
            ..other
        },
    ] {
        assert_eq!(solve(b), Vec3::X);
    }
    for quality in 0..=4 {
        let c = Crowd(vec![Body { quality, ..body }, other], vec![]);
        let v = c.steer(1, Vec3::X, 0.02, Quat::IDENTITY);
        assert_eq!(quality == 0, v == Vec3::X);
        if quality > 0 {
            for k in 0..=100 {
                let t = k as f32 / 100.;
                assert!((body.floor + v * t).distance(other.floor - Vec3::X * t) >= 1. - 1e-5);
            }
        }
    }
}

#[test]
fn accelerated_step_sweeps_other_agents_on_the_navigation_plane() {
    let basis = Quat::from_rotation_x(1.);
    let body = Body {
        id: 1,
        floor: Vec3::ZERO,
        velocity: basis * (Vec3::Z * 5.),
        radius: 0.125,
        height: 1.,
        priority: 30,
        quality: 4,
        agent_type: 7,
    };
    let blocker = Body {
        id: 2,
        floor: basis * (Vec3::Z * 0.75),
        velocity: Vec3::ZERO,
        ..body
    };
    let step = |actor: Body, other: Body| {
        let crowd = Crowd(vec![other, actor], vec![]);
        let desired = crowd.steer(actor.id, actor.velocity, 0.25, basis);
        let actual = actor.velocity.move_towards(desired, 0.05);
        let to = basis * (Vec3::Z * 3.);
        crowd.step(actor.id, actual, 0.25, basis, to)
    };
    // Inertia would carry the entire cylinder through the neighbour.
    let limited = step(body, blocker);
    assert!((limited.distance(blocker.floor) - 0.25).abs() < 1e-5);
    assert!(limited.length() > 0.49 && limited.length() < 0.51);
    for ignored in [
        Body {
            priority: 29,
            ..blocker
        },
        Body {
            agent_type: 8,
            ..blocker
        },
        Body {
            floor: blocker.floor + basis * (Vec3::Y * 2.),
            ..blocker
        },
        Body {
            velocity: body.velocity,
            ..blocker
        },
    ] {
        assert!(step(body, ignored).abs_diff_eq(body.velocity * 0.25, 1e-5));
    }
    let disabled = Body { quality: 0, ..body };
    assert!(step(disabled, blocker).abs_diff_eq(body.velocity * 0.25, 1e-5));
}

#[test]
fn relative_sweep_allows_tangency_and_separation_from_overlap() {
    let mut other = Neighbour {
        offset: Vec2::new(2., 0.5),
        velocity: Vec2::NEG_X,
        radius: 0.5,
    };
    assert!(other.contact_time(Vec2::X).is_infinite());
    other.offset.y = 0.;
    assert_eq!(other.contact_time(Vec2::X), 0.75);
    other.offset.x = 0.25;
    assert_eq!(other.contact_time(Vec2::X), 0.);
    assert!(other.contact_time(Vec2::NEG_X * 2.).is_infinite());
}

#[test]
fn swept_step_keeps_avoidance_heading_and_blocks_inertial_tunneling() {
    let make = |radius: f32, z: f32, obstacle_radius: f32| {
        let body = Body {
            id: 1,
            floor: Vec3::ZERO,
            velocity: Vec3::ZERO,
            radius,
            height: 1.8,
            priority: 49,
            quality: 4,
            agent_type: 0,
        };
        let shape = obstacle::Obstacle::new(
            glam::Mat4::IDENTITY,
            Vec3::new(0., 1., z),
            Vec3::new(obstacle_radius, 1., obstacle_radius),
            true,
            Vec3::ZERO,
        )
        .unwrap();
        Crowd(vec![body], vec![shape])
    };
    let q = Quat::IDENTITY;
    let forward = Vec3::Z * 3.5;
    let crowd = make(0.1, 0.8, 0.15);
    let steer = crowd.steer(1, forward, 0.5, q);
    let step = crowd.step(1, steer, 0.5, q, Vec3::Z * 1.3);
    assert!(
        step.z > 0. && step.x.abs() > 0.1 && step.length() <= 1.30001,
        "{step}"
    );
    let center = Vec3::Z * 0.8;
    let approach = step * (center.dot(step) / step.length_squared()).clamp(0., 1.);
    assert!(approach.distance(center) >= 0.25 - 1e-5);

    let crowd = make(0.05, 0.13, 0.05);
    let inertia = forward.move_towards(crowd.steer(1, forward, 0.1, q), 0.8);
    assert!(inertia.z * 0.1 > 0.23);
    let step = crowd.step(1, inertia, 0.1, q, Vec3::Z * 3.);
    assert!(
        step.z > 0. && step.z < 0.04 && step.distance(Vec3::Z * 0.13) >= 0.1 - 1e-6,
        "{step}"
    );

    let crowd = make(0.2, 0.2, 0.2);
    let outward = crowd.steer(1, forward, 0.02, q);
    assert!(outward.z < 0., "initial overlap: {outward}");
    assert!(crowd.step(1, outward, 0.02, q, Vec3::Z * 3.).z < 0.);
}
