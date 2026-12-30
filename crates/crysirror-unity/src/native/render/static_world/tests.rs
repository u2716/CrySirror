// SPDX-License-Identifier: MPL-2.0
mod contact_local;
use super::*;
use crate::managed::{Fields, Value as Field};
use crate::native::gfx::Pixels;
use crate::world6::TexEnv;
use glam::{Quat, Vec4};

mod temporal_transparency;
mod candidate_order;
mod atlas_shadowmask;
mod pose_updates;

#[test]
fn typed_animation_batch_roundtrips_node_morph_and_reset() {
    use crysirror_scene::{ServiceBatch, WorldCommand, components::NodePose};
    use std::sync::Arc;

    let mut state = AnimationState::default();
    state.nodes.insert("骨".into(), NodePose {
        translation: Some([0.12345678, -1.1, 0.00002341]),
        rotation: Some([0., 0., 0., 1.]),
        scale: Some([1., 0.95, 1.2]),
    });
    state.morphs.insert("blink".into(), 0.12345678);
    state.opacity = Some(0.37);
    state.validate().unwrap();
    let snapshot = Arc::new(state);
    let mut batch = WorldBatch::default();
    batch.set_animation(29, Some(snapshot.clone()));
    batch.set_animation(29, None);
    let encoded = batch.encode().unwrap();
    assert_eq!(encoded.len(), 1);
    let commands: ServiceBatch = serde_json::from_slice(&encoded[0]).unwrap();
    let [WorldCommand::SetAnimation { id: 29, animation: Some(pose) },
         WorldCommand::SetAnimation { id: 29, animation: None }] = commands.world.as_slice()
    else { panic!("animation update and reset must remain ordered") };
    assert_eq!(pose, snapshot.as_ref());
}

fn fields(rows: &[(&str, Field)]) -> Fields {
    Fields(
        rows.iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
}
pub(super) fn serialized_triangle() -> Fields {
    let pos = [[-1f32, -1., 0.], [0., 1., 0.], [1., -1., 0.]];
    let bytes: Vec<_> = pos
        .into_iter()
        .flatten()
        .flat_map(f32::to_le_bytes)
        .collect();
    let channel = Field::Struct(fields(&[("dimension", Field::Int(3))]));
    let vd = Field::Struct(fields(&[
        ("m_VertexCount", Field::Int(3)),
        ("m_DataSize", Field::Bytes(bytes)),
        ("m_Channels", Field::Array(vec![channel])),
    ]));
    fields(&[
        ("m_VertexData", vd),
        ("m_IndexBuffer", Field::Bytes(vec![0, 0, 1, 0, 2, 0])),
        (
            "m_SubMeshes",
            Field::Array(vec![Field::Struct(fields(&[(
                "indexCount",
                Field::Int(3),
            )]))]),
        ),
    ])
}
pub(super) fn geometry() -> Geometry {
    let mut m = UnityMaterial {
        shader: "Unlit/Texture".into(),
        ..Default::default()
    };
    m.textures.insert(
        "_MainTex".into(),
        TexEnv {
            texture: crate::PPtr {
                file_id: 0,
                path_id: 21,
            },
            scale: [1.; 2],
            offset: [0.; 2],
        },
    );
    Geometry {
        mesh: 14,
        level: 0,
        atlas: None,
        revision: 1,
        batch: None,
        materials: vec![Some(m)],
        textures: vec![(21, Some(5))],
        residual: Mat4::IDENTITY,
        flip_winding: false,
        rig: None,
    }
}

#[test]
fn static_tangent_preserves_authored_basis_and_falls_back_when_incomplete() -> Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.normals = vec![Vec3::NEG_Z; 3];
    data.uv[0] = data.positions.iter().map(|p| p.extend(0.)).collect();
    let read = |data: &crate::native::gfx::MeshData| -> Result<Vec<[f32; 4]>> {
        let bytes = textured_triangle(data, &geometry(), None)?;
        let model = crysirror_asset::pbr::load_pbr(&bytes, |_| unreachable!())?;
        Ok(model.meshes[0][0].vertices.iter().map(|v| v.tangent).collect())
    };
    let fallback = read(&data)?;
    assert_eq!(fallback, [[-1., 0., 0., -1.]; 3]);
    data.tangents = vec![Vec3::Y.extend(1.), Vec3::Y.extend(-1.), Vec3::NEG_X.extend(1.)];
    assert_eq!(read(&data)?, [[0., 1., 0., 1.], [0., 1., 0., -1.], [1., 0., 0., 1.]]);
    for invalid in [Vec4::ZERO, Vec3::X.extend(0.), Vec3::ZERO.extend(1.)] {
        data.tangents[1] = invalid;
        assert_eq!(read(&data)?, fallback);
    }
    data.tangents.truncate(1);
    assert_eq!(read(&data)?, fallback);
    Ok(())
}

#[test]
fn tangent_normal_follows_unity_uv_axes_after_glb_conversion() -> Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.normals = vec![-Vec3::Z; 3];
    let mut geom = geometry();
    let mat = geom.materials[0].as_mut().unwrap();
    mat.shader = "Standard".into();
    let map = mat.textures.remove("_MainTex").unwrap();
    mat.textures.insert("_BumpMap".into(), map);
    // +U runs right in Unity and mirrors to world -X. +V runs upward
    // in Unity. Also test a mirrored UV island with the opposite sign.
    for flip in [false, true] {
        data.uv[0] = data.positions.iter().map(|p| {
            Vec4::new(p.x * 0.5 + 0.5, if flip { -p.y } else { p.y } * 0.5 + 0.5, 0., 0.)
        }).collect();
        for (rgba, expected) in [
            ([255u8, 128, 0, 255], -Vec3::X),
            ([128, 255, 0, 255], if flip { -Vec3::Y } else { Vec3::Y }),
            ([255, 128, 0, 128], -Vec3::Z),
        ] {
            let glb = model::build("basis", &data, &geom, None, |_| Ok(Some(Pixels {
                revision: 1, width: 1, height: 1, rgba: rgba.to_vec().into(),
            })), &mut model::ModelImages::embedded(&mut Default::default()))?.unwrap();
            let model = crysirror_asset::pbr::load_pbr(&glb, |_| unreachable!())?;
            let prim = &model.meshes[0][0];
            let slot = model.materials[prim.material].normal_texture.unwrap();
            let tex = &model.images[slot].levels[0];
            let local = Vec3::new(tex[0] as f32, tex[1] as f32, tex[2] as f32) / 127.5 - Vec3::ONE;
            for vertex in &prim.vertices {
                let n = Vec3::from_array(vertex.normal);
                let t = Vec3::from_slice(&vertex.tangent[..3]);
                let b = n.cross(t) * vertex.tangent[3];
                let world = (t * local.x + b * local.y + n * local.z).normalize();
                assert!(world.dot(expected) > 0.9999, "{flip}: {world:?} vs {expected:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn serialized_mesh_uses_its_material_and_lands_in_the_unity_camera() {
    let decoded = crate::unity6::mesh(&serialized_triangle(), &|_| None).unwrap();
    let data = mesh::from_mesh6(&decoded);
    let rgba = [240, 28, 64, 255];
    let glb = model::build("triangle", &data, &geometry(), None, |id| {
        assert_eq!(id, 21);
        Ok(Some(Pixels {
            revision: 5,
            width: 1,
            height: 1,
            rgba: rgba.to_vec().into(),
        }))
    }, &mut model::ModelImages::embedded(&mut Default::default()))
    .unwrap()
    .unwrap();
    let model = crysirror_asset::pbr::load_pbr(&glb, |_| unreachable!()).unwrap();
    let p = &model.meshes[0][0];
    assert_eq!(p.indices, [0, 2, 1]);
    let material = &model.materials[p.material];
    assert!(material.unlit);
    assert_eq!(
        model.images[material.base_color_texture.unwrap()].levels[0],
        rgba
    );
    let unity =
        Mat4::from_rotation_translation(Quat::from_rotation_z(0.3), Vec3::new(1.5, 0.5, 6.));
    let (entity, residual, flip_winding) = split_transform(unity).unwrap();
    assert!(!flip_winding);
    assert_eq!(residual, Mat4::IDENTITY);
    let v = camera::View {
        world_to_camera: Mat4::from_scale(Vec3::new(1., 1., -1.)),
        projection: Mat4::perspective_rh_gl(1., 2., 0.2, 50.),
        pixel: [0., 0., 400., 200.],
    };
    let c = camera_data(&v).unwrap();
    let world_view = Mat4::look_at_rh(c.eye.into(), c.target.into(), c.up.into());
    for (source, vertex) in data.positions.iter().zip(&p.vertices) {
        let clip = c.projection(2.)
            * world_view
            * entity.matrix()
            * Vec3::from_array(vertex.position).extend(1.);
        assert!(clip.z > 0. && clip.z < clip.w);
        let seen = Vec2::new((1. + clip.x / clip.w) * 200., (1. + clip.y / clip.w) * 100.);
        let expected = v
            .world_to_screen(unity.transform_point3(*source))
            .truncate();
        assert!(seen.abs_diff_eq(expected, 1e-4), "{seen} != {expected}");
    }
}

#[test]
fn sheared_parent_chain_and_layer_masks_are_preserved() {
    let matrix = Mat4::from_scale(Vec3::new(2., 1., 1.)) * Mat4::from_rotation_z(0.5);
    let (entity, residual, flip_winding) = split_transform(matrix).unwrap();
    assert!(!flip_winding);
    let p = Vec3::new(1., 2., 3.);
    let mapped = entity
        .matrix()
        .transform_point3(x_mirror(residual.transform_point3(p)).into());
    assert!(mapped.abs_diff_eq(x_mirror(matrix.transform_point3(p)).into(), 1e-5));
    assert!(layer_matches(1 << 31, 31));
    assert!(!layer_matches(1 << 31, 0));
    assert!(!layer_matches(u32::MAX, -1));
}

#[test]
fn orthographic_camera_preserves_extents_and_rejects_oblique_projection() {
    let mut v = camera::View {
        world_to_camera: Mat4::IDENTITY,
        projection: Mat4::orthographic_rh_gl(-4., 8., -3., 5., 0.5, 250.),
        pixel: [0., 0., 320., 240.],
    };
    let c = camera_data(&v).unwrap();
    assert!(
        Vec4::from_array(c.orthographic.unwrap()).abs_diff_eq(Vec4::new(-4., 8., 5., -3.), 1e-5)
    );
    assert!((c.near - 0.5).abs() < 1e-4 && (c.far - 250.).abs() < 1e-3);
    v.projection.x_axis.z = 0.2;
    assert!(camera_data(&v).is_none());
}

#[test]
fn quad_topology_static_mesh_preserves_base_shared_corners_and_winding() -> anyhow::Result<()> {
    use crate::native::gfx::{MeshData, SubMesh};
    let mut data = MeshData {
        positions: vec![
            Vec3::splat(99.),
            Vec3::new(-1., -1., 0.), Vec3::new(-1., 1., 0.),
            Vec3::Y, -Vec3::Y,
            Vec3::new(1., 1., 0.), Vec3::new(1., -1., 0.),
        ],
        submeshes: vec![SubMesh {
            topology: 2, base_vertex: 1, indices: vec![0, 1, 2, 3, 3, 2, 4, 5],
        }],
        ..Default::default()
    };
    let sub = &data.submeshes[0];
    assert_eq!(sub.triangles().unwrap().collect::<Vec<_>>(),
        [[0, 1, 2], [2, 3, 0], [3, 2, 4], [4, 5, 3]]);
    assert_eq!(sub.triangles_in(&sub.indices[4..]).unwrap().collect::<Vec<_>>(),
        [[3, 2, 4], [4, 5, 3]]);
    let mut g = geometry();
    for (flip, expected) in [
        (false, [0, 2, 1, 2, 0, 3, 3, 4, 2, 4, 3, 5]),
        (true, [0, 1, 2, 2, 3, 0, 3, 2, 4, 4, 5, 3]),
    ] {
        g.flip_winding = flip;
        let glb = textured_triangle(&data, &g, None)?;
        let model = crysirror_asset::pbr::load_pbr(&glb, |_| unreachable!())?;
        let p = &model.meshes[0][0];
        assert_eq!(p.indices, expected);
        assert_eq!(p.vertices.len(), 6);
        for (v, point) in p.vertices.iter().zip(&data.positions[1..]) {
            assert_eq!(v.position, [-point.x, point.y, point.z]);
        }
    }
    assert_eq!(data.submeshes[0].indices, [0, 1, 2, 3, 3, 2, 4, 5]);
    data.submeshes[0].indices[7] = u32::MAX;
    assert!(textured_triangle(&data, &g, None).is_err());
    data.submeshes[0].indices.pop();
    assert!(data.submeshes[0].triangles().is_none());
    assert!(textured_triangle(&data, &g, None).is_err());
    for topology in [1, 3, 4, 5] {
        data.submeshes[0] = SubMesh { topology, base_vertex: 1, indices: vec![0, 1, 2, 3, 4, 5] };
        assert!(data.submeshes[0].triangles().is_none());
        assert!(textured_triangle(&data, &g, None).is_err());
    }
    Ok(())
}

#[test]
fn static_batch_range_and_absent_materials_do_not_publish_other_geometry() {
    let d = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None).unwrap());
    let mut g = geometry();
    g.materials = vec![Some(UnityMaterial {
        shader: "Standard".into(),
        ..Default::default()
    })];
    g.batch = Some((1, 1));
    assert!(model::build("bad-range", &d, &g, None, |_| unreachable!(), &mut model::ModelImages::embedded(&mut Default::default())).is_err());
    g.batch = Some((0, 1));
    g.materials.clear();
    assert!(
        model::build("empty", &d, &g, None, |_| unreachable!(), &mut model::ModelImages::embedded(&mut Default::default()))
            .unwrap()
            .is_none()
    );
}

pub(super) fn textured_triangle(
    data: &crate::native::gfx::MeshData,
    g: &Geometry,
    pose: Option<&AnimationState>,
) -> anyhow::Result<Vec<u8>> {
    model::build("triangle", data, g, pose, |_| {
        Ok(Some(Pixels {
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255].into(),
            revision: 1,
        }))
    }, &mut model::ModelImages::embedded(&mut Default::default()))?
    .context("triangle mesh was not emitted")
}

