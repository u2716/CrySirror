// SPDX-License-Identifier: MPL-2.0
//! Unity 2019.4 Manual, class-NavMeshObstacle, "Logic for moving Nav Mesh Obstacles".
//! Only AI PreUpdate commits changes. Queries between updates see the same holes.
use super::{Engine, Obstacle, R, props};
use crate::navmesh::carve::Cut;
use glam::{Quat, Vec2, Vec3, Vec3Swizzles};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(in crate::native::bind::nav_settings) struct Settings {
    threshold: f32,
    stationary_time: f32,
    only_stationary: bool,
}

/// The caller has already filtered out inactive, disabled and prefab components.
pub(in crate::native::bind::nav_settings) fn settings(e: &Engine, id: i32) -> R<Option<Settings>> {
    if props::get_num(e, id, "m_Carve", 0.)? == 0. {
        return Ok(None);
    }
    Ok(Some(Settings {
        threshold: (props::get_num(e, id, "m_MoveThreshold", 0.1)? as f32).max(0.),
        stationary_time: (props::get_num(e, id, "m_TimeToStationary", 0.5)? as f32).max(0.),
        only_stationary: props::get_num(e, id, "m_CarveOnlyStationary", 1.)? != 0.,
    }))
}

struct Track {
    // The last carved pose or, while waiting, the last threshold crossing.
    anchor: Obstacle,
    // None means the hole is present. Otherwise count from the last motion.
    waiting: Option<f32>,
    present: bool,
}

impl Track {
    fn update(&mut self, delta: f32, pose: Obstacle, settings: Settings) -> bool {
        // Velocity is an input to local avoidance. Carving measures accumulated
        // displacement, including transforms moved directly by scripts.
        let moved = self.anchor.center.distance(pose.center) > settings.threshold;
        if moved && settings.only_stationary {
            self.anchor = pose;
            return self.waiting.replace(0.).is_none();
        }
        if let Some(time) = &mut self.waiting {
            *time += delta;
            if settings.only_stationary && *time <= settings.stationary_time {
                return false;
            }
            self.waiting = None;
        } else if !moved && self.anchor.axes == pose.axes && self.anchor.radius == pose.radius {
            return false;
        }
        // A size, shape or orientation edit also changes the silhouette,
        // even when the object's center has not moved.
        self.anchor = pose;
        true
    }
}

/// Stable component order keeps polygon splitting deterministic across captures.
#[derive(Default)]
pub(in crate::native::bind::nav_settings) struct Carvers {
    tracks: BTreeMap<i32, Track>,
}

impl Carvers {
    pub(in crate::native::bind::nav_settings) fn update(
        &mut self,
        delta: f32,
        current: Vec<(i32, Obstacle, Settings)>,
    ) -> bool {
        use std::collections::btree_map::Entry;
        let mut changed = false;
        for (id, pose, options) in current {
            match self.tracks.entry(id) {
                Entry::Vacant(slot) => {
                    // No prior movement has been observed on first activation.
                    slot.insert(Track {
                        anchor: pose,
                        waiting: None,
                        present: true,
                    });
                    changed = true;
                }
                Entry::Occupied(mut slot) => {
                    let track = slot.get_mut();
                    track.present = true;
                    changed |= track.update(delta.max(0.), pose, options);
                }
            }
        }
        self.tracks.retain(|_, track| {
            let keep = std::mem::take(&mut track.present);
            changed |= !keep && track.waiting.is_none();
            keep
        });
        changed
    }

    pub(in crate::native::bind::nav_settings) fn cuts(
        &self,
        position: Vec3,
        rotation: Quat,
        agent_radius: f32,
        agent_height: f32,
    ) -> Vec<Cut> {
        let inverse = rotation.conjugate();
        self.tracks
            .values()
            .filter(|track| track.waiting.is_none())
            .filter_map(|track| {
                let pose = &track.anchor;
                let center = inverse * (pose.center - position);
                let axes = pose.axes.map(|axis| inverse * axis);
                let half = axes.iter().map(|v| v.y.abs()).sum::<f32>() + pose.radius;
                let min_y = center.y - half - agent_height.max(0.);
                let max_y = center.y + half;
                let pad = agent_radius.max(0.) + pose.radius;
                if !min_y.is_finite() || !max_y.is_finite() || !pad.is_finite() {
                    return None;
                }
                let outline = outline(center.xz(), axes.map(|v| v.xz()), pad);
                (outline.len() >= 3).then_some(Cut {
                    outline,
                    min_y,
                    max_y,
                })
            })
            .collect()
    }
}

