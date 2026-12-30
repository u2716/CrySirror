// SPDX-License-Identifier: MPL-2.0
//! Screen points and managed Vector3[] frustum corners at a given view depth.
use super::{Engine, Mat4, R, Runtime, Value, Vec3, f32_arg, host, remaining::stereo_get, view};
use crysirror_dotnet::clr::value::ObjectData;

/// Solve clip.xy = ndc.xy * clip.w with camera z fixed to -depth.
/// This leaves the clipping row free for oblique planes. A point on the
/// infinite far plane cannot be divided by w, even for a finite query.
pub(super) fn at_depth(p: Mat4, nx: f32, ny: f32, depth: f32) -> Vec3 {
    let a = p.row(0) - p.row(3) * nx;
    let b = p.row(1) - p.row(3) * ny;
    let u = a.z * depth - a.w;
    let v = b.z * depth - b.w;
    let det = a.x * b.y - a.y * b.x;
    Vec3::new((u * b.y - a.y * v) / det, (a.x * v - u * b.x) / det, -depth)
}

fn corners(projection: Mat4, [x, y, w, h]: [f32; 4], depth: f32) -> R<[Vec3; 4]> {
    let points = [(x, y), (x, y + h), (x + w, y + h), (x + w, y)].map(|(u, v)| {
        let p = at_depth(projection, 2. * u - 1., 2. * v - 1., depth);
        Vec3::new(p.x, p.y, -p.z)
    });
    if points.iter().any(|p| !p.is_finite()) {
        return Err(host("frustum has no finite corners at requested depth"));
    }
    Ok(points)
}

pub(super) fn frustum(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let id = e.world()?.id(&a[0])?;
    let rect = e.layouts.rect(vm, &a[1])?;
    let depth = f32_arg(&a[2])?;
    let projection = match a[3].as_i32()? {
        2 => view(e, id)?.projection,
        eye @ (0 | 1) => stereo_get(e, vm, id, true)?[eye as usize],
        _ => return Err(host("invalid Camera.MonoOrStereoscopicEye")),
    };
    let out = match &a[4] {
        Value::ByRef(b) => vm.read_byref(b)?,
        v => v.clone(),
    };
    let array = out.as_object()?;
    let vector = e.managed_type(vm, "UnityEngine.Vector3")?;
    let values = corners(projection, rect, depth)?
        .into_iter()
        .map(|p| e.layouts.new_vec3(vm, p))
        .collect::<R<Vec<_>>>()?;
    match vm.heap.get_mut(array)? {
        ObjectData::Array {
            element_type,
            lengths,
            lower_bounds,
            elements,
        } if *element_type == vector
            && lengths.as_slice() == [elements.len()]
            && lower_bounds.as_slice() == [0]
            && elements.len() >= 4 =>
        {
            elements.write_range(0, &values)?
        }
        _ => {
            return Err(host(
                "CalculateFrustumCorners requires at least four Vector3 elements",
            ));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::bind::camera::{View, oblique};
    use glam::Vec4;

    #[test]
    fn finite_infinite_oblique_and_orthographic_inverse_projection() -> anyhow::Result<()> {
        let mut perspective = Mat4::perspective_rh_gl(0.85, 1.6, 0.25, 128.);
        perspective.z_axis.x = 0.12;
        perspective.z_axis.y = -0.2;
        let mut infinite = perspective;
        infinite.z_axis.z = -1.;
        infinite.w_axis.z = -0.5;
        let ortho = Mat4::orthographic_rh_gl(-3., 5., -3., 2., 0.25, 128.);
        let tilted = oblique(perspective, Vec4::new(0., 0.25, -1., -1.))?;
        for projection in [perspective, infinite, tilted, ortho] {
            let scene = View {
                world_to_camera: Mat4::from_translation(Vec3::new(-1., 2., -3.)),
                projection,
                pixel: [72., 61., 620., 480.],
            };
            let pt = Vec3::new(1.75, -2.25, -2.);
            let screen = scene.world_to_screen(pt);
            assert_eq!(screen.z, 5.);
            assert!(scene.screen_to_world(screen).distance(pt) < 2e-5);
            let corners = corners(projection, [0.125, 0.25, 0.5, 0.5], 5.)?;
            let expected = [(-0.75, -0.5), (-0.75, 0.5), (0.25, 0.5), (0.25, -0.5)];
            for (p, (x, y)) in corners.into_iter().zip(expected) {
                let c = projection * Vec4::new(p.x, p.y, -p.z, 1.);
                assert!((c.x / c.w - x).abs() < 2e-6);
                assert!((c.y / c.w - y).abs() < 2e-6);
                assert_eq!(p.z, 5.);
            }
        }
        let rect = [0., 0., 1., 1.];
        assert_eq!(
            corners(perspective, rect, 4.)?,
            corners(infinite, rect, 4.)?
        );
        assert_eq!(corners(perspective, rect, 4.)?, corners(tilted, rect, 4.)?);
        assert_eq!(
            corners(ortho, rect, 4.)?[0].truncate(),
            corners(ortho, rect, 8.)?[0].truncate()
        );
        assert!(corners(Mat4::ZERO, rect, 2.).is_err());
        Ok(())
    }
}
