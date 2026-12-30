// SPDX-License-Identifier: MPL-2.0
//! An AnimationLayerMixerPlayable takes a snapshot when the layer is
//! configured. The same playable may later drive different Animator roots.
use super::{Engine, R, Stream, host, props};
use crate::{
    animator::crc32,
    managed::{Fields, Value as Field},
};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug)]
pub(crate) struct AvatarMask {
    // AvatarMaskBodyPart in declaration order. The IK flags are independent
    // of the leg and arm muscles.
    pub(super) parts: [bool; 13],
    paths: HashMap<u32, f32>,
}

impl AvatarMask {
    pub(crate) fn capture(e: &Engine, id: i32) -> R<Arc<Self>> {
        if e.world()?.obj(id)?.class != 319 {
            return Err(host("expected an AvatarMask asset"));
        }
        props::with_fields(e, id, |fields, _| Self::from_fields(fields).map(Arc::new))?
    }

    // A Timeline track has clip bindings before it has a live output stream.
    // Resolve generic paths by the same CRCs as the stream mask, and body
    // curves by their muscle, even though all muscles have path zero.
    pub(in crate::native::bind::animation) fn binding_weight(
        &self,
        binding: &crate::animator::Binding,
    ) -> f32 {
        if let Some(lane) = super::super::human_pose::lifetime2017::human_lane(binding) {
            let part = lane
                .checked_sub(7)
                .and_then(crate::humanoid::bone_from_muscle)
                .map_or(0, body_part);
            return f32::from(u8::from(self.parts[part]));
        }
        if self.paths.is_empty() {
            1.
        } else {
            self.paths.get(&binding.path).copied().unwrap_or(0.)
        }
    }

    pub(in crate::native::bind::animation) fn from_fields(fields: &Fields) -> R<Self> {
        let mut parts = [true; 13];
        let raw = fields
            .array("m_Mask")
            .ok_or_else(|| host("missing AvatarMask body parts"))?;
        for (dst, src) in parts.iter_mut().zip(raw) {
            *dst = match src {
                Field::Int(v) => *v != 0,
                Field::Bool(v) => *v,
                _ => return Err(host("invalid AvatarMask body part")),
            };
        }
        let mut paths = HashMap::new();
        for element in fields.array("m_Elements").unwrap_or_default() {
            let Field::Struct(f) = element else {
                return Err(host("invalid AvatarMask element"));
            };
            let name = f
                .string("m_Path")
                .ok_or_else(|| host("missing AvatarMask path"))?;
            let weight = f
                .float("m_Weight")
                .filter(|f| f.is_finite())
                .ok_or_else(|| host("invalid AvatarMask weight"))?;
            paths.insert(crc32(name), weight.clamp(0., 1.) as f32);
        }
        Ok(Self { parts, paths })
    }
}

#[derive(Default)]
pub(super) struct Weights {
    paths: HashMap<i32, f32>,
    bones: HashMap<i32, usize>,
    restricted: bool,
    parts: Option<[bool; 13]>,
}

fn body_part(role: usize) -> usize {
    match role {
        0 | 7..=9 => 1,
        10 | 11 | 22..=24 => 2,
        1 | 3 | 5 | 20 => 3,
        2 | 4 | 6 | 21 => 4,
        12 | 14 | 16 | 18 => 5,
        13 | 15 | 17 | 19 => 6,
        25..=39 => 7,
        40..=54 => 8,
        _ => 0,
    }
}

impl Weights {
    pub(super) fn resolve(e: &Engine, out: &Stream, mask: Option<&Arc<AvatarMask>>) -> R<Self> {
        let Some(mask) = mask else {
            return Ok(Self::default());
        };
        let mut row = Self {
            parts: Some(mask.parts),
            restricted: !mask.paths.is_empty(),
            ..Default::default()
        };
        if row.restricted {
            let mut root = super::super::slots::Root::open(e, out.root)?;
            for (&path, &weight) in &mask.paths {
                if let Some(go) = root.target(path)? {
                    row.paths.insert(go, weight);
                }
            }
        }
        if out.human.is_some() {
            for (go, role) in
                super::super::human_pose::lifetime2017::mask_roles(e, out.animator, out.root)?
            {
                row.bones.insert(go, body_part(role));
            }
        }
        Ok(row)
    }

