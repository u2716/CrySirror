// SPDX-License-Identifier: MPL-2.0
//! Built-in ReflectionProbe boxes are axis-aligned in world space.
//! The offset follows the transform. Box dimensions are authored in world
//! units, independent of the scale of the object and its parents.
use crate::{
    managed::Fields,
    native::{R, host},
};
use glam::{Mat4, Vec3};

pub(crate) fn bounds(fields: &Fields, transform: Mat4) -> R<(Vec3, Vec3)> {
    let vector = |name: &str, absent| -> R<Vec3> {
        if fields.get(name).is_none() {
            return Ok(absent);
        }
        let xyz = fields
            .components(name)
            .and_then(|v| <[f32; 3]>::try_from(v).ok())
            .ok_or_else(|| host(format!("invalid ReflectionProbe {name}")))?;
        Ok(Vec3::from_array(xyz))
    };
    let center = transform.transform_point3(vector("m_BoxOffset", Vec3::ZERO)?);
    let extent = vector("m_BoxSize", Vec3::splat(10.))?.abs() * 0.5;
    if !center.is_finite() || !extent.is_finite() {
        return Err(host("non-finite ReflectionProbe bounds"));
    }
    Ok((center, extent))
}

pub(crate) fn intensity(fields: &Fields) -> f32 {
    fields
        .float("m_IntensityMultiplier")
        .or_else(|| fields.float("m_Intensity"))
        .unwrap_or(1.)
        .max(0.) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::Value as Field;

    #[test]
    fn transformed_offset_does_not_rescale_box_or_select_stale_intensity() -> anyhow::Result<()> {
        let f = Fields(vec![
            ("m_BoxOffset".into(), Field::Floats(vec![1., 2., 3.])),
            ("m_BoxSize".into(), Field::Floats(vec![4., 6., 8.])),
            ("m_Intensity".into(), Field::Float(0.25)),
            ("m_IntensityMultiplier".into(), Field::Float(3.5)),
        ]);
        let transform = Mat4::from_scale_rotation_translation(
            Vec3::new(2., -3., 4.),
            glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Vec3::new(8., 10., 12.),
        );
        let (center, extent) = bounds(&f, transform)?;
        assert!(center.distance(Vec3::new(14., 12., 24.)) < 1e-5);
        assert_eq!(extent, Vec3::new(2., 3., 4.));
        assert_eq!(intensity(&f), 3.5);
        Ok(())
    }

    #[test]
    fn broken_vectors_cannot_be_indexed_or_published() {
        for v in [vec![1., 2.], vec![1., f32::NAN, 3.]] {
            let f = Fields(vec![("m_BoxSize".into(), Field::Floats(v))]);
            assert!(bounds(&f, Mat4::IDENTITY).is_err());
        }
    }
}
