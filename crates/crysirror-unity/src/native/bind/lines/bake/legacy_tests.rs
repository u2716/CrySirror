// SPDX-License-Identifier: MPL-2.0
use super::*;
use managed::Value as Field;

#[test]
fn line_endpoint_writes_replace_the_packed_colors_and_widths_used_for_baking() -> anyhow::Result<()>
{
    let mut f = Fields::default();
    legacy::widths(&mut f, 4., 3.);
    legacy::colors(&mut f, [-1., 0.25, 0.5, 1.5], [1.; 4]);
    assert_eq!(
        props::field(&f, "m_Parameters.m_StartColor.rgba"),
        Some(&Field::Int(0xff7f3f00))
    );
    legacy::widths(&mut f, 3., 1.);
    legacy::colors(&mut f, [1., 0., 0., 0.], [0., 1., 0., 1.]);
    let p = f.fields("m_Parameters").unwrap();
    assert_eq!(p.float("startWidth"), Some(3.));
    assert_eq!(p.float("endWidth"), Some(1.));
    assert_eq!(p.fields("m_StartColor").unwrap().int("rgba"), Some(0xff));
    assert_eq!(
        p.fields("m_EndColor").unwrap().int("rgba"),
        Some(0xff00ff00)
    );
    assert!(p.get("widthCurve").is_none());
    assert!(p.get("colorGradient").is_none());
    let strip = Ribbon::read(&f, false)?;
    let data = strip.mesh(
        vec![Vec3::ZERO, Vec3::X, 4. * Vec3::X],
        Vec3::Z,
        Mat4::IDENTITY,
    )?;
    assert_eq!(data.colors[2], [0.75, 0.25, 0., 0.25]);
    assert_eq!(data.positions[2].distance(data.positions[3]), 2.5);
    Ok(())
}

#[test]
fn fixed_trail_gradient_interpolates_each_rgba_interval_along_the_strip() -> anyhow::Result<()> {
    let mut colors = Fields::default();
    for (i, rgba) in [
        0xff0000ff_i64,
        0x0000ff00,
        0xffff0000,
        0xff00ffff,
        0xffff00ff,
    ]
    .into_iter()
    .enumerate()
    {
        let key = Field::Struct(Fields(vec![("rgba".into(), Field::Int(rgba))]));
        colors.0.push((format!("m_Color[{i}]"), key));
    }
    let mut trail = Fields(vec![("m_Colors".into(), Field::Struct(colors))]);
    let strip = Ribbon::read(&trail, true)?;
    let points = [0., 1., 2., 4., 6., 8.].map(|x| x * Vec3::X);
    let data = strip.mesh(points.to_vec(), Vec3::Z, Mat4::IDENTITY)?;
    assert_eq!(data.colors[0], [1., 0., 0., 1.]);
    assert_eq!(data.colors[2], [0.5, 0.5, 0., 0.5]);
    assert_eq!(data.colors[4], [0., 1., 0., 0.]);
    assert_eq!(data.colors[6], [0., 0., 1., 1.]);
    assert_eq!(data.colors[8], [1., 1., 0., 1.]);
    assert_eq!(data.colors[10], [1., 0., 1., 1.]);
    props::set_field(&mut trail, "m_Colors.m_Color[2]", Field::Int(1));
    assert!(Ribbon::read(&trail, true).is_err());
    Ok(())
}