/// Use the player's real WorldView compositor and an isolated data directory.
pub(super) fn gpu_frame(
    glb: &[u8],
    transform: Transform,
    animation: Option<&AnimationState>,
) -> anyhow::Result<crysirror_image::ImageSurface> {
    gpu_lit_frame(glb, transform, animation, &[], None, None, None)
}

pub(super) fn gpu_lit_frame(
    glb: &[u8],
    transform: Transform,
    animation: Option<&AnimationState>,
    lights: &[Value],
    probe: Option<[[f32; 3]; 9]>,
    layers: Option<[u32;2]>,
    local_probe: Option<[[f32; 3]; 9]>,
) -> anyhow::Result<crysirror_image::ImageSurface> {
    gpu_sun_frame(glb, transform, animation, lights, probe, layers, local_probe, None)
}

pub(super) fn gpu_sun_frame(
    glb: &[u8],
    transform: Transform,
    animation: Option<&AnimationState>,
    lights: &[Value],
    probe: Option<[[f32; 3]; 9]>,
    layers: Option<[u32;2]>,
    local_probe: Option<[[f32; 3]; 9]>,
    sun: Option<Value>,
) -> anyhow::Result<crysirror_image::ImageSurface> {
    gpu_environment_frame(glb, transform, animation, lights, probe, layers, local_probe, sun, None)
}

pub(super) fn gpu_environment_frame(
    glb: &[u8],
    transform: Transform,
    animation: Option<&AnimationState>,
    lights: &[Value],
    probe: Option<[[f32; 3]; 9]>,
    layers: Option<[u32;2]>,
    local_probe: Option<[[f32; 3]; 9]>,
    sun: Option<Value>,
    sky: Option<(&[u8], Value)>,
) -> anyhow::Result<crysirror_image::ImageSurface> {
    gpu_frame_probe(glb, transform, animation, lights, probe, layers, local_probe, sun, sky, false)
        .map(|(img, _)| img)
}

