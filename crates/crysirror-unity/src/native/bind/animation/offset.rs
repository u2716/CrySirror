// SPDX-License-Identifier: MPL-2.0
//! Generic Transform curves at the Animator root. A Timeline offset is a
//! rigid parent frame: first express the clip relative to its initial
//! root, then compose the clip and track frames, in that order. MotionT/Q
//! trajectories and humanoid body channels are separate from these curves.
use super::{Clip, R, host, props};
use crate::animator::Binding;
use crate::managed::Fields;
use crate::native::world::unit_rotation;
use glam::{Quat, Vec3};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Frame {
    pub position: Vec3,
    pub rotation: Quat,
}

impl Frame {
    pub fn new(position: Vec3, rotation: Quat) -> Self {
        Self {
            position,
            rotation: unit_rotation(rotation),
        }
    }
    pub fn compose(self, local: Self) -> Self {
        Self::new(
            self.position + self.rotation * local.position,
            self.rotation * local.rotation,
        )
    }
    pub fn inverse(self) -> Self {
        let r = self.rotation.conjugate();
        Self {
            position: r * -self.position,
            rotation: r,
        }
    }
    pub fn read(fields: &Fields, position: &str, euler: &str, rotation: &str) -> R<Self> {
        let get = |key: &str, n: usize| -> R<Option<Vec<f32>>> {
            let Some(raw) = fields.get(key) else {
                return Ok(None);
            };
            let v = props::floats(Some(raw), n)
                .filter(|v| v.len() >= n && v[..n].iter().all(|x| x.is_finite()))
                .ok_or_else(|| host(format!("invalid Timeline offset {key}")))?;
            Ok(Some(v))
        };
        let p = get(position, 3)?.map_or(Vec3::ZERO, |v| Vec3::from_slice(&v));
        let q = if let Some(v) = get(euler, 3)? {
            Quat::from_euler(
                glam::EulerRot::YXZ,
                v[1].to_radians(),
                v[0].to_radians(),
                v[2].to_radians(),
            )
        } else {
            get(rotation, 4)?.map_or(Quat::IDENTITY, |v| Quat::from_slice(&v))
        };
        Ok(Self::new(p, q))
    }

    pub fn root_curve(b: &Binding) -> bool {
        b.path == 0
            && b.class_id == 4
            && !b.pptr
            && matches!((b.attribute, b.curves), (1, 3) | (2, 4))
    }

    pub fn start(clip: &Clip) -> Self {
        if !clip.bindings.iter().any(Self::root_curve) {
            return Self::default();
        }
        let samples = clip.sample(0.);
        let mut base = Self::default();
        let mut lane = 0;
        for b in &clip.bindings {
            if Self::root_curve(b)
                && let Some(curve) = samples.get(lane..lane + b.curves)
            {
                if b.attribute == 1 {
                    base.position = Vec3::from_slice(curve)
                } else {
                    base.rotation = unit_rotation(Quat::from_slice(curve))
                }
            }
            lane += b.curves;
        }
        base
    }

    pub fn apply(self, clip: &Clip, samples: &mut [f32]) {
        if self == Self::default() {
            return;
        }
        let mut lane = 0;
        for b in &clip.bindings {
            if Self::root_curve(b)
                && let Some(curve) = samples.get_mut(lane..lane + b.curves)
            {
                if b.attribute == 1 {
                    let p = self.position + self.rotation * Vec3::from_slice(curve);
                    curve.copy_from_slice(&p.to_array());
                } else {
                    let q = unit_rotation(self.rotation * Quat::from_slice(curve));
                    curve.copy_from_slice(&q.to_array());
                }
            }
            lane += b.curves;
        }
    }
}
