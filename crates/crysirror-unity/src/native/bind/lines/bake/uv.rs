// SPDX-License-Identifier: MPL-2.0
use super::{Fields, R, Vec4, host, managed, props};
use glam::Vec2;

// The injected textureScale accessors carry Vector2. A type tree retains
// the x/y members, while a managed setter stores two contiguous floats.
pub(super) fn scale(f: &Fields) -> R<Option<Vec2>> {
    let Some(raw) = props::field(f, "m_Parameters.textureScale") else {
        return Ok(None);
    };
    let invalid = || host("invalid ribbon texture scale");
    let value = match raw {
        managed::Value::Struct(s) => Vec2::new(
            s.float("x").ok_or_else(invalid)? as f32,
            s.float("y").ok_or_else(invalid)? as f32,
        ),
        managed::Value::Floats(v) if v.len() == 2 => Vec2::new(v[0], v[1]),
        _ => return Err(invalid()),
    };
    value.is_finite().then_some(Some(value)).ok_or_else(invalid)
}

pub(super) fn coordinate(scale: Option<Vec2>, u: f32, v: f32) -> R<Vec4> {
    let uv = Vec2::new(u, v);
    let uv = scale.map_or(uv, |s| uv * s);
    if !uv.is_finite() {
        return Err(host("non-finite ribbon texture coordinate"));
    }
    Ok(Vec4::new(uv.x, uv.y, 0., 0.))
}

#[cfg(test)]
mod tests {
    use super::super::{Mat4, Ribbon, Vec3};
    use super::*;
    use managed::Value as Field;

    #[test]
    fn tile_uses_world_distance_once_and_keeps_vertex_output_space_independent()
    -> anyhow::Result<()> {
        let mut f = Fields::default();
        props::set_field(&mut f, "m_Parameters.textureMode", Field::Int(1));
        props::set_field(
            &mut f,
            "m_Parameters.textureScale",
            Field::Struct(Fields(vec![
                ("y".into(), Field::Float(-0.25)),
                ("x".into(), Field::Float(1.5)),
            ])),
        );
        let basis = Mat4::from_scale(Vec3::new(2., 3., 1.));
        let points = [Vec3::ZERO, Vec3::X, Vec3::new(1., 2., 0.)];
        let world = points.map(|p| basis.transform_point3(p));
        let strip = Ribbon::for_bake(&f, false, false, basis)?;
        let local = strip.mesh(points.to_vec(), Vec3::Z, Mat4::IDENTITY)?;
        let transformed = strip.mesh(points.to_vec(), Vec3::Z, basis)?;
        let trail = Ribbon::for_bake(&f, true, true, basis)?.mesh(
            world.to_vec(),
            Vec3::Z,
            basis.inverse(),
        )?;
        assert_eq!(local.uv[0], transformed.uv[0]);
        assert_eq!(local.uv[0], trail.uv[0]);
        assert_eq!(local.uv[0][2], Vec4::new(3., 0., 0., 0.));
        assert_eq!(local.uv[0][5], Vec4::new(12., -0.25, 0., 0.));
        Ok(())
    }

    #[test]
    fn signed_texture_scale_applies_after_each_segment_mode() -> anyhow::Result<()> {
        let mut f = Fields::default();
        let points = [Vec3::ZERO, Vec3::X, Vec3::X * 4.];
        props::set_field(
            &mut f,
            "m_Parameters.textureScale",
            Field::Floats(vec![-2., 0.]),
        );
        for (mode, middle, end) in [(0, -0.5, -2.), (2, -1., -2.), (3, -2., -4.)] {
            props::set_field(&mut f, "m_Parameters.textureMode", Field::Int(mode));
            let data = Ribbon::read(&f, false)?.mesh(points.to_vec(), Vec3::Z, Mat4::IDENTITY)?;
            assert_eq!(data.uv[0][3], Vec4::new(middle, 0., 0., 0.));
            assert_eq!(data.uv[0][5], Vec4::new(end, 0., 0., 0.));
        }
        for bad in [vec![2.], vec![1., f32::NAN]] {
            props::set_field(&mut f, "m_Parameters.textureScale", Field::Floats(bad));
            assert!(Ribbon::read(&f, false).is_err());
        }
        Ok(())
    }
}
