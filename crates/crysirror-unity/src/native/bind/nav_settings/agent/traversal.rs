// SPDX-License-Identifier: MPL-2.0
//! NavMeshAgent's progress along an off-mesh connection. A script may move
//! the agent while suspended, independently of automatic traversal progress.
use super::{AgentState, Vec3, baked::Crossing};

#[derive(Clone, Copy, Default)]
pub(super) struct Motion {
    origin: Vec3,
    travel: f32,
}

// A18E02..A18EA4 considers both the scaled radius and the previous
// velocity sample. Check the full distance, including vertical separation.
pub(super) fn can_enter(offset: Vec3, radius: f32, velocity: Vec3, delta: f32) -> bool {
    let d2 = offset.length_squared();
    d2 < (2.25 * radius).powi(2) || d2 < velocity.length_squared() * (delta * delta)
}

pub(super) enum Step {
    Moving { point: Vec3, velocity: Vec3 },
    Landing(Vec3),
}

impl AgentState {
    pub(super) fn enter(&mut self, at: Vec3, link: Crossing) {
        self.crossing = Some(link);
        self.corner = link.exit_corner;
        self.motion = Motion {
            origin: at,
            travel: 0.,
        };
    }
}

impl Motion {
    // A1904C..A190EA records agent, entry and exit points separately.
    // A19880..A19B29 advances twice the speed per second but publishes
    // a unit direction scaled by speed for both velocity samples.
    pub(super) fn advance(&mut self, link: Crossing, radius: f32, speed: f32, delta: f32) -> Step {
        let span = link.start.distance(link.end);
        let approach = (0.15 * span).min(2.25 * radius);
        self.travel += (speed + speed) * delta;
        let (from, to, fraction) = if self.travel < approach {
            (self.origin, link.start, self.travel / approach)
        } else {
            let remaining = span - approach;
            let fraction = if remaining == 0. {
                1.
            } else {
                (self.travel - approach) / remaining
            };
            (link.start, link.end, fraction)
        };
        let point = from.lerp(to, fraction);
        if self.travel >= span {
            // The surplus is projected onto the connected landing surface.
            Step::Landing(point)
        } else {
            Step::Moving {
                point,
                velocity: (to - from).normalize_or_zero() * speed,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entrance_uses_strict_3d_distance_or_one_velocity_step() {
        assert!(can_enter(Vec3::Y, 0.5, Vec3::ZERO, 0.1));
        assert!(!can_enter(Vec3::Y * 1.125, 0.5, Vec3::ZERO, 0.1));
        assert!(can_enter(Vec3::Y * 1.125, 0.5, Vec3::X * 12., 0.1));
    }

    #[test]
    fn approach_and_crossing_have_separate_directions_and_preserve_residual_motion() {
        let mut state = AgentState::default();
        let link = Crossing {
            handle: 2,
            start: Vec3::ZERO,
            end: Vec3::Y * 10.,
            exit_corner: 3,
        };
        state.enter(-Vec3::X, link);
        assert_eq!(state.corner, 3);
        // Radius selects the 1.125 m cap on the approach segment.
        let Step::Moving { point, velocity } = state.motion.advance(link, 0.5, 1., 0.28125) else {
            panic!()
        };
        assert_eq!(point, -Vec3::X * 0.5);
        assert_eq!(velocity, Vec3::X);
        let Step::Moving { point, velocity } = state.motion.advance(link, 0.5, 1., 0.28125) else {
            panic!()
        };
        assert_eq!(point, Vec3::ZERO);
        assert_eq!(velocity, Vec3::Y);
        let Step::Landing(target) = state.motion.advance(link, 0.5, 1., 4.5) else {
            panic!()
        };
        assert!(target.y > link.end.y);
    }

    #[test]
    fn short_links_use_a_fraction_of_the_span_and_degenerate_links_finish() {
        let mut state = AgentState::default();
        let link = Crossing {
            handle: 3,
            start: Vec3::ZERO,
            end: Vec3::X,
            exit_corner: 1,
        };
        state.enter(-Vec3::Y, link);
        let Step::Moving { point, .. } = state.motion.advance(link, 0.5, 1., 0.0375) else {
            panic!()
        };
        assert!((point.y + 0.5).abs() < 1e-5);
        let Step::Moving { point: paused, .. } = state.motion.advance(link, 0.5, 0., 1.) else {
            panic!()
        };
        assert_eq!(paused, point);
        let link = Crossing {
            end: link.start,
            ..link
        };
        state.enter(Vec3::ZERO, link);
        let Step::Landing(target) = state.motion.advance(link, 0.5, 0., 0.1) else {
            panic!()
        };
        assert_eq!(target, Vec3::ZERO);
    }
}