    pub(super) fn part(&self, i: usize) -> bool {
        self.parts.is_none_or(|parts| parts[i])
    }
    pub(super) fn muscle(&self, m: usize) -> bool {
        crate::humanoid::bone_from_muscle(m).is_some_and(|role| self.part(body_part(role)))
    }
    pub(super) fn path(&self, go: i32) -> f32 {
        if !self.restricted {
            1.
        } else {
            self.paths.get(&go).copied().unwrap_or(0.)
        }
    }
    pub(super) fn transform(&self, go: i32) -> f32 {
        match self.bones.get(&go) {
            Some(&part) => f32::from(u8::from(self.part(part))),
            None => self.path(go),
        }
    }
    pub(super) fn root(&self, out: &Stream) -> f32 {
        if out.human.is_some() {
            f32::from(u8::from(self.part(0)))
        } else {
            self.path(out.root)
        }
    }
    pub(super) fn unrestricted(&self) -> bool {
        self.parts.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_are_independent_and_left_arm_does_not_include_fingers() -> anyhow::Result<()> {
        let mut parts = vec![Field::Int(0); 13];
        parts[5] = Field::Int(1);
        let mut f = Fields(vec![
            ("m_Mask".into(), Field::Array(parts)),
            (
                "m_Elements".into(),
                Field::Array(vec![Field::Struct(Fields(vec![
                    ("m_Path".into(), Field::String("Arm/Hand".into())),
                    ("m_Weight".into(), Field::Float(1.)),
                ]))]),
            ),
        ]);
        let mask = AvatarMask::from_fields(&f)?;
        f.0.clear();
        assert_eq!(mask.paths[&crc32("Arm/Hand")], 1.);
        let mut b = crate::animator::Binding {
            path: crc32("Arm/Hand"),
            class_id: 4,
            attribute: 1,
            custom: 0,
            script: crate::PPtr::default(),
            pptr: false,
            curves: 3,
        };
        assert_eq!(mask.binding_weight(&b), 1.);
        b.path = crc32("Arm");
        assert_eq!(mask.binding_weight(&b), 0.);
        b.path = 0;
        b.class_id = 95;
        b.curves = 1;
        b.custom = 8;
        b.attribute = 7;
        assert_eq!(mask.binding_weight(&b), 0.);
        for m in 0..crate::humanoid::MUSCLES {
            b.attribute = 42 + m as u32;
            let role = crate::humanoid::bone_from_muscle(m).unwrap();
            assert_eq!(
                mask.binding_weight(&b),
                f32::from(u8::from(body_part(role) == 5))
            );
        }
        let row = Weights {
            parts: Some(mask.parts),
            ..Default::default()
        };
        assert!(!row.part(0));
        assert!(!row.part(11));
        for m in 0..crate::humanoid::MUSCLES {
            assert_eq!(row.muscle(m), (37..46).contains(&m), "muscle {m}");
        }
        Ok(())
    }
    #[test]
    fn upper_body_layer_preserves_lower_body_root_and_feet() -> anyhow::Result<()> {
        use super::super::{Human, layer_into_masked};
        use crate::native::{bind::animation::human_pose::lifetime2017::HumanoidPose, session};
        use glam::{Quat, Vec3};
        let e = session::empty_engine("2022.3.62f3", [16, 16]);
        let make = |v: f32| Stream {
            velocity: Vec3::Y * v,
            foot_delta: [Vec3::X * v, Vec3::Z * v],
            human: Some(Box::new(Human {
                pose: Some(HumanoidPose {
                    position: Vec3::Z * v,
                    rotation: Quat::from_rotation_y(v),
                    scale: 1.,
                    muscles: [v; crate::humanoid::MUSCLES],
                }),
                ..Default::default()
            })),
            ..Default::default()
        };
        let mut parts = [false; 13];
        parts[5] = true;
        let upper = Weights {
            parts: Some(parts),
            ..Default::default()
        };
        let mut result = make(0.);
        layer_into_masked(
            &e,
            &mut result,
            &[(make(0.25), 1., false), (make(0.75), 0.5, false)],
            &[Weights::default(), upper],
        )?;
        assert_eq!(result.velocity, Vec3::Y * 0.25);
        assert_eq!(result.foot_delta, [Vec3::X * 0.25, Vec3::Z * 0.25]);
        let pose = result.human.unwrap().pose.unwrap();
        assert_eq!(pose.position, Vec3::Z * 0.25);
        assert_eq!(pose.rotation, Quat::from_rotation_y(0.25));
        assert_eq!(pose.muscles[37], 0.5);
        assert_eq!(pose.muscles[21], 0.25);
        assert_eq!(pose.muscles[46], 0.25);
        Ok(())
    }

    #[test]
    fn rotation_only_and_zero_weight_inputs_do_not_claim_translation() -> anyhow::Result<()> {
        use super::super::{Trs, blend_into, layer_into, mix_channels};
        use crate::native::session;
        use glam::{Quat, Vec3};
        let e = session::empty_engine("2019.4.9f1", [16, 16]);
        let base = Trs {
            position: Vec3::X * 12.,
            rotation: Quat::IDENTITY,
            scale: Vec3::splat(2.),
            mask: 1,
        };
        let rotation = Trs {
            position: Vec3::Y * 80.,
            rotation: Quat::from_rotation_z(0.8),
            scale: Vec3::ONE,
            mask: 2,
        };
        let mut lower = Stream::default();
        lower.trs.insert(42, base);
        let mut upper = Stream::default();
        upper.trs.insert(42, rotation);
        let mut ignored = Stream::default();
        ignored.trs.insert(
            42,
            Trs {
                mask: 7,
                ..rotation
            },
        );
        ignored.props.insert((10, 4, 5), 7.);
        for layered in [true, false] {
            let mut result = lower.clone();
            if layered {
                layer_into(
                    &e,
                    &mut result,
                    &[(upper.clone(), 1., false), (ignored.clone(), 0., false)],
                )?;
            } else {
                blend_into(
                    &e,
                    &mut result,
                    &[(upper.clone(), 1.), (ignored.clone(), 0.)],
                    true,
                )?;
            }
            let v = result.trs[&42];
            assert_eq!(v.position, base.position);
            assert_eq!(v.scale, base.scale);
            assert_eq!(v.mask, 3);
            assert!(v.rotation.dot(rotation.rotation).abs() > 0.99999);
            assert!(result.props.is_empty());
        }
        let added = mix_channels(base, rotation, Some(base), 0.5);
        assert_eq!(added.position, base.position);
        assert_eq!(added.scale, base.scale);
        assert_eq!(added.mask, 3);
        Ok(())
    }
}
