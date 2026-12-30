// SPDX-License-Identifier: MPL-2.0
//! Per-face caster selection for the built-in, rigid shadow vertex program.
use glam::{Mat4, Vec3};

pub(super) struct Policy {
    pub cull: bool,
    pub log: bool,
}
pub(super) fn policy() -> &'static Policy {
    static CONFIG: std::sync::OnceLock<Policy> = std::sync::OnceLock::new();
    CONFIG.get_or_init(|| Policy {
        cull: std::env::var_os("CRYSIRROR_PROFILE_UNCULLED_LOCAL").is_none(),
        log: std::env::var_os("CRYSIRROR_LOCAL_SHADOW_REPORT").is_some(),
    })
}

#[derive(Default, Debug)]
pub(super) struct Stats {
    draws: u32,
    indirect_or_lod: u32,
    triangles: u64,
    rejected_draws: u32,
    rejected_triangles: u64,
}

impl Stats {
    pub fn record(&mut self, rejected: bool, indices: Option<u32>) {
        if rejected {
            self.rejected_draws += 1;
            self.rejected_triangles += u64::from(indices.unwrap_or_default() / 3);
        } else {
            self.draws += 1;
            if let Some(n) = indices {
                self.triangles += u64::from(n / 3)
            } else {
                self.indirect_or_lod += 1
            }
        }
    }
}

/// Clip in homogeneous space before division. Even for a light inside the
/// box, rejecting a whole box requires one plane excluding every point.
/// Bound the rounding guard using *both* matrix products before cancellation.
pub(super) fn visible(light: Mat4, model: Mat4, (lo, hi): (Vec3, Vec3)) -> bool {
    if !lo.is_finite() || !hi.is_finite() || !lo.cmple(hi).all() {
        return true;
    }
    let maximum = lo.abs().max(hi.abs()).extend(1.);
    let world_bound = model.abs() * maximum;
    let bound = light.abs() * world_bound;
    if !bound.is_finite() {
        return true;
    }
    let margin = bound.max_element().max(1.) * 1e-5;
    let clip = light * model;
    let mid = (lo + hi) * 0.5;
    let half = (hi - lo) * 0.5;
    if !clip.is_finite() || !mid.is_finite() || !half.is_finite() {
        return true;
    }
    let w = clip.row(3);
    let x = clip.row(0);
    let y = clip.row(1);
    let z = clip.row(2);
    for plane in [w + x, w - x, w + y, w - y, z, w - z] {
        let far = plane.dot(mid.extend(1.)) + plane.truncate().abs().dot(half);
        if far.is_finite() && far < -margin {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_shadow_faces_keep_crossings_and_reject_only_disjoint_casters() {
        let proj = Mat4::perspective_rh(std::f32::consts::FRAC_PI_2, 1., 0.1, 10.);
        let b = (Vec3::splat(-0.5), Vec3::splat(0.5));
        let test = |x, y, z| visible(proj, Mat4::from_translation(Vec3::new(x, y, z)), b);
        assert!(test(0., 0., -5.));
        assert!(test(0., 0., 0.));
        assert!(test(6., 0., -5.));
        assert!(!test(6.1, 0., -5.));
        assert!(!test(0., -6.1, -5.));
        assert!(!test(0., 0., 1.));
        assert!(!test(0., 0., -12.));
        assert!(visible(proj, Mat4::IDENTITY, (Vec3::NAN, b.1)));
        assert!(visible(
            proj,
            Mat4::IDENTITY,
            (Vec3::splat(-20.), Vec3::splat(20.))
        ));
    }

    #[test]
    fn local_shadow_never_drops_an_inside_corner_on_rotated_mirrored_bounds() {
        let b = (Vec3::new(-2., -1., -0.8), Vec3::new(1., 2., 3.));
        let light = Mat4::perspective_rh(1.1, 1.3, 0.01, 40.)
            * Mat4::look_at_rh(Vec3::new(1., 2., -3.), Vec3::ZERO, Vec3::Y);
        let mut tested = 0;
        for i in -100..100 {
            let k = i as f32 * 0.1;
            let m = Mat4::from_scale_rotation_translation(
                Vec3::new(-1., 0.2, 2.),
                glam::Quat::from_rotation_y(k),
                Vec3::new(k, k * 0.3, 2.),
            );
            for x in [b.0.x, b.1.x] {
                for y in [b.0.y, b.1.y] {
                    for z in [b.0.z, b.1.z] {
                        let q = light * (m * Vec3::new(x, y, z).extend(1.));
                        if q.x.abs() <= q.w && q.y.abs() <= q.w && q.z >= 0. && q.z <= q.w {
                            tested += 1;
                            assert!(visible(light, m, b));
                        }
                    }
                }
            }
        }
        assert!(tested > 0);
    }
}
