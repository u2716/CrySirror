// SPDX-License-Identifier: MPL-2.0
use super::*;

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_temporal_transparency_resolves_blended_diagonals() -> anyhow::Result<()> {
    let data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    let triangle = |shader: &str, rgba: [u8; 4]| -> anyhow::Result<Vec<u8>> {
        let mut geom = geometry();
        geom.materials[0].as_mut().unwrap().shader = shader.into();
        model::build(
            "diagonal",
            &data,
            &geom,
            None,
            |_| Ok(Some(Pixels {
                width: 1,
                height: 1,
                rgba: rgba.to_vec().into(),
                revision: 1,
            })),
            &mut model::ModelImages::embedded(&mut Default::default()),
        )?
        .context("missing triangle")
    };
    // Over zero red, 128/255 alpha at full red and opaque sRGB 188
    // yield the same linear colour to within 0.001. The opaque triangle
    // supplies an independent reference for the jittered coverage.
    let blend = triangle("Unlit/Transparent", [255, 0, 0, 128])?;
    let opaque = triangle("Unlit/Texture", [188, 0, 0, 255])?;
    let world = split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0;
    let render = |glb: &[u8], taa: bool, temporal: Option<bool>| {
        let mut env = json!({"temporal_aa":taa, "raster_quality":{"samples":1}});
        if let Some(enabled) = temporal {
            env["temporal_transparency"] = json!(enabled);
        }
        gpu_environment_frame(glb, world.clone(), None, &[], None, None, None, None, Some((&[], env)))
    };

    // No MSAA or spatial filter. The desktop still capture accumulates a
    // complete 16-phase Halton sequence when temporal AA is enabled.
    let old = render(&blend, true, None)?;
    let resolved = render(&blend, true, Some(true))?;
    let reference = render(&opaque, true, Some(false))?;
    assert!(reference.rgba == render(&opaque, true, Some(true))?.rgba, "opaque TAA changed");
    assert!(
        render(&blend, false, Some(false))?.rgba == render(&blend, false, Some(true))?.rgba,
        "transparency changed with temporal AA off"
    );
    for image in [&old, &resolved, &reference] {
        assert!(pixel(image, 64, 64)[0].abs_diff(188) <= 2);
        assert_eq!(pixel(image, 2, 2)[0], 0);
    }

    // Exclude the horizontal base and tip. Only the two sloping edges
    // can contribute intermediate values on these scanlines.
    let mut fractional = [0; 2];
    for y in 44..84 {
        for x in 16..112 {
            let unfiltered = pixel(&old, x, y)[0];
            assert!(unfiltered <= 2 || unfiltered.abs_diff(188) <= 2, "{x},{y}: {unfiltered}");
            let expected = pixel(&reference, x, y)[0];
            let actual = pixel(&resolved, x, y)[0];
            assert!(actual.abs_diff(expected) <= 3, "{x},{y}: red {actual}, opaque {expected}");
            if (12..=176).contains(&expected) {
                fractional[usize::from(x >= 64)] += 1;
            }
        }
    }
    assert!(fractional.iter().all(|&n| n >= 12), "edge samples {fractional:?}");
    Ok(())
}