/// Project the transformed box (a capsule has just one nonzero half axis).
/// The agent sweeps a disk in local XZ. A circumscribed 16-gon keeps clearance
/// at least the requested radius, with <2% excess at a rounded corner.
fn outline(center: Vec2, axes: [Vec2; 3], pad: f32) -> Vec<Vec3> {
    let mut points = vec![center];
    for axis in axes {
        if axis != Vec2::ZERO {
            for i in 0..points.len() {
                let p = points[i];
                points[i] = p - axis;
                points.push(p + axis);
            }
        }
    }
    if pad > 0. {
        const N: usize = 16;
        const HALF: f32 = std::f32::consts::PI / N as f32;
        let radius = pad / HALF.cos();
        let ring: [Vec2; N] =
            std::array::from_fn(|i| Vec2::from_angle((2 * i + 1) as f32 * HALF) * radius);
        points = points
            .iter()
            .flat_map(|&p| ring.iter().map(move |&r| p + r))
            .collect();
    }
    if !points.iter().all(|p| p.is_finite()) {
        return Vec::new();
    }
    // All points are finite. Treat opposite signed zeroes as the same axis.
    points.sort_unstable_by(|a, b| (a.x, a.y).partial_cmp(&(b.x, b.y)).unwrap());
    points.dedup();
    // Two monotone chains in XZ. Discard collinear projected corners and
    // duplicates before passing edges to the polygon clipper.
    let mut hull = Vec::<Vec2>::new();
    for _ in 0..2 {
        let start = hull.len();
        for &p in &points {
            while hull.len() >= start + 2 {
                let n = hull.len();
                // Match the clipper's precision for nearly parallel edges.
                let (a, b) = (hull[n - 2].as_dvec2(), hull[n - 1].as_dvec2());
                if (b - a).perp_dot(p.as_dvec2() - b) > 0. {
                    break;
                }
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
        points.reverse();
    }
    hull.into_iter().map(|p| Vec3::new(p.x, 0., p.y)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;

    const STATIONARY: Settings = Settings {
        threshold: 0.5,
        stationary_time: 0.5,
        only_stationary: true,
    };

    fn sample(x: f32) -> Obstacle {
        Obstacle::new(Mat4::IDENTITY, Vec3::X * x, Vec3::ONE, false, Vec3::ZERO).unwrap()
    }

    fn cuts(c: &Carvers) -> Vec<Cut> {
        c.cuts(Vec3::ZERO, Quat::IDENTITY, 0., 2.)
    }

    fn bounds(cut: &Cut) -> (Vec3, Vec3) {
        let min = cut.outline.iter().copied().reduce(Vec3::min).unwrap();
        let max = cut.outline.iter().copied().reduce(Vec3::max).unwrap();
        (min, max)
    }

    #[test]
    fn stationary_carve_removes_once_restarts_timer_and_commits_settled_pose() {
        let mut c = Carvers::default();
        let at = |x| vec![(7, sample(x), STATIONARY)];
        assert!(c.update(0., at(0.)));
        assert!(!c.update(0.25, at(0.25)));
        assert!(!c.update(0.25, at(0.5)));
        assert_eq!(bounds(&cuts(&c)[0]).0.x, -1.);
        assert!(c.update(1., at(0.75)));
        assert!(cuts(&c).is_empty());
        assert!(!c.update(0.4, at(0.75)));
        assert!(!c.update(0.4, at(1.5)));
        assert!(!c.update(0.5, at(1.75)));
        assert!(!c.update(0., at(1.75)));
        assert!(cuts(&c).is_empty());
        assert!(c.update(0.01, at(1.75)));
        assert_eq!(bounds(&cuts(&c)[0]).0.x, 0.75);
        assert!(!c.update(1., at(1.75)));
        assert!(c.update(0., vec![]));
        assert!(!c.update(0., vec![]));
    }

    #[test]
    fn moving_carve_uses_last_hole_not_velocity_and_tracks_shape_and_enable_changes() {
        let mut c = Carvers::default();
        let live = Settings {
            only_stationary: false,
            ..STATIONARY
        };
        assert!(c.update(0., vec![(1, sample(0.), STATIONARY)]));
        assert!(c.update(0., vec![(1, sample(1.), STATIONARY)]));
        assert!(c.update(0., vec![(1, sample(1.), live)]));
        let mut pose = sample(1.25);
        pose.velocity = Vec3::X * 10.;
        assert!(!c.update(1., vec![(1, pose, live)]));
        assert!(c.update(0., vec![(1, sample(1.625), live)]));
        assert_eq!(bounds(&cuts(&c)[0]).0.x, 0.625);
        let mut larger = sample(1.625);
        larger.axes[0] *= 2.;
        assert!(c.update(0., vec![(1, larger, live)]));
        assert_eq!(bounds(&cuts(&c)[0]).0.x, -0.375);
        assert!(c.update(0., vec![(1, sample(3.), STATIONARY)]));
        assert!(!c.update(0., vec![]));
        assert!(c.update(0., vec![(1, sample(3.), STATIONARY)]));
    }

    #[test]
    fn capture_order_does_not_move_holes_or_reset_another_obstacles_timer() {
        let mut c = Carvers::default();
        let first = || (1, sample(-4.), STATIONARY);
        let second = |x| (2, sample(x), STATIONARY);
        assert!(c.update(0., vec![second(1.), first()]));
        let initial = cuts(&c);
        assert_eq!(initial.len(), 2);
        assert!(!c.update(0., vec![first(), second(1.)]));
        assert_eq!(cuts(&c), initial);
        assert!(c.update(0., vec![second(3.), first()]));
        assert_eq!(cuts(&c), initial[..1]);
        assert!(c.update(0.25, vec![second(3.)]));
        assert!(cuts(&c).is_empty());
        assert!(c.update(0.3, vec![second(3.)]));
        assert_eq!(bounds(&cuts(&c)[0]).0.x, 2.);
    }

    #[test]
    fn tilted_surface_projects_box_axes_and_agent_in_its_own_frame() {
        let mut c = Carvers::default();
        let origin = Vec3::new(4., 5., 6.);
        let rotation = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let pose = Obstacle::new(
            Mat4::from_rotation_translation(rotation, origin),
            Vec3::new(2., 3., 4.),
            Vec3::new(1., 0.5, 2.),
            false,
            Vec3::ZERO,
        )
        .unwrap();
        assert!(c.update(0., vec![(5, pose, STATIONARY)]));
        let cut = c.cuts(origin, rotation, 0.25, 2.).remove(0);
        let (min, max) = bounds(&cut);
        assert!(min.abs_diff_eq(Vec3::new(0.75, 0., 1.75), 1e-5));
        assert!(max.abs_diff_eq(Vec3::new(3.25, 0., 6.25), 1e-5));
        assert!((cut.min_y - 0.5).abs() < 1e-5 && (cut.max_y - 3.5).abs() < 1e-5);
        let world = cuts(&c).remove(0);
        assert!((world.max_y - 3.).abs() < 1e-5);
    }

    #[test]
    fn horizontal_capsule_expands_both_endpoints_and_has_convex_winding() {
        let mut c = Carvers::default();
        let pose = Obstacle::new(
            Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Vec3::ZERO,
            Vec3::new(0.5, 2., 0.5),
            true,
            Vec3::ZERO,
        )
        .unwrap();
        c.update(0., vec![(1, pose, STATIONARY)]);
        let cut = c.cuts(Vec3::ZERO, Quat::IDENTITY, 0.25, 1.5).remove(0);
        let (min, max) = bounds(&cut);
        assert!(max.abs_diff_eq(Vec3::new(2.25, 0., 0.75), 1e-5));
        assert!(min.abs_diff_eq(-max, 1e-5));
        assert!((cut.min_y + 2.).abs() < 1e-5 && (cut.max_y - 0.5).abs() < 1e-5);
        let n = cut.outline.len();
        for i in 0..n {
            let [a, b, c] = [i, i + 1, i + 2].map(|j| cut.outline[j % n].xz());
            assert!((b - a).perp_dot(c - b) > 0.);
        }
        assert!(outline(Vec2::ZERO, [Vec2::ZERO; 3], 0.).is_empty());
    }
}