fn gpu_frame_probe(
    glb: &[u8],
    transform: Transform,
    animation: Option<&AnimationState>,
    lights: &[Value],
    probe: Option<[[f32; 3]; 9]>,
    layers: Option<[u32;2]>,
    local_probe: Option<[[f32; 3]; 9]>,
    sun: Option<Value>,
    sky: Option<(&[u8], Value)>,
    capture_halo: bool,
) -> anyhow::Result<(crysirror_image::ImageSurface, Vec<u8>)> {
    use std::{
        fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    let player = std::env::var_os("CRYSIRROR_UNITY_TEST_PLAYER")
        .context("set CRYSIRROR_UNITY_TEST_PLAYER")?;
    let root = std::env::temp_dir().join(format!(
        "crysirror-mono-mesh-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    let assets = root.join("assets");
    fs::create_dir_all(&assets)?;
    fs::write(assets.join("triangle.glb"), glb)?;
    let view = camera::View {
        world_to_camera: Mat4::from_scale(Vec3::new(1., 1., -1.)),
        projection: Mat4::perspective_rh_gl(1., 1., 0.2, 20.),
        pixel: [0., 0., 128., 128.],
    };
    let mut project = json!({"schema":2,"name":"Unity static mesh test","content_revision":"test-1","canvas":[128,128],"background":[0,0,0,255],"assets":"assets","scene3d":{"camera":camera_data(&view).unwrap(),"meshes":[]},"clients":[{"name":"game","adapter":"crysirror-script-v1","game":"static","systems":{
        "entities":[{"id":1,"name":"triangle","transform":transform,"animation":animation,"geometry":{"kind":"scene","asset":"triangle.glb"}}],
        "environment":{"show_sky":false,"bloom":0,"sun":null,"tonemap":"none","temporal_aa":false,"ambient_occlusion":0},
        "layers":[{"id":1,"order":[-10000,0],"rect":[0,0,128,128],"paint":{"kind":"solid","color":[0,0,255,255]}},
        {"id":2,"order":[-10000,1],"rect":[0,0,128,128],"paint":{"kind":"world_view"}}]
    }}]});
    let scene = &mut project["clients"][0]["systems"];
    scene["environment"]["sun"] = json!(sun);
    if let Some((bytes, fields)) = sky {
        fs::write(assets.join("sky.hdr"), bytes)?;
        for (name,value) in fields.as_object().context("sky settings")? {
            scene["environment"][name] = value.clone();
        }
    }
    scene["entities"][0]["light_layers"] = json!(layers);
    scene["entities"][0]["diffuse_probe"] = json!(local_probe);
    scene["entities"].as_array_mut().unwrap().extend_from_slice(lights);
    if let Some(sh) = probe {
        scene["environment"]["diffuse_sh"] = json!(sh);
    }
    let spec = root.join("project.json");
    fs::write(&spec, serde_json::to_vec(&project)?)?;
    let frame = root.join("frame.png");
    let mut cmd = Command::new(player);
    if capture_halo {
        cmd.env("CRYSIRROR_HDR_PROBE_DIR", &root)
            .env_remove("CRYSIRROR_HDR_PROBE_AFTER")
            .env_remove("CRYSIRROR_HDR_PROBE_CHANNEL");
    }
    let out = cmd.arg("render")
        .arg(&spec)
        .arg("--output")
        .arg(&frame)
        .args(["--frames", "3"])
        .arg("--data-dir")
        .arg(root.join("data"))
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "GPU render failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("GPU frame {}", frame.display());
    let halo = if capture_halo {
        let mut raw = fs::read(root.join("bloom-64x64-Rgba16Float.raw"))?;
        raw.extend_from_slice(&fs::read(root.join("scene-128x128-Rgba16Float.raw"))?);
        raw
    } else { Vec::new() };
    Ok((crysirror_image::decode_standard(&fs::read(&frame)?)?, halo))
}

pub(super) fn pixel(image: &crysirror_image::ImageSurface, x: usize, y: usize) -> [u8; 4] {
    let off = (y * image.width as usize + x) * 4;
    image.rgba[off..off + 4].try_into().unwrap()
}

#[test]
fn mirrored_draw_winding_preserves_front_normals_and_shadow_geometry() -> Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    for authored in [false, true] {
        data.normals = if authored { vec![Vec3::NEG_Z; 3] } else { Vec::new() };
        for shadow_only in [false, true] {
            let mut g = geometry();
            let mat = g.materials[0].as_mut().unwrap();
            mat.shader = "Standard".into();
            if shadow_only {
                model::shadow_inputs(mat)?;
            }
            let base = g.clone();
            for (x, y, angle) in [(1., 1., 0.), (-1., 1., 0.), (-2., 1., 0.5), (-2., -1., 0.5)] {
                let matrix = Mat4::from_scale(Vec3::new(x, y, 1.)) * Mat4::from_rotation_z(angle);
                let (world, residual, flip_winding) = split_transform(matrix).unwrap();
                g.residual = residual;
                g.flip_winding = flip_winding;
                assert_eq!(flip_winding, x * y < 0.);
                if angle == 0. {
                    assert_eq!(g != base, flip_winding, "retained geometry must track parity");
                }
                let glb = textured_triangle(&data, &g, None)?;
                let model = crysirror_asset::pbr::load_pbr(&glb, |_| unreachable!())?;
                let p = &model.meshes[0][0];
                assert!(!model.materials[p.material].double_sided);
                let expected = if flip_winding { [0, 1, 2] } else { [0, 2, 1] };
                assert_eq!(p.indices, expected);
                let [a, b, c] = expected.map(|i| {
                    world.matrix().transform_point3(Vec3::from(p.vertices[i as usize].position))
                });
                assert!((b - a).cross(c - a).normalize().dot(Vec3::NEG_Z) > 0.9999);
                for v in &p.vertices {
                    let n = world.matrix().inverse().transpose().transform_vector3(v.normal.into());
                    assert!(n.normalize().dot(Vec3::NEG_Z) > 0.9999);
                }
            }
        }
    }
    assert_eq!(data.submeshes[0].indices, [0, 1, 2]);
    Ok(())
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_mirrored_single_sided_mesh_casts_sun_and_area_shadows() -> Result<()> {
    use crysirror_scene::components::{LightShape, LightSpec, LightUnits};
    let data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    let mut geom = geometry();
    let mat = geom.materials[0].as_mut().unwrap();
    mat.shader = "Standard".into();
    mat.textures.clear();
    let matrix = Mat4::from_translation(Vec3::Z * 4.) * Mat4::from_scale(Vec3::new(-1., 1., 1.));
    let (world, residual, flip_winding) = split_transform(matrix).unwrap();
    geom.flip_winding = flip_winding;
    geom.residual = residual;
    let glb = textured_triangle(&data, &geom, None)?;
    // An actual back face must still be invisible; disabling culling is not
    // equivalent to correcting winding.
    let back = split_transform(matrix * Mat4::from_rotation_y(std::f32::consts::PI)).unwrap().0;
    let rear = gpu_frame(&glb, back, None)?;
    assert_eq!(pixel(&rear, 64, 64), pixel(&rear, 2, 2));
    let sample = |local: bool, blocked: bool| -> Result<u8> {
        let mut entities = Vec::new();
        if blocked {
            entities.push(json!({"id":3, "name":"mirrored caster", "shadow_casting":"only",
                "geometry":{"kind":"scene","asset":"triangle.glb"}, "light_layers":[1,2],
                "transform":{"translation":[0.,0.,2.],"scale":[-1.,1.,1.]}}));
        }
        let sun = if local {
            let light = LightSpec {
                shape: LightShape::Rect { size: [2., 2.] },
                intensity: 8., units: LightUnits::Nits, range: 20., shadows: true,
                ..Default::default()
            };
            entities.push(json!({"id":9,"name":"area","transform":{"rotation_degrees":[0.,180.,0.]},
                "light":light,"light_layers":[1,2]}));
            None
        } else {
            Some(json!({"direction":[0.,0.,1.],"intensity":1.,"shadows":true}))
        };
        let image = gpu_sun_frame(&glb, world.clone(), None, &entities,
            Some([[0.; 3]; 9]), Some([1, 2]), None, sun)?;
        Ok(pixel(&image, 64, 64)[1])
    };
    for local in [false, true] {
        let lit = sample(local, false)?;
        let shadow = sample(local, true)?;
        assert!(lit.saturating_sub(shadow) > 60, "local={local}: lit={lit}, shadow={shadow}");
    }
    Ok(())
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_mirrored_model_preserves_world_bitangent_direction() -> Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.normals = vec![Vec3::NEG_Z; 3];
    data.tangents = vec![Vec3::X.extend(-1.); 3];
    data.uv[0] = data.positions.iter().map(|v| v.extend(0.)).collect();
    let mut geom = geometry();
    let mat = geom.materials[0].as_mut().unwrap();
    mat.shader = "Standard".into();
    let tex = mat.textures.remove("_MainTex").unwrap();
    mat.textures.insert("_BumpMap".into(), tex);
    // Unity cross(-Z,+X)*(-1) is +Y. Reflecting X must preserve
    // that vector, whereas reflecting Y must reverse it.
    let mut render = |x: f32, y: f32| -> Result<u8> {
        let model_matrix = Mat4::from_translation(Vec3::Z * 4.)
            * Mat4::from_scale(Vec3::new(x, y, 1.));
        let (world, residual, flip_winding) = split_transform(model_matrix).unwrap();
        geom.flip_winding = flip_winding;
        assert_eq!(residual, Mat4::IDENTITY);
        assert_eq!(world.matrix().determinant() < 0., x * y < 0.);
        let glb = model::build("bitangent", &data, &geom, None, |_| Ok(Some(Pixels {
            width: 1, height: 1, revision: 1, rgba: [128, 230, 0, 255].into(),
        })), &mut model::ModelImages::embedded(&mut Default::default()))?.unwrap();
        let sun = json!({
            "direction": [0., -0.8, 0.6], "intensity": 2., "shadows": false,
            "filter": {"diffuse": true, "specular": false}
        });
        let frame = gpu_sun_frame(&glb, world, None, &[], Some([[0.; 3]; 9]), Some([1, 1]), None, Some(sun))?;
        let center = pixel(&frame, 64, 64);
        assert_ne!(center, [0, 0, 255, 255], "triangle was culled");
        Ok(center[1])
    };
    let base = render(0.75, 1.25)?;
    let flip_x = render(-0.75, 1.25)?;
    let flip_y = render(0.75, -1.25)?;
    let flip_xy = render(-0.75, -1.25)?;
    assert!(base > flip_y.saturating_add(60), "expected +Y lighting: {base} vs {flip_y}");
    assert!(base.abs_diff(flip_x) <= 2, "X changed +Y: {base} vs {flip_x}");
    assert!(flip_y.abs_diff(flip_xy) <= 2, "X changed -Y: {flip_y} vs {flip_xy}");
    Ok(())
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_rasterizes_static_mesh_over_the_camera_clear() -> anyhow::Result<()> {
    let d = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    let glb = textured_triangle(&d, &geometry(), None)?;
    let image = gpu_frame(
        &glb,
        split_transform(Mat4::from_translation(Vec3::Z * 4.))
            .unwrap()
            .0,
        None,
    )?;
    assert_eq!(pixel(&image, 64, 64), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 2, 2), [0, 0, 255, 255]);
    Ok(())
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_bloom_redistributes_only_above_camera_threshold() -> anyhow::Result<()> {
    // Full redistribution with zero threshold leaves only the reconstructed
    // halo. Compare the four hardware taps with an independent 16-tap sum
    // over the actual half-resolution bright pass on a non-uniform field.
    let edge = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    let src = model::build("edge", &edge, &geometry(), None, |_| {
        Ok(Some(Pixels { width: 1, height: 1, rgba: vec![220, 220, 220, 255].into(), revision: 1 }))
    }, &mut model::ModelImages::embedded(&mut Default::default()))?.context("edge")?;
    let transform = split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0;
    let env = json!({"glow":{"threshold":0., "knee":0.0001, "clamp":65504., "scatter":0.05,
        "gain":[1.,1.,1.], "redistribution":{"intensity":1., "pre_exposure":1.}}});
    let (img, raw) = gpu_frame_probe(&src, transform.clone(), None, &[], None, None, None,
        None, Some((&[], env.clone())), true)?;
    // A display-space pass cannot change the bloom input. An HDR edge
    // must change both the pre-tonemap camera buffer and the downsample.
    for before in [false, true] {
        let mut aa = env.clone();
        aa["smaa"] = json!(2);
        aa["smaa_before_post"] = json!(before);
        let (_, filtered) = gpu_frame_probe(&src, transform.clone(), None, &[], None, None, None,
            None, Some((&[], aa)), true)?;
        let boundary = 64 * 64 * 8;
        assert_eq!(filtered[..boundary] != raw[..boundary], before, "SMAA bloom order");
        assert_eq!(filtered[boundary..] != raw[boundary..], before, "SMAA camera order");
    }
    let spline = |v: f32| match v.abs() {
        x if x < 1. => (4. - 6.*x*x + 3.*x*x*x) / 6.,
        x => (2. - x).powi(3) / 6.,
    };
    let mut edges = 0;
    for y in 0..128 {
        for x in 0..128 {
            let (u, v) = ((x as f32 + 0.5)*0.5 - 0.5, (y as f32 + 0.5)*0.5 - 0.5);
            let mut sum = 0.;
            let mut linear = 0.;
            for j in -1..=2 {
                for i in -1..=2 {
                    let a = u.floor() as i32 + i;
                    let b = v.floor() as i32 + j;
                    let pos = (b.clamp(0,63)*64 + a.clamp(0,63)) as usize * 8;
                    let red = half::f16::from_le_bytes([raw[pos], raw[pos+1]]).to_f32();
                    let (dx, dy) = (u - a as f32, v - b as f32);
                    sum += red * spline(dx) * spline(dy);
                    linear += red * (1.-dx.abs()).max(0.) * (1.-dy.abs()).max(0.);
                }
            }
            let srgb = |v: f32| (255. * if v < 0.0031308 { 12.92*v } else { 1.055*v.powf(1./2.4)-0.055 }).round() as u8;
            // Compositing over the blue canvas multiplies red by the
            // resolved sample coverage, including fractional edge pixels.
            let alpha = (64 * 64 + y * 128 + x) * 8 + 6;
            let coverage = half::f16::from_le_bytes([raw[alpha], raw[alpha+1]]).to_f32();
            sum *= coverage;
            linear *= coverage;
            if srgb(sum).abs_diff(srgb(linear)) >= 3 {
                edges += 1;
                let got = pixel(&img, x, y)[0];
                assert!(got.abs_diff(srgb(sum)) <= 2, "{x},{y}: {got}, expected {}, linear {}", srgb(sum), srgb(linear));
            }
        }
    }
    assert!(edges > 16, "insufficient distinguishable edge samples: {edges}");
    // A front-facing constant field fills every tap, including the coarsest mip.
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    for pos in &mut data.positions { *pos *= 16.; }
    let glb = model::build("flat", &data, &geometry(), None, |_| {
        Ok(Some(Pixels { width: 1, height: 1, rgba: vec![128, 128, 128, 255].into(), revision: 1 }))
    }, &mut model::ModelImages::embedded(&mut Default::default()))?.context("uniform field")?;
    let world = split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0;
    let field = |env: Value| -> anyhow::Result<[u8; 4]> {
        let img = gpu_environment_frame(&glb, world.clone(), None, &[], None, None, None,
            None, Some((&[], env)))?;
        Ok(pixel(&img, 64, 64))
    };
    let render = |glow: Value| field(json!({"glow":glow}));
    let plain = render(Value::Null)?;
    // A linear camera without a display curve must retain values above 1
    // until this second full-screen pass. With the same 128-gray field the
    // ACES fit receives 0.21586 * 8 * 0.9, with no additional /0.6 bias.
    let mut adj = json!({
        "aces_exposure":0.9, "boost":[1.,1.,1.,0.], "hard_light":[0.,0.5], "dither":0.,
        "sharpen":[2.,0.035,0.45,0.08], "depth_range":[0.,1.,0.]
    });
    let after = |ev: f32, a: &Value| field(json!({"exposure":ev,"grading":{"display_adjustment":a}}));
    let middle = after(0., &adj)?;
    let white = after(3., &adj)?;
    let mut sharp = adj.clone();
    sharp["sharpen"] = json!([6., 1., 0.5, 1.]);
    let border = gpu_environment_frame(&glb, world.clone(), None, &[], None, None, None,
        None, Some((&[], json!({"grading":{"display_adjustment":sharp}}))))?;
    for (x, y) in [(0, 0), (0, 64), (64, 0), (127, 64), (64, 127)] {
        assert_eq!(pixel(&border, x, y), pixel(&border, 64, 64), "flat field at {x},{y}");
    }
    adj["boost"] = json!([1.1,1.03,1.,0.]);
    let lifted = after(3., &adj)?;
    eprintln!("display: mid={middle:?} white={white:?} lifted={lifted:?}");
    for i in 0..3 {
        assert!(middle[i].abs_diff(96) <= 2 && white[i].abs_diff(224) <= 2 && lifted[i].abs_diff(235) <= 2);
    }
    adj["aces_exposure"] = Value::Null;
    adj["boost"] = json!([1.,1.,1.,0.]);
    let bypass = after(0., &adj)?;
    assert!(bypass[..3].iter().all(|&v| v.abs_diff(128) <= 1));
    for (i, limits) in [[0.3, 0.4, 0.6, 0.8], [0., 0.1, 0.6, 0.8], [0., 0.05, 0.1, 0.2]]
        .into_iter().enumerate()
    {
        let graded = field(json!({"grading":{"bands":{
            "shadows":[2.,1.,1.], "midtones":[1.,2.,1.], "highlights":[1.,1.,2.], "limits":limits
        }}}))?;
        for channel in 0..3 {
            let expected = if i == channel { 175 } else { 128 };
            assert!(graded[channel].abs_diff(expected) <= 2, "band {i} output {graded:?}");
        }
    }
    let contrast = field(json!({"grading":{
        "contrast":0., "log_contrast":true, "color_filter":[1.,0.5,0.25]
    }}))?;
    // Linear 0.22477 at the LogC pivot, multiplied by the channel filter.
    for (got, want) in contrast[..3].iter().zip([130u8,94,67]) {
        assert!(got.abs_diff(want) <= 2, "LogC center {contrast:?}");
    }
    let mut glow = json!({"threshold":0.25, "knee":0.01, "clamp":65504., "scatter":0.5,
        "gain":[0.5,0.5,0.5], "redistribution":{"intensity":0.5,"pre_exposure":4.}});
    let neutral = render(glow.clone())?;
    glow["gain"] = json!([1.,0.5,0.]);
    let tint = render(glow.clone())?;
    glow["redistribution"]["pre_exposure"] = json!(1.);
    let dim = render(glow.clone())?;
    glow.as_object_mut().unwrap().remove("redistribution");
    glow["threshold"] = json!(0.);
    let additive = render(glow)?;
    eprintln!("flat={plain:?} neutral={neutral:?} tint={tint:?} below={dim:?} additive={additive:?}");
    for c in 0..3 {
        assert!(plain[c].abs_diff(128) <= 1);
        assert!(neutral[c].abs_diff(plain[c]) <= 1);
        assert!(dim[c].abs_diff(plain[c]) <= 1);
    }
    // sRGB 128 -> 0.21586 linear. Above threshold by 0.15336 before
    // output grading, shifting half that amount from blue to red.
    assert!(tint[0].abs_diff(147) <= 2 && tint[1].abs_diff(128) <= 1 && tint[2].abs_diff(104) <= 2);
    assert!(additive[0] > tint[0] && additive[1] > plain[1] && additive[2] == plain[2]);
    Ok(())
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_sun_roughness_floor_changes_only_direct_specular() -> anyhow::Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.normals = vec![-Vec3::Z; 3];
    let mut geom = geometry();
    let mat = geom.materials[0].as_mut().unwrap();
    mat.shader = "Standard".into();
    mat.textures.clear();
    mat.floats.insert("_Glossiness".into(), 0.7);
    mat.floats.insert("_Metallic".into(), 0.);
    let glb = textured_triangle(&data, &geom, None)?;
    let world = split_transform(Mat4::from_translation(Vec3::Z * 4.))
        .unwrap()
        .0;
    let render = |floor: f32, diffuse: bool, specular: bool| -> anyhow::Result<u8> {
        let sun = json!({
            "direction": [0., 0., 1.], "intensity": 1., "shadows": false,
            "direct_min_roughness": floor,
            "filter": {"diffuse": diffuse, "specular": specular}
        });
        let frame = gpu_sun_frame(
            &glb,
            world.clone(),
            None,
            &[],
            Some([[0.; 3]; 9]),
            Some([1, 1]),
            None,
            Some(sun),
        )?;
        Ok(pixel(&frame, 64, 64)[1])
    };
    let indirect = render(0., false, false)?;
    let diffuse = render(0., true, false)?;
    assert_eq!(render(1., false, false)?, indirect);
    assert_eq!(render(1., true, false)?, diffuse);
    assert!(diffuse > indirect.saturating_add(30));

    // At normal incidence GGX contributes F0 / (4 pi alpha²). Remove the
    // fixed IBL in linear light. An intermediate floor distinguishes an
    // alpha clamp from accidentally clamping perceptual roughness instead.
    let linear = |v| project_color(f32::from(v) / 255., true);
    for (floor, alpha, tolerance) in [(0., 0.09f32, 0.03), (0.25, 0.25, 0.006), (1., 1., 0.002)] {
        let spec = render(floor, false, true)?;
        let observed = linear(spec) - linear(indirect);
        let expected = 0.04 / (4. * std::f32::consts::PI * alpha * alpha);
        eprintln!("sun floor={floor} spec={spec} indirect={indirect} diffuse={diffuse}");
        assert!(
            (observed - expected).abs() < tolerance,
            "floor={floor} direct specular={observed} expected={expected}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_directional_contact_shadow_is_local_and_respects_opacity() -> anyhow::Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.positions = vec![
        Vec3::new(-1., -1., 0.), Vec3::new(-1., 1., 0.),
        Vec3::new(1., 1., 0.), Vec3::new(1., -1., 0.),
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
    // The visible blocker writes camera depth but does not receive sunlight.
    // With projected shadows disabled only the contact pass can darken the wall.
    let blocker = json!({
        "id":2, "name":"blocker", "geometry":{"kind":"scene","asset":"triangle.glb"},
        "light_layers":[2,1], "transform":{"translation":[0.,0.,3.8],"scale":[0.13,0.7,1.]}
    });
    let sun = json!({
        "direction":[-0.8660254,0.,0.5], "intensity":2., "shadows":false,
        "filter":{"receiver_object_mask":1,"specular":false}
    });
    let render = |opacity: Option<f32>| {
        let mut env = json!({"intensity":0., "raster_quality":{"samples":1}});
        if let Some(opacity) = opacity {
            env["contact_shadows"] = json!({
                "length":0.5, "opacity":opacity, "distance_scale_factor":0.25,
                "max_distance":20., "min_distance":0., "fade_distance":1.,
                "fade_in_distance":0.1, "ray_bias":0.05, "thickness_scale":1., "sample_count":32
            });
        }
        gpu_environment_frame(&glb, world.clone(), None, std::slice::from_ref(&blocker),
            Some([[0.; 3]; 9]), Some([1,1]), None, Some(sun.clone()), Some((&[], env)))
    };
    let bare = render(None)?;
    let shadow = render(Some(1.))?;
    let clear = render(Some(0.))?;
    assert!(bare.rgba == clear.rgba, "zero opacity must restore the unshadowed frame");
    // Looking along +Z, world -X points right. With a 1 radian vertical
    // field of view, 0.2 * tan(60 degrees) projects roughly 10 pixels
    // right of the blocker centre. The visible strip spans x=60..67.
    let mut darkened = 0;
    for y in 54..74 {
        assert!(pixel(&bare, 64, y)[1] < 8, "blocker absent at row {y}");
        for x in 71..77 {
            let lit = pixel(&bare, x, y)[1];
            assert!(lit > 90, "receiver absent at {x},{y}");
            darkened += usize::from(lit.saturating_sub(pixel(&shadow, x, y)[1]) > 32);
            for control in [127 - x, x + 11] {
                let reference = pixel(&bare, control, y);
                assert!(reference[1] > 90);
                assert_eq!(pixel(&shadow, control, y), reference, "unexpected shadow at {control},{y}");
            }
        }
    }
    assert!(darkened >= 60, "only {darkened}/120 projected receiver samples darkened");
    Ok(())
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_ambient_occlusion_radius_and_direct_strength() -> anyhow::Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.positions = vec![
        Vec3::new(-1., -1., 0.), Vec3::new(-1., 1., 0.),
        Vec3::new(1., 1., 0.), Vec3::new(1., -1., 0.),
    ];
    data.normals = vec![-Vec3::Z; 4];
    data.submeshes[0].indices = vec![0, 1, 2, 0, 2, 3];
    data.recalculate_bounds();
    let mut geom = geometry();
    let mat = geom.materials[0].as_mut().unwrap();
    mat.shader = "Standard".into();
    mat.textures.clear();
    mat.colors.insert("_Color".into(), [0.4, 0.4, 0.4, 1.]);
    mat.floats.insert("_Metallic".into(), 0.);
    let glb = textured_triangle(&data, &geom, None)?;
    let world = split_transform(Mat4::from_translation(Vec3::Z * 4.)
        * Mat4::from_scale(Vec3::new(1.9, 1.9, 1.))).unwrap().0;
    let blocker = json!({
        "id":2, "name":"foreground", "geometry":{"kind":"scene","asset":"triangle.glb"},
        "light_layers":[2,1], "transform":{"translation":[0.,0.,3.4],"scale":[0.29,1.4,1.]}
    });
    // Direct diffuse only. No ambient, projected shadows, contact shadows or AA.
    let sun = json!({"direction":[0.,0.,1.],"intensity":3.,"shadows":false,
        "filter":{"receiver_object_mask":1,"specular":false}});
    let render = |intensity: f32, radius: f32, direct: f32| {
        let env = json!({"intensity":0., "raster_quality":{"samples":1},
            "ambient_occlusion":intensity,
            "ambient_occlusion_settings":{"radius":radius, "direct_lighting_strength":direct}});
        gpu_environment_frame(&glb, world.clone(), None, std::slice::from_ref(&blocker),
            Some([[0.; 3]; 9]), Some([1,1]), None, Some(sun.clone()), Some((&[], env)))
    };
    let bare = render(0., 1., 0.)?;
    assert!(bare.rgba == render(0., 1., 1.)?.rgba, "zero intensity affected direct light");
    assert!(bare.rgba == render(4., 1., 0.)?.rgba, "indirect-only AO affected direct light");
    let narrow = render(4., 0.25, 1.)?;
    let wide = render(4., 1., 1.)?;
    // At depth 4 the wall spans ~29 px per unit. The strip ends at x=74.
    // Even with blur the 0.25 radius cannot reach across a 10 px gap.
    // Integrate over scanlines to avoid depending on individual SSAO taps.
    let mut near_drop = 0;
    let mut outer_drop = 0;
    for y in 48..80 {
        assert!(pixel(&bare, 64, y)[1] < 8);
        for x in 75..79 {
            let lit = pixel(&bare, x, y)[1];
            assert!(lit > 80, "unlit receiver at {x},{y}");
            near_drop += i32::from(lit) - i32::from(pixel(&narrow, x, y)[1]);
        }
        for x in 84..90 {
            let lit = pixel(&bare, x, y)[1];
            assert!(lit > 80 && lit.abs_diff(pixel(&narrow, x, y)[1]) <= 1);
            outer_drop += i32::from(lit) - i32::from(pixel(&wide, x, y)[1]);
        }
        assert_eq!(pixel(&wide, 110, y), pixel(&bare, 110, y));
    }
    assert!(near_drop > 32 * 4 * 2, "near contact loss {near_drop}");
    assert!(outer_drop > 32 * 6 * 2, "extended contact loss {outer_drop}");
    Ok(())
}

#[test]
fn serialized_2017_mesh_preserves_uv0_and_color_in_their_original_slots() {
    let mut channels = Vec::new();
    for (offset, format, dimension) in [(0, 0, 3), (0, 0, 0), (12, 2, 4), (16, 0, 2)] {
        channels.push(Field::Struct(fields(&[
            ("offset", Field::Int(offset)),
            ("format", Field::Int(format)),
            ("dimension", Field::Int(dimension)),
        ])));
    }
    let mut data = vec![0u8; 12];
    data.extend([255, 0, 0, 255]);
    data.extend(0.125f32.to_le_bytes());
    data.extend(0.75f32.to_le_bytes());
    let f = fields(&[(
        "m_VertexData",
        Field::Struct(fields(&[
            ("m_VertexCount", Field::Int(1)),
            ("m_Channels", Field::Array(channels)),
            ("m_DataSize", Field::Bytes(data)),
        ])),
    )]);
    let (m, uv) = crate::unity6::mesh_for_version(&f, &|_| None, "2017.4.24f1").unwrap();
    assert_eq!(uv[0], [glam::Vec4::new(0.125, 0.75, 0., 0.)]);
    assert_eq!(m.colors, [[1., 0., 0., 1.]]);
    assert!(m.tangents.is_empty());
}

#[test]
fn model_texture_conversion_is_lazy_per_usage_and_observes_pixel_revisions() -> anyhow::Result<()> {
    use std::cell::Cell;
    let data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    let geometry = geometry();
    let mut encoded = model::EncodedImages::new();
    let decodes = Cell::new(0);
    let revision = Cell::new(0);
    let lookup = |_| Ok(revision.get());
    let mut images = model::ModelImages { engine: None, encoded: &mut encoded, revision: Some(&lookup), publish: None };
    let mut build = || {
        model::build("texture", &data, &geometry, None, |_| {
            decodes.set(decodes.get() + 1);
            Ok(Some(Pixels { width: 1, height: 1, revision: revision.get(),
                rgba: vec![revision.get() as u8, 0, 0, 255].into() }))
        }, &mut images)
    };
    let first = build()?.unwrap();
    let first_decodes = decodes.get();
    assert!(first_decodes > 0);
    assert_eq!(first, build()?.unwrap());
    assert_eq!(decodes.get(), first_decodes);
    revision.set(250);
    assert_ne!(first, build()?.unwrap());
    assert_eq!(decodes.get(), first_decodes * 2);
    Ok(())
}

#[test]
fn world_sun_hd_disc_limits_only_direct_specular() {
    let original = DirectionalLight::read(
        1, &fields(&[]), Vec3::Z, 2., true, true, LightColor::default(),
    );
    assert!(original.world_sun().get("direct_min_roughness").is_none());
    for (diameter, expected) in [
        (f32::NAN, 0.), (-1., 0.), (0., 0.), (0.53, 0.000146664),
        (5., 0.023488545), (30., 0.5070235), (90., 1.),
    ] {
        let mut light = original;
        light.set_hd_diameter(diameter);
        let mut sun: crysirror_scene::view::Sun = serde_json::from_value(light.world_sun()).unwrap();
        assert!((sun.direct_min_roughness - expected).abs() < 1e-6);
        sun.direct_min_roughness = 0.;
        assert_eq!(sun, serde_json::from_value(original.world_sun()).unwrap());
    }
}

#[test]
fn draw_fields_resample_each_renderer_without_copying_unrelated_data() {
    let vm = Runtime::with_game_config(Default::default());
    let e = crate::native::session::empty_engine("2019.4.9f1", [320, 180]);
    let root = crate::PPtr { file_id: 0, path_id: 7 };
    let mut values = fields(&[
        ("m_StaticBatchRoot", Field::PPtr(root)),
        ("m_ForceMeshLod", Field::Int(2)),
        ("m_BlendShapeWeights", Field::Floats(vec![0.75])),
        ("m_Bones", Field::Array(vec![Field::PPtr(root); 2])),
        ("m_LightmapIndex", Field::Int(0xffff)),
        ("m_ReceiveShadows", Field::Bool(false)),
        ("m_Materials", Field::Array(vec![Field::PPtr(root); 512])),
    ]);
    let first = DrawFields::read(&e, &vm, &values, Some(1), false);
    assert_eq!((first.file, first.root), (Some(1), Some(root)));
    assert!(first.skin_fields.0.is_empty() && first.slot.is_none() && !first.receive);
    assert_eq!(requested_level(first.lod, 3), 2);
    assert!(values.set("m_ReceiveShadows", Field::Bool(true)));
    assert!(values.set("m_LightmapIndex", Field::Int(3)));
    let second = DrawFields::read(&e, &vm, &values, Some(2), true);
    assert_eq!((second.file, second.root), (Some(2), Some(root)));
    assert!(second.receive);
    assert_eq!(second.slot.unwrap().0, 3);
    assert_eq!(second.skin_fields.0.len(), 2);
    for name in ["m_Bones", "m_BlendShapeWeights"] {
        assert_eq!(second.skin_fields.get(name), values.get(name));
    }
}

#[test]
fn mixed_shadowmask_keeps_light_channel_and_caster_mode_across_world_conversion() {
    for (mode, non_lightmapped_only) in [(0, false), (1, true), (2, false)] {
        let light = fields(&[
            ("m_LightShadowCasterMode", Field::Int(mode)),
            ("m_BakingOutput", Field::Struct(fields(&[
                ("isBaked", Field::Bool(true)),
                ("occlusionMaskChannel", Field::Int(3)),
                ("lightmapBakeMode", Field::Struct(fields(&[
                    ("lightmapBakeType", Field::Int(1)),
                    ("mixedLightingMode", Field::Int(2)),
                ]))),
            ]))),
        ]);
        let sun = DirectionalLight::read(1, &light, Vec3::Z, 1., true, true, LightColor::default());
        let native: crysirror_scene::view::Sun = serde_json::from_value(sun.world_sun()).unwrap();
        assert_eq!(native.shadowmask_channel, Some(3));
        assert_eq!(native.shadowmask_non_lightmapped_only, non_lightmapped_only);
    }
    assert_eq!(probe_visibility([-0.01, 0.6, 1.001, 0.]), Some([0., 0.6, 1., 0.]));
    assert_eq!(probe_visibility([1.; 4]), None);
    assert_eq!(probe_visibility([f32::NAN; 4]), None);
}

#[test]
fn world_sun_uses_project_color_and_quality_before_upload() {
    let physical = LightColor { linear_intensity: true, temperature: true };
    let light = fields(&[
        ("m_Color", Field::Floats(vec![0.5, 0.25, 1., 0.])),
        ("m_Shadows", Field::Struct(fields(&[
            ("m_Type", Field::Int(2)),
            ("m_Strength", Field::Float(0.75)),
        ]))),
    ]);
    let sun = DirectionalLight::read(1, &light, Vec3::X, 2., true, true, physical);
    let legacy = DirectionalLight::read(1, &light, Vec3::X, 2., true, true, LightColor::default());
    assert_eq!(legacy.color.x * legacy.intensity, 1.);
    assert!((legacy.color.y * legacy.intensity - 0.214041).abs() < 1e-5);
    let value = sun.world_sun();
    assert_eq!(value["direction"], json!([-1., 0., 0.]));
    assert!((value["color"][0].as_f64().unwrap() - 0.214041).abs() < 1e-5);
    assert_eq!(value["intensity"], 2.);
    assert_eq!(value["shadows"], true);
    assert_eq!(value["shadow_strength"], 0.75);
    let gamma = DirectionalLight::read(1, &light, Vec3::X, 2., false, false, LightColor::default());
    assert_eq!(gamma.world_sun()["color"], json!([0.5, 0.25, 1.]));
    assert_eq!(gamma.world_sun()["shadows"], false);
    assert_eq!(gamma.shadow, None);
    let warm = fields(&[
        ("m_UseColorTemperature", Field::Int(1)),
        ("m_ColorTemperature", Field::Float(3000.)),
    ]);
    let sun = DirectionalLight::read(2, &warm, Vec3::Z, 200., true, true, physical);
    assert!(sun.color.x > sun.color.y && sun.color.y > sun.color.z);
    assert_eq!(sun.intensity, 200.);
    let plain = LightColor { temperature: false, ..physical };
    assert_eq!(DirectionalLight::read(2, &warm, Vec3::Z, 200., true, true, plain).color, Vec3::ONE);
    assert_eq!(DirectionalLight::read(2, &warm, Vec3::Z, 200., false, true, physical).color, Vec3::ONE);
}

#[test]
fn atlas_uses_secondary_uv_and_keeps_diffuse_and_direction_separate() -> Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.uv[0] = vec![Vec4::new(0.1,0.8,0.,0.);3];
    data.uv[1] = vec![Vec4::new(0.75,0.25,0.,0.);3];
    let mut g = geometry();
    g.materials[0].as_mut().unwrap().shader = "Standard".into();
    let mut cache = Default::default();
    for (dir,version) in [(Some(23),1),(Some(23),2),(None,3)] {
        g.atlas=Some(atlas::Receiver{shadowmask:None,color:22,direction:dir,st:[0.5,0.25,0.125,0.25]});
        let rev = |id| Ok(if id==22 {version} else {1});
        let mut images=model::ModelImages{engine:None,encoded:&mut cache,revision:Some(&rev),publish:None};
        let glb=model::build("receiver",&data,&g,None,|id| {
            let rgba=match id {
                21=>[200,100,25,255],22=>[version as u8,32,64,255],23=>[80,110,190,128],_=>unreachable!()
            };
            Ok(Some(Pixels{width:1,height:1,revision:rev(id)?,rgba:rgba.to_vec().into()}))
        },&mut images)?.unwrap();
        let model=crysirror_asset::pbr::load_pbr(&glb, |_|unreachable!())?;
        let p=&model.meshes[0][0];
        let m=&model.materials[p.material];
        assert_eq!(p.aux.as_ref().unwrap()[0],[0.75,0.75,0.,0.]);
        let crate::world6::ShaderEffect::IrradianceAtlas{scale,offset,directional}=m.effect.as_ref().unwrap() else {panic!("missing atlas")};
        assert_eq!(*scale,[0.5,0.25]);
        assert_eq!(*offset,[0.125,0.5]);
        assert_eq!(*directional,dir.is_some());
        assert_eq!(model.images[m.occlusion_texture.unwrap()].levels[0],[version as u8,32,64,255]);
        if dir.is_some() {
            assert_eq!(model.images[m.metallic_roughness_texture.unwrap()].levels[0],[175,110,190,128]);
        }
    }
    Ok(())
}

#[test]
fn directional_atlas_preserves_world_normal_dot_after_glb_conversion() -> Result<()> {
    // Unity SampleDirectionalLightmap and the PBR shader both evaluate
    // the world-space half-Lambert term without normalizing the direction.
    let weight = |normal: Vec3, texel: &[u8]| {
        let rgb = Vec3::new(texel[0] as f32, texel[1] as f32, texel[2] as f32) / 255.;
        (normal.dot(rgb - Vec3::splat(0.5)) + 0.5) / (texel[3] as f32 / 255.).max(0.0001)
    };
    let source = [193u8, 87, 209, 171];
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.uv[0] = vec![Vec4::splat(0.5); 3];
    for surface in [false, true] {
        let mut g = geometry();
        let m = g.materials[0].as_mut().unwrap();
        m.shader = if surface { "HDRP/Lit" } else { "Standard" }.into();
        if surface {
            m.textures.insert("_MaskMap".into(), atlas::Receiver::texture(24));
        }
        g.atlas = Some(atlas::Receiver { shadowmask: None, color: 22, direction: Some(23), st: [1., 1., 0., 0.] });
        for n in [Vec3::X, Vec3::Y, -Vec3::Z, Vec3::new(-2., 1., 3.).normalize()] {
            data.normals = vec![n; 3];
            let glb = model::build("direction", &data, &g, None, |id| {
                let rgba = if id == 23 { source } else { [255; 4] };
                Ok(Some(Pixels { width: 1, height: 1, revision: 1, rgba: rgba.to_vec().into() }))
            }, &mut model::ModelImages::embedded(&mut Default::default()))?.context("receiver")?;
            let model = crysirror_asset::pbr::load_pbr(&glb, |_| unreachable!())?;
            let prim = &model.meshes[0][0];
            let m = &model.materials[prim.material];
            let slot = if surface { m.specular_texture } else { m.metallic_roughness_texture };
            let direction = &model.images[slot.context("direction slot")?];
            assert!(!direction.srgb);
            assert_eq!(prim.vertices.len(), 3);
            let expected = weight(n, &source);
            for v in &prim.vertices {
                let actual = weight(Vec3::from_array(v.normal), &direction.levels[0]);
                assert!((actual - expected).abs() < 1e-6, "surface={surface}, {n}: {actual} != {expected}");
            }
        }
    }
    Ok(())
}

#[test]
fn camera_probe_preserves_horizon_poles_and_handedness() {
    let mut f=fields(&[("m_AmbientMode", Field::Int(1)),
        ("m_AmbientSkyColor",Field::Floats(vec![1.,0.,0.,1.])),
        ("m_AmbientEquatorColor",Field::Floats(vec![0.,1.,0.,1.])),
        ("m_AmbientGroundColor",Field::Floats(vec![0.,0.,1.,1.]))]);
    let sh=volumes::ambient_coefficients(&f,true).unwrap();
    for (n,expected) in [(Vec3::Y,Vec3::X),(-Vec3::Y,Vec3::Z),(Vec3::X,Vec3::Y),(Vec3::Z,Vec3::Y)] {
        let result=crate::native::bind::sh::evaluate(&sh,n);
        assert!(Vec3::from_array(result).distance(expected)<1e-5);
    }
    f.0[0].1=Field::Int(0);
    f.0.push(("m_AmbientProbe".into(),Field::Struct(Fields((0..27).map(|i|
        (format!("sh[{i:2}]"),Field::Float(i as f64))).collect()))));
    let terms=volumes::irradiance(&f,true).unwrap();
    assert_eq!(terms[2][1],11.*std::f32::consts::PI);
    assert_eq!(terms[4][0],-4.*std::f32::consts::PI);
}

#[test]
fn world_probe_matches_unity_across_mirrored_surface_normals() {
    use crate::native::bind::sh::{add_directional, evaluate};
    use std::f32::consts::PI;

    // Directional colours separate axes. Oblique normals also exercise
    // all three mixed terms of the PBR shader's SH basis.
    let mut coeff = [0.; 27];
    for (dir, rgb) in [
        (Vec3::new(3., 1., -2.), Vec3::X),
        (Vec3::new(-2., 3., 1.), Vec3::Y),
        (Vec3::new(1., -2., 3.), Vec3::Z),
    ] {
        add_directional(&mut coeff, dir.normalize(), rgb.to_array());
    }
    let terms = volumes::diffuse_sh(coeff);
    for normal in [Vec3::X, Vec3::Y, Vec3::Z, Vec3::new(3., -1., 2.).normalize()] {
        for n in [normal, -normal] {
            let [x, y, z] = x_mirror(n);
            let basis = [1., y, z, x, x*y, y*z, 3.*z*z-1., z*x, x*x-y*y];
            let result = terms.iter().zip(basis)
                .map(|(&c, w)| Vec3::from_array(c) * w)
                .sum::<Vec3>() / PI;
            let expected = Vec3::from_array(evaluate(&coeff, n));
            assert!(result.abs_diff_eq(expected, 1e-5), "{n:?} {result:?} != {expected:?}");
        }
    }
}

fn surface_atlas_glb(ao: u8, metallic: u8, direction: Option<u8>) -> Result<Vec<u8>> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.uv[0] = vec![Vec4::new(0.25, 0.5, 0., 0.); 3];
    data.uv[1] = vec![Vec4::new(0.75, 0.5, 0., 0.); 3];
    let mut g = geometry();
    let m = g.materials[0].as_mut().unwrap();
    m.shader = "HDRP/Lit".into();
    m.textures.insert("_MaskMap".into(), atlas::Receiver::texture(24));
    m.floats.insert("_AlphaCutoffEnable".into(), 1.);
    m.floats.insert("_AlphaCutoff".into(), 0.5);
    g.atlas = Some(atlas::Receiver { shadowmask: None, color: 22, direction: direction.map(|_| 23), st: [1., 1., 0., 0.] });
    model::build("surface", &data, &g, None, |id| {
        let rgba = match id {
            21 => vec![255; 8],
            // A radiance value of zero on some channels must never act as coverage.
            22 => vec![192, 0, 0, 0, 0, 192, 0, 0],
            23 => [128, 128, 128, direction.unwrap()].repeat(2),
            24 => vec![metallic, ao, 0, 127, 255, 0, 0, 255],
            _ => unreachable!(),
        };
        Ok(Some(Pixels { width: 2, height: 1, revision: 1, rgba: rgba.into() }))
    }, &mut model::ModelImages::embedded(&mut Default::default()))?.context("missing surface")
}

#[test]
fn atlas_uses_independent_linear_light_and_surface_inputs() -> Result<()> {
    use crate::world6::{ShaderEffect, bind_irradiance};
    for direction in [None, Some(128)] {
        let glb = surface_atlas_glb(190, 81, direction)?;
        let model = crysirror_asset::pbr::load_pbr(&glb, |_| unreachable!())?;
        let mesh = &model.meshes[0][0];
        assert_eq!(mesh.aux.as_ref().unwrap()[0], [0.75, 0.5, 0., 0.]);
        let m = &model.materials[mesh.material];
        let Some(ShaderEffect::SurfaceIrradianceAtlas { directional, secondary_uv: true, .. }) = m.effect else {
            panic!("lightmap discarded");
        };
        assert_eq!(directional, direction.is_some());
        assert_eq!(m.metallic_roughness_texture, m.occlusion_texture);
        let mask = &model.images[m.occlusion_texture.unwrap()];
        assert_eq!(mask.levels[0][..4], [190, 128, 81, 255]);
        let light = &model.images[m.opacity_texture.unwrap()];
        assert_eq!(light.levels[0][4..], [0, 192, 0, 0]);
        assert!(!light.srgb && !mask.srgb);
        if directional {
            let dir = &model.images[m.specular_texture.unwrap()];
            assert!(!dir.srgb);
            assert_eq!(dir.levels[0][..4], [127, 128, 128, 128]);
        }
    }
    let mut m = crysirror_asset::pbr::PbrMaterial {
        metallic_roughness_texture: Some(1), specular_texture: Some(2), ..Default::default()
    };
    assert!(bind_irradiance(&mut m, 3, Some(4), [1.; 4], false).is_err());
    assert!(m.effect.is_none() && m.opacity_texture.is_none() && m.specular_texture == Some(2));
    bind_irradiance(&mut m, 3, None, [1.; 4], true)?;
    assert_eq!(m.specular_texture, Some(2));
    assert_eq!(m.metallic_roughness_texture, Some(1));
    Ok(())
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_secondary_uv_selects_the_lightmap_texel() -> Result<()> {
    let mut data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    data.uv[0] = vec![Vec4::new(0.25, 0.5, 0., 0.); 3];
    data.uv[1] = vec![Vec4::new(0.75, 0.5, 0., 0.); 3];
    let mut g = geometry();
    g.materials[0].as_mut().unwrap().shader = "Standard".into();
    g.atlas = Some(atlas::Receiver { shadowmask: None, color: 22, direction: None, st: [1., 1., 0., 0.] });
    let glb = model::build(
        "receiver", &data, &g, None,
        |id| {
            let rgba = match id {
                21 => vec![255; 8],
                22 => vec![192, 0, 0, 255, 0, 192, 0, 255],
                _ => unreachable!(),
            };
            Ok(Some(Pixels { width: 2, height: 1, revision: 1, rgba: rgba.into() }))
        },
        &mut model::ModelImages::embedded(&mut Default::default()),
    )?.context("missing receiver")?;
    let frame = gpu_frame(&glb, split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0, None)?;
    let [r, green, b, _] = pixel(&frame, 64, 64);
    eprintln!("secondary UV center {r} {green} {b}");
    let sample = |ao, metal, dir| -> Result<[u8; 3]> {
        let model = surface_atlas_glb(ao, metal, dir)?;
        let image = gpu_frame(&model, split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0, None)?;
        let [r, g, b, _] = pixel(&image, 64, 64);
        eprintln!("surface ao={ao} metal={metal} dir={dir:?} center {r} {g} {b}");
        Ok([r, g, b])
    };
    let lit = sample(255, 0, None)?;
    assert!(lit.into_iter().zip([r, green, b]).all(|(a, b)| a.abs_diff(b) <= 3));
    let normal = sample(255, 0, Some(128))?;
    assert!(normal.into_iter().zip(lit).all(|(a, b)| a.abs_diff(b) <= 3));
    let [red, half, blue] = sample(255, 0, Some(255))?;
    assert!(red < 65 && blue < 65 && half > 100 && half + 30 < lit[1]);
    assert!(sample(0, 0, Some(128))?.iter().all(|v| *v < 12));
    // A pure metal still reflects the environment. Changing only the
    // diffuse lightmap's normalization must leave its RGB unchanged.
    let metal = sample(255, 255, None)?;
    assert!(metal[0] > lit[0] + 60 && metal[2] > lit[2] + 60);
    let shaded_metal = sample(255, 255, Some(255))?;
    assert!(metal.into_iter().zip(shaded_metal).all(|(a, b)| a.abs_diff(b) <= 2));
    assert!(green > 140 && r < 60 && b < 60);
    assert_eq!(pixel(&frame, 2, 2), [0, 0, 255, 255]);
    Ok(())
}

#[test]
fn animated_world_batch_preserves_order_and_uniform_bit_patterns() -> Result<()> {
    use crysirror_scene::program::{Compare, Cull, ProgramSpec, ProgramState, UniformData};
    let spec = ProgramSpec {
        package: "test.glb".into(),
        uniforms: vec![UniformData {
            group: 0, binding: 1,
            words: (0..512u32).map(|i| i.wrapping_mul(0x9e3779b9)).collect(),
        }],
        textures: vec![], samplers: vec![], shared: Vec::new(), skin: None, queue: 2000,
        state: ProgramState {
            blend: None, write_mask: 15, depth_compare: Compare::Less, depth_write: true,
            cull: Cull::Back, depth_bias: 0, depth_bias_slope: 0.,
        },
    };
    let frame = |direct| -> Result<Vec<u8>> {
        let mut b = WorldBatch::default();
        let mut old = Vec::new();
        for id in 1..=150 {
            if id == 75 {
                let op = json!({"op":"despawn","id":200});
                if direct { b.push(op); } else { old.push(op); }
            }
            if direct { b.update(id, &spec); }
            else { old.push(json!({"op":"set_program","id":id,"program":spec})); }
        }
        Ok(if direct { serde_json::to_vec(&b)? } else { serde_json::to_vec(&json!({"world":old}))? })
    };
    let baseline = frame(false)?;
    let direct = frame(true)?;
    assert_eq!(serde_json::from_slice::<Value>(&baseline)?, serde_json::from_slice::<Value>(&direct)?);
    let _: crysirror_scene::ServiceBatch = serde_json::from_slice(&direct)?;
    for fast in [false, true] {
        let mut times = Vec::new();
        for _ in 0..15 {
            let start = std::time::Instant::now();
            std::hint::black_box(frame(fast)?);
            times.push(start.elapsed());
        }
        times.sort();
        eprintln!("150 draws x 512 words, direct={fast}, median {:?}", times[7]);
    }
    Ok(())
}

#[test]
fn published_texture_identity_expires_with_last_model_lease() -> anyhow::Result<()> {
    use std::cell::Cell;
    let data = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    let geom = geometry();
    let mut encoded = model::EncodedImages::new();
    let mut uris = std::collections::HashMap::new();
    let count = Cell::new(0);
    let mut register = |_: &[u8]| {
        count.set(count.get() + 1);
        Ok(format!("texture-{}.png", count.get()))
    };
    let mut leases = Vec::new();
    let mut run = |revision, retire| {
        assert!(encoded.is_empty());
        if retire {
            leases.clear();
        }
        let lookup = |_| Ok(revision);
        let mut images = model::ModelImages {
            engine: None,
            encoded: &mut encoded,
            revision: Some(&lookup),
            publish: Some(model::Publication { uris: &mut uris, leases: &mut leases, register: &mut register }),
        };
        model::build("surface", &data, &geom, None, |_| {
            Ok(Some(Pixels { width: 1, height: 1, revision, rgba: vec![255; 4].into() }))
        }, &mut images)
    };
    let first = run(1, true)?.unwrap();
    let n = count.get();
    assert!(n > 0);
    assert_eq!(first, run(1, false)?.unwrap());
    assert_eq!(count.get(), n);
    assert_ne!(first, run(2, false)?.unwrap());
    assert_eq!(count.get(), n * 2);
    run(2, true)?;
    assert_eq!(count.get(), n * 3);
    Ok(())
}

#[test]
fn directional_masks_separate_forward_receivers_and_shadow_map() {
    let sun = DirectionalLight {
        id: 1, forward: Vec3::X, intensity: 1.1, color: Vec3::ONE, shadow: Some(0.8), direct_min_roughness: 0., filter: None,
        shadowmask_channel: None, shadowmask_non_lightmapped_only: false,
    };
    let spot = DirectionalLight { id: 2, forward: Vec3::Y, intensity: 9., ..sun };
    for reverse in [false, true] {
        let mut lights = Directionals::default();
        let mask = (1 << 31) | (1 << 8);
        if reverse {
            lights.insert(u32::MAX, sun);
        }
        lights.insert(mask, spot);
        if !reverse {
            assert!(lights.for_layer(11).is_none());
            lights.insert(u32::MAX, sun);
        }
        lights.insert(0, DirectionalLight { intensity: 20., ..spot });
        assert_eq!(lights.scene.unwrap().id, 1);
        assert_eq!(lights.for_layer(11).unwrap().intensity, 1.1);
        assert_eq!(lights.for_layer(11).unwrap().shadow, Some(0.8));
        assert_eq!(lights.for_layer(8).unwrap().forward, Vec3::Y);
        assert_eq!(lights.for_layer(31).unwrap().shadow, None);
        assert!(lights.for_layer(-1).is_none());
        assert!(lights.for_layer(32).is_none());
    }
}

#[test]
fn directional_masks_select_shared_shadow_from_camera_receivers() {
    let mut lights = Directionals::default();
    let sun = DirectionalLight {
        id: 5, forward: Vec3::X, color: Vec3::ONE, intensity: 1., shadow: Some(0.5), direct_min_roughness: 0., filter: None,
        shadowmask_channel: None, shadowmask_non_lightmapped_only: false,
    };
    lights.insert((1 << 6) | (1 << 7), sun);
    lights.insert(1 << 8, DirectionalLight { id: 6, intensity: 8., ..sun });
    let renderers = [(10, 6), (11, 7), (12, 8)];
    lights.choose_shared(u32::MAX, &renderers);
    assert_eq!(lights.scene.unwrap().id, 5);
    assert_eq!(lights.for_layer(8).unwrap().shadow, None);
    lights.choose_shared(1 << 8, &renderers);
    assert_eq!(lights.scene.unwrap().id, 6);
    lights.choose_shared(1 << 9, &renderers);
    assert!(lights.scene.is_none());
}

#[test]
fn large_frames_are_encoded_as_several_batches_in_order() {
    let mut b = WorldBatch::default();
    assert!(b.encode().unwrap().is_empty());
    for i in 0..5000 {
        b.push(json!({"op": "set_visible", "id": i, "visible": true}));
    }
    b.world.push(WorldOp::Block { op: "set_program_block", block: 7, words: Some(std::sync::Arc::new(vec![u32::MAX; 300_000])) });
    let batches = b.encode().unwrap();
    assert!(batches.len() == 3 && batches[..2].iter().all(|b| b.len() <= BATCH_BYTES));
    let ops: Vec<Value> = batches.iter().flat_map(|b| serde_json::from_slice::<Value>(b).unwrap()["world"].as_array().unwrap().clone()).collect();
    assert_eq!(ops.len(), 5001);
    assert!(ops[..5000].iter().enumerate().all(|(i, op)| op["id"] == i));
    assert_eq!(ops[5000]["words"].as_array().unwrap().len(), 300_000);
}

#[test]
#[ignore = "requires CRYSIRROR_UNITY_TEST_PLAYER and a working graphics device"]
fn desktop_gpu_selects_one_procedural_mesh_level_per_renderer() -> anyhow::Result<()> {
    use crate::native::gfx::MeshLods;
    let mut d = mesh::from_mesh6(&crate::unity6::mesh(&serialized_triangle(), &|_| None)?);
    let source = d.positions.clone();
    d.positions = [-1.0, 1.0].into_iter().flat_map(|x| {
        source.iter().map(move |p| *p * 0.7 + Vec3::X * x)
    }).collect();
    d.submeshes[0].indices = vec![0, 1, 2, 3, 4, 5];
    d.lods = Some(Box::new(MeshLods {
        count: 2,
        ranges: vec![vec![[0, 3], [3, 3]]],
    }));
    d.recalculate_bounds();
    let mut g = geometry();
    for (level, red, clear) in [(0, 35, 93), (1, 93, 35)] {
        let f = fields(&[("m_ForceMeshLod", Field::Int(level))]);
        g.level = mesh_level(&f, d.lod_count());
        let glb = textured_triangle(&d, &g, None)?;
        let image = gpu_frame(
            &glb, split_transform(Mat4::from_translation(Vec3::Z * 4.)).unwrap().0, None,
        )?;
        assert_eq!(pixel(&image, red, 64), [255, 0, 0, 255]);
        assert_eq!(pixel(&image, clear, 64), [0, 0, 255, 255]);
    }
    Ok(())
}


#[test]
#[ignore = "requires a player CoreModule with Renderer.sharedMaterials"]
fn installed_draw_inputs_observe_slot_overrides_names_and_texture_writes() -> Result<()> {
    use crate::native::{bind, gfx, session};
    use crysirror_dotnet::clr::Value;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_MODULES_2019")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("mscorlib.dll"))?)?;
    let module = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine("2019.4.9f1", [320, 180]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Renderer", "Renderer.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Triangle", false)?;
    let ty = vm.find_type(module, "UnityEngine.MeshRenderer")?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let ren = e.world()?.wrapper(id)?;
    let mat = vm.find_type(module, "UnityEngine.Material")?;
    let obj = vm.new_object(&mat)?;
    let mid = material::new_asset(&e, &mut vm, obj, material::CLASS_MATERIAL, "paint", Fields::default())?;
    let color = |x| {
        let mut m = gfx::MaterialData::default();
        m.floats.insert("_Cutoff".into(), x);
        m
    };
    let mut m = color(0.25);
    m.textures.insert("_MainTex".into(), gfx::TexEnv {
        texture: Some(21), scale: Vec2::ONE, offset: Vec2::ZERO,
    });
    e.gfx()?.materials.insert(mid, m.into());
    let set = vm.find_method(module, "UnityEngine.Renderer", "set_sharedMaterials", 1)?;
    let array = vm.new_array(mat, vec![Value::Object(obj), Value::Null, Value::Object(obj)])?;
    vm.invoke(set, &[ren, Value::Object(array)])?;
    let ids = renderer::shared_materials(&e, &mut vm, id)?;
    assert_eq!(ids, [Some(mid), None, Some(mid)]);
    let capture = |vm: &mut Runtime| -> Result<_> {
        let mut g = geometry();
        g.materials = model::materials_from_ids(&e, vm, id, &ids)?;
        g.textures = texture_revisions(&e, &g.materials, None)?;
        Ok((MaterialInputs::capture(&e, id, &ids)?, g))
    };
    let (first, g) = capture(&mut vm)?;
    assert!(first.current(&e, id, &ids, &g)?);
    assert!(!first.current(&e, id, &ids[..2], &g)?);
    assert!(!first.current(&e, id, &[None, Some(mid), Some(mid)], &g)?);
    assert_eq!(g.materials[0].as_ref().unwrap().float("_Cutoff"), Some(0.25));
    e.gfx()?.property_blocks.insert((id, -1), color(0.5).into());
    assert!(!first.current(&e, id, &ids, &g)?);
    let (global, g) = capture(&mut vm)?;
    e.gfx()?.property_blocks.insert((id, 2), color(0.75).into());
    assert!(!global.current(&e, id, &ids, &g)?);
    let (slots, g) = capture(&mut vm)?;
    assert_eq!(g.materials[0].as_ref().unwrap().float("_Cutoff"), Some(0.5));
    assert_eq!(g.materials[2].as_ref().unwrap().float("_Cutoff"), Some(0.75));
    assert!(slots.current(&e, id, &ids, &g)?);
    e.gfx()?.textures.insert(21, Pixels {
        width: 1, height: 1, rgba: vec![255; 4].into(), revision: 0,
    });
    assert!(!slots.current(&e, id, &ids, &g)?);
    let (uploaded, g) = capture(&mut vm)?;
    assert!(uploaded.current(&e, id, &ids, &g)?);
    e.gfx()?.textures.get_mut(&21).unwrap().revision += 1;
    assert!(!uploaded.current(&e, id, &ids, &g)?);
    let (named, g) = capture(&mut vm)?;
    e.world()?.obj_mut(mid)?.name = "new".into();
    assert!(!named.current(&e, id, &ids, &g)?);
    e.gfx()?.property_blocks.clear();
    let (before, g) = capture(&mut vm)?;
    material::update_material(&e, &mut vm, mid, |m| {
        m.floats.insert("_Cutoff".into(), 0.875);
    })?;
    assert!(!before.current(&e, id, &ids, &g)?);
    let (after, g) = capture(&mut vm)?;
    assert_eq!(g.materials[0].as_ref().unwrap().float("_Cutoff"), Some(0.875));
    assert!(after.current(&e, id, &ids, &g)?);
    Ok(())
}
