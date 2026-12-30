use super::*;
use crysirror_scene::components::{LightResponse, LightShape, LightSpec};

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_local_contact_shadows_are_per_light_without_sun() -> anyhow::Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.positions = vec![
        Vec3::new(-1., -1., 0.),
        Vec3::new(-1., 1., 0.),
        Vec3::new(1., 1., 0.),
        Vec3::new(1., -1., 0.),
    ];
    data.normals = vec![-Vec3::Z; 4];
    data.submeshes[0].indices = vec![0, 1, 2, 0, 2, 3];
    data.recalculate_bounds();
    let mut geom = geometry();
    let mat = geom.materials[0].as_mut().unwrap();
    mat.shader = "Standard".into();
    mat.textures.clear();
    mat.floats.insert("_Metallic".into(), 0.);
    let glb = textured_triangle(&data, &geom, None)?;
    let world = split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0;
    // The blocker contributes camera depth, but its object layer is excluded
    // by both receiver masks. Neither light casts a shadow map.
    let blocker = json!({
        "id":2, "name":"blocker", "geometry":{"kind":"scene","asset":"triangle.glb"},
        "light_layers":[2,1], "transform":{"translation":[0.,0.,3.8],"scale":[0.13,0.7,1.]}
    });
    for shape in [
        LightShape::Point,
        LightShape::Spot { inner_degrees: 22., outer_degrees: 36. },
    ] {
        // Coincident red and green emitters share exactly the same occluder.
        // Red never opts in, so shadowing their combined output would fail.
        let lamp = |id: u32, color, contact_shadows, rendering_mask: u32| {
            let light = LightSpec {
                shape,
                color,
                intensity: 30.,
                range: 20.,
                shadows: false,
                response: LightResponse {
                    receiver_object_mask: Some(1),
                    specular: false,
                    contact_shadows,
                    ..Default::default()
                },
                ..Default::default()
            };
            json!({
                "id":id, "name":format!("local-{id}"), "light":light,
                "light_layers":[3,rendering_mask],
                "transform":{"translation":[3.,0.,2.],"rotation_degrees":[0.,120.,0.]}
            })
        };
        let render = |enabled, opacity: f32, mask, samples: u32, taa: bool| {
            let lights = [
                blocker.clone(),
                lamp(3, [1., 0., 0.], false, 1),
                lamp(4, [0., 1., 0.], enabled, mask),
            ];
            let env = json!({
                "intensity":0., "raster_quality":{"samples":1}, "temporal_aa":taa,
                "contact_shadows":{
                    "directional":false, "length":0.5, "opacity":opacity,
                    "distance_scale_factor":0.25, "max_distance":20., "min_distance":0.,
                    "fade_distance":1., "fade_in_distance":0.1, "ray_bias":0.05,
                    "thickness_scale":1., "sample_count":samples
                }
            });
            gpu_environment_frame(&glb, world.clone(), None, &lights, Some([[0.; 3]; 9]),
                Some([1, 1]), None, None, Some((&[], env)))
        };
        let bare = render(false, 1., 1, 32, false)?;
        let shadow = render(true, 1., 1, 32, false)?;
        let clear = render(true, 0., 1, 32, false)?;
        let masked = render(true, 1., 2, 32, false)?;
        assert!(bare.rgba == clear.rgba, "{shape:?}: zero opacity changed the frame");

        // Light x=3 at z=2 through x=0 at z=3.8 hits the wall at x=-1/3.
        // With the +Z camera and 1 radian FOV this projects to pixel x≈74.
        let mut darkened = 0;
        for y in 54..74 {
            let center = pixel(&bare, 64, y);
            assert!(center[0] < 8 && center[1] < 8, "{shape:?}: object mask at row {y}");
            for x in 71..77 {
                let lit = pixel(&bare, x, y);
                let hit = pixel(&shadow, x, y);
                assert!(lit[0] > 90 && lit[1] > 90, "{shape:?}: dim receiver at {x},{y}: {lit:?}");
                assert_eq!(hit[0], lit[0], "{shape:?}: red light shadowed at {x},{y}");
                darkened += usize::from(lit[1].saturating_sub(hit[1]) > 32);
                for control in [127 - x, x + 11] {
                    let reference = pixel(&bare, control, y);
                    assert!(reference[1] > 90, "{shape:?}: missing control at {control},{y}");
                    assert_eq!(pixel(&shadow, control, y), reference,
                        "{shape:?}: unexpected shadow at {control},{y}");
                    let excluded = pixel(&masked, control, y);
                    assert_eq!(excluded[0], reference[0], "{shape:?}: red layer lost");
                    assert!(excluded[1] < 8, "{shape:?}: green layer leaked at {control},{y}");
                }
            }
        }
        assert!(darkened >= 60, "{shape:?}: only {darkened}/120 projected samples darkened");

        // Exercise grouped samples and a trailing single tap under projection
        // jitter. Compare with the same temporal resolve and no contact mask.
        let control = render(false, 1., 1, 12, true)?;
        for taps in [12, 13] {
            let projected = render(true, 1., 1, taps, true)?;
            let mut hits = 0;
            for y in 54..74 {
                for x in 71..77 {
                    let lit = pixel(&control, x, y);
                    let hit = pixel(&projected, x, y);
                    hits += usize::from(lit[1].saturating_sub(hit[1]) > 32);
                }
                assert_eq!(pixel(&control, 52, y), pixel(&projected, 52, y));
            }
            assert!(hits >= 60, "{shape:?}: {taps} taps with TAA only shadowed {hits}/120");
        }
    }
    Ok(())
}
