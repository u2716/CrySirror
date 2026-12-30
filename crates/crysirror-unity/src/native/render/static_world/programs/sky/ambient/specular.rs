// SPDX-License-Identifier: MPL-2.0
use super::*;
/// The PBR prefilter has 1024 samples around the equator. Read the closest
/// authored mip with at least that angular resolution, up to 256 per face.
/// The temporary six-face buffer is in Unity bottom-up order.
pub(crate) fn specular_source(
    e: &Engine,
    id: i32,
    linear: bool,
    scale: f32,
) -> Result<(u32, Vec<[f32; 3]>)> {
    let (cube, _) = cube_source(e, id)?;
    let side = (cube.edge as usize).min(256);
    ensure!(side > 0, "empty sky cubemap");
    let pixels = cube_pixels(e, id, srgb(e, id, linear)?, side)?;
    Ok(((side * 4) as u32, specular_pixels(&pixels, side, scale)?))
}

fn specular_pixels(pixels: &[Vec3], side: usize, scale: f32) -> Result<Vec<[f32; 3]>> {
    use std::f32::consts::{PI, TAU};
    ensure!(
        (1..=256).contains(&side) && pixels.len() == 6 * side * side,
        "invalid sky face count"
    );
    let (width, height) = (4 * side, 2 * side);
    let azimuth: Vec<_> = (0..width)
        .map(|x| (TAU * ((x as f32 + 0.5) / width as f32 - 0.5)).sin_cos())
        .collect();
    let mut out = Vec::with_capacity(width * height);
    for y in 0..height {
        let (sin, cos) = (PI * (y as f32 + 0.5) / height as f32).sin_cos();
        for &(s, c) in &azimuth {
            // Invert pbr_common.equirect_uv and undo gltf's X reflection.
            // M * R_y(-a) = R_y(a) * M, matching the SH projection.
            let direction = [-sin * c, cos, sin * s];
            let p = crysirror_dxbc::compute::sample_cube_linear(
                side as u32,
                direction,
                |face, x, y| {
                    let row = (face as usize + 1) * side - 1 - y as usize;
                    Ok(pixels[row * side + x as usize].extend(1.).to_array())
                },
            )?;
            let rgb = Vec3::from_slice(&p) * scale;
            ensure!(rgb.is_finite(), "non-finite sky radiance");
            out.push(rgb.max(Vec3::ZERO).to_array());
        }
    }
    Ok(out)
}

