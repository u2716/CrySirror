// SPDX-License-Identifier: MPL-2.0
use super::*;

const VISIBILITY: [u8; 8] = [255, 191, 64, 0, 0, 64, 191, 255];

fn receiver(ao: Option<u8>, u: f32) -> Result<Vec<u8>> {
    receiver_with_missing(ao, u, None)
}

fn receiver_with_missing(ao: Option<u8>, u: f32, missing: Option<i32>) -> Result<Vec<u8>> {
    build_receiver(ao, u, missing, &mut model::ModelImages::embedded(&mut Default::default()))
}

fn build_receiver(
    ao: Option<u8>, u: f32, missing: Option<i32>, images: &mut model::ModelImages<'_>,
) -> Result<Vec<u8>> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.normals = vec![-Vec3::Z; 3];
    data.uv[0] = vec![Vec4::new(0.25, 0.5, 0., 0.); 3];
    data.uv[1] = vec![Vec4::new(u, 0.5, 0., 0.); 3];
    let mut g = geometry();
    let m = g.materials[0].as_mut().unwrap();
    m.shader = "HDRP/Lit".into();
    m.floats.insert("_Smoothness".into(), 0.);
    m.floats.insert("_AlphaCutoffEnable".into(), 1.);
    if ao.is_some() {
        m.textures.insert("_MaskMap".into(), atlas::Receiver::texture(24));
    }
    g.atlas = Some(atlas::Receiver {
        color: 22,
        direction: Some(23),
        shadowmask: Some(25),
        st: [2., 1., 0., 0.],
    });
    model::build(
        "masked receiver", &data, &g, None,
        |id| {
            if Some(id) == missing { return Ok(None); }
            let rgba = match id {
                21 => vec![255; 4],
                // Independent 1x1 lightmap. Its zero alpha is not coverage.
                22 => vec![0, 0, 128, 0],
                23 => vec![128; 4],
                // Only UV0 selects the authored AO on the first texel.
                24 => vec![0, ao.unwrap(), 0, 0, 0, 0, 0, 0],
                25 => VISIBILITY.to_vec(),
                _ => unreachable!(),
            };
            Ok(Some(Pixels {
                width: (rgba.len() / 4) as u32, height: 1, revision: 1, rgba: rgba.into(),
            }))
        },
        images,
    )?.context("missing masked receiver")
}

#[test]
fn static_shadowmask_publish_failure_propagates() -> Result<()> {
    let mask = crysirror_image::encode_png_quick(&crysirror_image::ImageSurface {
        width: 2, height: 1, rgba: VISIBILITY.to_vec(),
    })?;
    let mut serial = 0;
    let mut images = model::ModelImages {
        engine: None, encoded: &mut Default::default(), revision: None,
        publish: Some(model::Publication {
            uris: &mut Default::default(), leases: &mut Vec::new(),
            register: &mut |bytes| {
                if bytes == mask.as_slice() { anyhow::bail!("shadow mask upload failed"); }
                serial += 1;
                Ok(format!("images/{serial}.png"))
            },
        }),
    };
    let err = build_receiver(Some(97), 0.5, None, &mut images).unwrap_err();
    assert!(format!("{err:#}").contains("shadow mask upload failed"));
    Ok(())
}

#[test]
fn static_shadowmask_missing_pixels_preserve_geometry_and_required_maps() -> Result<()> {
    let glb = receiver_with_missing(Some(97), 0.5, Some(25))?;
    let model = crysirror_asset::pbr::load_pbr(&glb, |_| unreachable!())?;
    let m = &model.materials[model.meshes[0][0].material];
    assert_eq!(m.occlusion_texture, m.metallic_roughness_texture);
    assert_eq!(model.images[m.occlusion_texture.unwrap()].levels[0][0], 97);
    assert!(m.specular_texture.is_some() && m.opacity_texture.is_some());
    assert!(receiver_with_missing(Some(97), 0.5, Some(22)).is_err());
    Ok(())
}

#[test]
fn static_shadowmask_retains_linear_rgba_and_directional_surface_slots() -> Result<()> {
    for ao in [None, Some(97)] {
        let glb = receiver(ao, 0.5)?;
        let model = crysirror_asset::pbr::load_pbr(&glb, |_| unreachable!())?;
        let prim = &model.meshes[0][0];
        let m = &model.materials[prim.material];
        let visibility = &model.images[m.occlusion_texture.unwrap()];
        assert!(!visibility.srgb);
        assert_eq!(visibility.levels[0][..], VISIBILITY);
        assert_eq!(model.images[m.opacity_texture.unwrap()].levels[0][..], [0, 0, 128, 0]);
        let direction = &model.images[m.specular_texture.unwrap()];
        assert!(!direction.srgb);
        assert_eq!(direction.levels[0][..], [127, 128, 128, 128]);
        if let Some(ao) = ao {
            let packed = &model.images[m.metallic_roughness_texture.unwrap()];
            assert!(!packed.srgb);
            assert_eq!(packed.levels[0][..4], [ao, 255, 0, 255]);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_static_shadowmask_selects_sun_and_point_independently_of_surface_ao() -> Result<()> {
    let world = split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0;
    // Red sun, green point and blue baked radiance. Disable specular
    // environment lighting so all three linear ratios are independent.
    let render = |ao, u, channels: Option<[u8; 2]>| -> Result<[u8; 4]> {
        let sun = json!({"direction":[0,0,1], "color":[1,0,0], "intensity":1, "shadows":false,
            "shadowmask_channel":channels.map(|v| v[0])});
        let point = json!({"id":2,"name":"point","light":{
            "shape":{"kind":"point"}, "color":[0,1,0], "range":20, "intensity":16, "shadows":false,
            "response":{"shadowmask_channel":channels.map(|v| v[1])}
        }});
        let frame = gpu_environment_frame(
            &receiver(ao, u)?, world.clone(), None, &[point], Some([[0.; 3]; 9]), None,
            None, Some(sun), Some((&[], json!({"intensity":0}))),
        )?;
        Ok(pixel(&frame, 64, 64))
    };
    let lit = render(None, 0.5, None)?;
    assert!(lit[..3].iter().all(|&v| (90..240).contains(&v)), "{lit:?}");
    // ST maps U=0.5 to 1.0, clamped to the last mask texel. Using UV0,
    // omitting ST, repeating, or clamping to the 1x1 radiance gives a mix.
    let edge = render(None, 0.5, Some([0, 3]))?;
    assert!(edge[0] <= 2 && edge[1..] == lit[1..], "edge={edge:?} lit={lit:?}");
    let packed = render(Some(255), 0.5, Some([1, 2]))?;
    let dark = render(Some(0), 0.5, Some([1, 2]))?;
    assert!(dark[..2] == packed[..2] && dark[2] <= 2, "dark={dark:?} packed={packed:?}");
    // At U=0.25 the mask footprint straddles both texels exactly.
    let middle = render(Some(255), 0.25, Some([0, 3]))?;
    let linear = |v: u8| project_color(f32::from(v) / 255., true);
    for (pixel, expected) in [(packed, [64. / 255., 191. / 255., 1.]), (middle, [0.5, 0.5, 1.])] {
        for c in 0..3 {
            let ratio = linear(pixel[c]) / linear(lit[c]);
            assert!((ratio - expected[c]).abs() < 0.03, "channel {c}: {ratio}, {pixel:?} vs {lit:?}");
        }
    }
    Ok(())
}