#[test]
fn specular_cube_matches_unity_axes_high_values_and_seams() -> Result<()> {
    let side = 16;
    let mut cube = Vec::new();
    for (index, axis) in [
        Vec3::X,
        Vec3::NEG_X,
        Vec3::Y,
        Vec3::NEG_Y,
        Vec3::Z,
        Vec3::NEG_Z,
    ]
    .into_iter()
    .enumerate()
    {
        cube.extend(std::iter::repeat_n(axis + Vec3::splat(2.), side * side));
        assert_eq!(cube.len(), (index + 1) * side * side);
    }
    let at = specular_pixels(&cube, side, 2.)?;
    for (x, y, axis) in [
        (32, 16, Vec3::NEG_X),
        (0, 16, Vec3::X),
        (16, 16, Vec3::NEG_Z),
        (48, 16, Vec3::Z),
        (5, 0, Vec3::Y),
        (57, 31, Vec3::NEG_Y),
    ] {
        assert_eq!(at[y * 64 + x], ((axis + Vec3::splat(2.)) * 2.).to_array());
    }
    assert_eq!(at[16 * 64], at[16 * 64 + 63]);
    assert!(specular_pixels(&cube[1..], side, 1.).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and GPU"]
fn desktop_gpu_hdr_sky_reflection_follows_mirrored_rotation_and_gain() -> Result<()> {
    use crate::native::render::static_world::tests as scene;
    let (model, world, bytes) = metal_triangle_and_cube()?;
    let render = |degrees: f32, gain: f32| -> Result<[u8; 4]> {
        let sky = crate::native::render::static_world::radiance::Sky {
            id: 1,
            degrees,
            gain,
            coefficients: [0.; 27],
        };
        let mut env = serde_json::json!({});
        sky.apply(&mut env, "sky.hdr", 1.);
        let img = scene::gpu_environment_frame(
            &model,
            world.clone(),
            None,
            &[],
            None,
            None,
            None,
            None,
            Some((&bytes, env)),
        )?;
        Ok(scene::pixel(&img, 64, 64))
    };
    let front = render(0., 1.)?;
    let right = render(90., 1.)?;
    let dim = render(90., 0.25)?;
    eprintln!("HDR source front={front:?} turned={right:?} dim={dim:?}");
    assert!(front[2] > 180 && front[0] < 16 && front[1] < 16);
    assert!(right[0] > 180 && right[1] < 16 && right[2] < 16);
    assert!(dim[0] > 80 && dim[0] < right[0] - 50);
    Ok(())
}

#[cfg(test)]
fn metal_triangle_and_cube() -> Result<(Vec<u8>, crysirror_scene::world::Transform, Vec<u8>)> {
    use crate::native::{
        bind::mesh,
        render::static_world::{split_transform, tests as scene},
    };
    use glam::Mat4;
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(
        &scene::serialized_triangle(),
        &|_| None,
    )?);
    data.normals = vec![-Vec3::Z; 3];
    let mut geometry = scene::geometry();
    let m = geometry.materials[0].as_mut().unwrap();
    m.shader = "Standard".into();
    m.textures.clear();
    m.colors.insert("_Color".into(), [1.; 4]);
    m.floats.insert("_Metallic".into(), 1.);
    m.floats.insert("_Glossiness".into(), 0.92);
    let model = scene::textured_triangle(&data, &geometry, None)?;
    let world = split_transform(Mat4::from_translation(Vec3::Z * 4.))
        .unwrap()
        .0;
    let side = 32;
    let cube = [
        Vec3::Y,
        Vec3::X,
        Vec3::ZERO,
        Vec3::ZERO,
        Vec3::ZERO,
        Vec3::Z,
    ]
    .into_iter()
    .flat_map(|v| std::iter::repeat_n(v, side * side))
    .collect::<Vec<_>>();
    let hdr = crysirror_asset::pbr::HdrImage {
        width: 128,
        height: 64,
        rgb: specular_pixels(&cube, side, 1.)?,
    };
    let bytes = crysirror_asset::sky::encode_hdr(&hdr)?;
    Ok((model, world, bytes))
}

#[cfg(test)]
#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and GPU"]
fn desktop_gpu_reflection_layers_capture_offset_and_weight() -> Result<()> {
    use crate::native::render::static_world::tests as scene;
    use serde_json::json;
    let (model, world, bytes) = metal_triangle_and_cube()?;
    let render = |layers: u32, offset: f32, weight: f32, sphere: bool| -> Result<[u8; 4]> {
        let mut env = json!({});
        crate::native::render::static_world::radiance::Sky {
            id: 1,
            degrees: 90.,
            gain: 1.,
            coefficients: [0.; 27],
        }
        .apply(&mut env, "sky.hdr", 1.);
        let extent = if sphere { [1., 1., 1.] } else { [5., 1., 1.] };
        let probe = json!({"id":2,"name":"local","transform":{"translation":[0,0,4]},
            "reflection_probe":{"source":"sky.hdr","extent":extent,"parallax":true,
                "influence":{"rotation":[0,0,0,1],"capture_offset":[offset,0,0],
                    "blend_positive":[0,0,0],"blend_negative":[0,0,0],
                    "rendering_mask":0x80000004u32,"weight":weight,"sphere":sphere}}});
        let img = scene::gpu_environment_frame(
            &model,
            world.clone(),
            None,
            &[probe],
            None,
            Some([1, layers]),
            None,
            None,
            Some((&bytes, env)),
        )?;
        Ok(scene::pixel(&img, 64, 64))
    };
    let local = render(4, 0., 1., false)?;
    let sky = render(1, 0., 1., false)?;
    // Positive world X offset makes the projected ray point toward
    // world -X, which is the +X (green) face in the Unity cubemap.
    let shifted = render(0x80000000, 4., 1., false)?;
    let opposite = render(0x80000000, -4., 1., false)?;
    assert!(opposite[0] > 180 && opposite[1] < 20 && opposite[2] < 20);
    let blend = render(4, 0., 0.5, true)?;
    eprintln!("probe local={local:?} sky={sky:?} shifted={shifted:?} blend={blend:?}");
    assert!(local[2] > 180 && local[0] < 20 && local[1] < 20);
    assert!(sky[0] > 180 && sky[1] < 20 && sky[2] < 20);
    assert!(shifted[1] > 180 && shifted[0] < 20 && shifted[2] < 20);
    assert!(blend[0] > 130 && blend[2] > 130 && blend[1] < 20);
    Ok(())
}
