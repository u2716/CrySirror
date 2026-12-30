// SPDX-License-Identifier: MPL-2.0
use super::*;
use super::super::{mesh, tests as scene};
use crysirror_asset::{anim, pbr};
use glam::{Mat4, Quat, Vec3};

// No Unity globals or graphics device: start with serialized Unity channels
// and compare the imported draw against an independent sum of world points.
#[test]
fn skin_reference_scaled_hierarchy_and_serialized_bindposes_match_glb() -> Result<()> {
    let points = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z];
    let weights: [[f32; 4]; 4] = [[1., 0., 0., 0.], [0.75, 0.25, 0., 0.],
        [0.5, 0.25, 0.125, 0.125], [1., 0., 0., 0.]];
    let joints: [[u32; 4]; 4] = [[0; 4], [1, 3, 0, 0], [2, 0, 3, 1], [3, 0, 0, 0]];
    let mut bytes = Vec::new();
    for i in 0..points.len() {
        bytes.extend(points[i].to_array().into_iter().flat_map(f32::to_le_bytes));
        bytes.extend(weights[i].into_iter().flat_map(f32::to_le_bytes));
        bytes.extend(joints[i].into_iter().flat_map(u32::to_le_bytes));
    }
    let channel = |offset, format, dimension| Field::Struct(Fields(vec![
        ("offset".into(), Field::Int(offset)), ("format".into(), Field::Int(format)),
        ("dimension".into(), Field::Int(dimension)),
    ]));
    let mut channels = vec![Field::Struct(Fields::default()); 14];
    channels[0] = channel(0, 0, 3);
    channels[12] = channel(12, 0, 4);
    channels[13] = channel(28, 10, 4);

    // Node 0 is an unweighted ancestor. The palette order intentionally
    // differs from the hierarchy, and a rotated child inherits shear.
    let bind = [
        (Vec3::new(1.5, 0.8, 1.2), Quat::from_rotation_y(0.4), Vec3::new(2., 3., -8.)),
        (Vec3::ONE, Quat::from_rotation_z(0.31), Vec3::X),
        (Vec3::ONE, Quat::from_rotation_x(-0.6), Vec3::Y),
        (Vec3::ONE, Quat::from_rotation_y(0.7), Vec3::Z),
        (Vec3::ONE, Quat::IDENTITY, -Vec3::Y),
    ];
    let global = |trs: [(Vec3, Quat, Vec3); 5]| {
        let [p, a, b, c, d] = trs.map(|(s, r, t)| Mat4::from_scale_rotation_translation(s, r, t));
        [p * a * b * c, p * a, p * a * d, p * a * b]
    };
    let mesh_bind = Mat4::from_rotation_translation(Quat::from_rotation_x(0.15), Vec3::new(-1., 4., 2.));
    let inverse_bind = global(bind).map(|bone| bone.inverse() * mesh_bind);
    let records = inverse_bind.map(|m| {
        let mut fields = Fields::default();
        for r in 0..4 {
            for c in 0..4 {
                fields.0.push((format!("e{r}{c}"), Field::Float(m.col(c)[r] as f64)));
            }
        }
        Field::Struct(fields)
    });
    let source = Fields(vec![
        ("m_BindPose".into(), Field::Array(records.to_vec())),
        ("m_VertexData".into(), Field::Struct(Fields(vec![
            ("m_VertexCount".into(), Field::Int(4)),
            ("m_Channels".into(), Field::Array(channels)),
            ("m_DataSize".into(), Field::Bytes(bytes)),
        ]))),
        ("m_IndexBuffer".into(), Field::Bytes(vec![2, 0, 0, 0, 1, 0])),
        ("m_SubMeshes".into(), Field::Array(vec![Field::Struct(Fields(vec![
            ("baseVertex".into(), Field::Int(1)), ("indexCount".into(), Field::Int(3)),
        ]))])),
    ]);
    let (mut decoded, _) = crate::unity6::mesh_for_version(&source, &|_| None, "2020.3.33f1")?;
    let delta = Vec3::new(0.5, -0.125, 0.25);
    decoded.blend_shapes.push(BlendShape {
        name: "shape".into(),
        frames: vec![(100., vec![crate::unity6::BlendDelta {
            index: 2, position: delta.to_array(), ..Default::default()
        }])],
    });
    let data = mesh::from_mesh6(&decoded);
    let mut geometry = scene::geometry();
    geometry.rig = Some(Rig {
        nodes: vec![(0, None), (1, Some(0)), (2, Some(1)), (3, Some(2)), (4, Some(1))],
        bones: vec![Some(3), Some(1), Some(4), Some(2)],
        influences: Default::default(),
    });
    let sample = |trs: [(Vec3, Quat, Vec3); 5], weight: f32| {
        let fields = Fields(vec![("m_BlendShapeWeights".into(), Field::Floats(vec![weight]))]);
        geometry.rig.as_ref().unwrap().sample(&fields, data.skin.as_ref().unwrap(), |i| {
            let (s, r, t) = trs[i as usize];
            Ok(NodePose {
                translation: Some(gltf::mirror_point(t.to_array())),
                rotation: Some(gltf::mirror_quat(r.to_array())),
                scale: Some(s.to_array()),
            })
        })
    };
    let glb = scene::textured_triangle(&data, &geometry, Some(&sample(bind, 0.)?))?;
    let model = pbr::load_geometry(&glb, |_| unreachable!())?;
    let ni = model.nodes.iter().position(|n| n.mesh.is_some()).unwrap();
    let prim = &model.meshes[model.nodes[ni].mesh.unwrap()][0];
    assert_eq!(prim.indices, [0, 2, 1]);
    assert_eq!(prim.vertices.len(), 3);
    let mut moved = bind;
    moved[0].0 = Vec3::new(0.7, 1.4, 0.9);
    moved[1].2 += Vec3::Y * 0.14;
    moved[3].1 = Quat::from_rotation_y(-0.3);
    for (trs, weight) in [(bind, 0.), (moved, 0.625)] {
        let bones = global(trs);
        let pose = sample(trs, weight * 100.)?;
        let mut locals = model.nodes.iter().map(|n| n.rest).collect::<Vec<_>>();
        anim::override_nodes(&model, &mut locals, pose.nodes.iter().map(|(k,v)| (k.as_str(),v)));
        let globals = anim::global_pose(&model, &locals);
        let palette = anim::palette(&model, model.nodes[ni].skin.unwrap(), ni, &globals);
        let morph = prim.morphed(|name| pose.morphs.get(name).copied().unwrap_or(0.));
        let vertices = morph.as_ref().unwrap_or(&prim.vertices);
        for (i, src) in [3usize, 1, 2].into_iter().enumerate() {
            let input = points[src] + if src == 2 { delta * weight } else { Vec3::ZERO };
            let mut expected = Vec3::ZERO;
            for lane in 0..4 {
                let j = joints[src][lane] as usize;
                let p = inverse_bind[j].transform_point3(input);
                expected += bones[j].transform_point3(p) * weights[src][lane];
            }
            if weight == 0. {
                assert!(expected.abs_diff_eq(mesh_bind.transform_point3(input), 1e-5));
            }
            let (ids, w) = prim.skin_attrs.as_ref().unwrap()[i];
            let k = anim::skin_matrix(&palette, ids, w).unwrap();
            let deformed = (k * Vec3::from(vertices[i].position).extend(1.)).truncate();
            let actual = globals[ni].transform_point3(deformed);
            expected.x = -expected.x;
            assert!(actual.abs_diff_eq(expected, 1e-5), "source {src}: {actual} vs {expected}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "installed Unity CoreModule"]
fn original_bake_mesh_compensates_scale_only_on_request() -> Result<()> {
    use crate::native::{bind, gfx::MeshData, session};
    use crysirror_dotnet::clr::Value;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let target = match std::env::var("UNITY_FRAMEWORK_TARGET")?.as_str() {
        "win64" => 19,
        "linux64" => 24,
        other => bail!("unsupported standalone probe target {other}"),
    };
    let e = session::empty_engine_for_target(&version, [64, 64], Some(target));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Bake", "Bake.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Renderer", false)?;
    let tr = e.world()?.transform_of(go)?;
    let scale = Vec3::new(2., 3., 4.);
    e.world()?.restore_world_trs(tr, Vec3::new(5., -7., 3.), Quat::from_rotation_y(0.7), scale)?;
    let class = "UnityEngine.SkinnedMeshRenderer";
    let ty = vm.find_type(asm, class)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let rv = e.world()?.wrapper(id)?;
    let mt = vm.find_type(asm, "UnityEngine.Mesh")?;
    let mut new_mesh = |name| -> Result<_> {
        let obj = vm.new_object(&mt)?;
        let mid = bind::material::new_asset(&e, &mut vm, obj, 43, name, Fields::default())?;
        Ok((mid, Value::Object(obj)))
    };
    let (src, source) = new_mesh("source")?;
    let (dst, output) = new_mesh("destination")?;
    let call = |vm: &mut Runtime, name, args: &[Value]| -> Result<()> {
        let token = vm.find_method(asm, class, name, args.len())?;
        let mut argv = vec![rv.clone()];
        argv.extend_from_slice(args);
        vm.invoke(token, &argv)?;
        Ok(())
    };
    let bind_shift = Vec3::new(0.5, -1., 0.);
    for weighted in [true, false] {
        let mut skin = MeshSkin {
            shapes: vec![BlendShape {
                name: "IncreaseZ".into(),
                frames: vec![(100., vec![crate::unity6::BlendDelta {
                    index: 0, position: [0., 0., 2.], ..Default::default()
                }])],
            }],
            ..Default::default()
        };
        let mut bones = Vec::new();
        if weighted {
            skin.joints.push([0; 4]);
            skin.weights.push([1., 0., 0., 0.]);
            skin.bind_poses.push(Mat4::from_translation(bind_shift).to_cols_array());
            bones.push(Field::PPtr(crate::PPtr {
                file_id: props::INSTANCE_FILE, path_id: i64::from(tr),
            }));
        }
        e.gfx()?.store_mesh(src, MeshData {
            positions: vec![Vec3::ONE], skin: Some(std::sync::Arc::new(skin)),
            ..Default::default()
        });
        call(&mut vm, "set_sharedMesh", std::slice::from_ref(&source))?;
        props::update_fields(&e, id, |fields| {
            props::set_field(fields, "m_Bones", Field::Array(bones));
        })?;
        call(&mut vm, "SetBlendShapeWeight", &[Value::I32(0), Value::F32(50.)])?;
        let local = Vec3::new(1., 1., 2.) + if weighted { bind_shift } else { Vec3::ZERO };
        let mut cases = vec![None];
        if vm.find_method(asm, class, "BakeMesh", 2).is_ok() {
            cases.extend([Some(true), Some(false)]);
        }
        for compensate in cases {
            let mut args = vec![output.clone()];
            if let Some(v) = compensate {
                args.push(Value::I32(i32::from(v)));
            }
            call(&mut vm, "BakeMesh", &args)?;
            let baked = mesh::mesh(&e, dst)?;
            let expected = if compensate == Some(true) { local } else { local * scale };
            assert!(baked.skin.is_none());
            assert!(baked.positions[0].abs_diff_eq(expected, 1e-5),
                "weighted={weighted} compensate={compensate:?} {:?} != {expected:?}", baked.positions);
            assert_eq!(mesh::mesh(&e, src)?.positions, [Vec3::ONE]);
        }
    }
    Ok(())
}

/// Compare a captured triangle from generated_pose_crossings to the original
/// mesh without using the GLB palette, the BakeMesh path or vertex remaps.
/// The probe file contains precomputed Unity-space bone world matrices (in
/// renderer order) and the animated samples with their world midpoints.
/// Only for unmodified, triangle-list, four-weight meshes without active morphs.
#[test]
#[ignore = "installed skinned mesh bundles and corresponding pose samples"]
fn installed_source_skin_matches_captured_triangle_midpoints() -> Result<()> {
    use crysirror_core::service::MemoryAssetReader;
    use std::sync::Arc;
    #[derive(serde::Deserialize)]
    struct Probe {
        vertex_count: usize,
        bones: Vec<[f32; 16]>,
        samples: Vec<Sample>,
    }
    #[derive(serde::Deserialize)]
    struct Sample {
        primitive: usize,
        triangle: usize,
        indices: [u32; 3],
        barycentric: [f32; 3],
        midpoint: [f32; 3],
        uv0: [f32; 2],
    }
    let probes: Vec<Probe> = serde_json::from_slice(&std::fs::read(std::env::var("UNITY_SKIN_PROBES")?)?)?;
    ensure!(!probes.is_empty() && probes.iter().all(|p| !p.samples.is_empty()));
    let mut found = vec![false; probes.len()];
    let mut max_delta = 0f32;
    for file in std::env::split_paths(&std::env::var_os("UNITY_SKIN_BUNDLES").context("missing bundle paths")?) {
        let source = Arc::new(MemoryAssetReader(std::fs::read(file)?.into()));
        let bundle = crate::bundle::Bundle::open(source)?;
        for node in bundle.nodes.iter().filter(|n| n.flags & 4 != 0) {
            let f = crate::SerializedFile::open(bundle.reader(node))?;
            for obj in f.objects.iter().filter(|o| o.class_id == 43) {
                let fields = f.decode(obj)?;
                let m = crate::unity6::mesh(&fields, &|p| {
                    bundle.node(crate::unity6::stream_node(p)).map(|n| bundle.reader(n))
                })?;
                'probe: for (i, probe) in probes.iter().enumerate() {
                    if m.positions.len() != probe.vertex_count || m.bind_poses.len() != probe.bones.len() {
                        continue;
                    }
                    let mut worst = 0f32;
                    for sample in &probe.samples {
                        let Some(sub) = m.submeshes.get(sample.primitive) else { continue 'probe };
                        if sub.topology != 0 || sample.triangle >= sub.index_count as usize / 3 {
                            continue 'probe;
                        }
                        let start = sub.first_index as usize;
                        let stop = start + 3 * (sample.triangle + 1);
                        let mut remap = std::collections::HashMap::new();
                        let mut uv = glam::Vec2::ZERO;
                        let mut world = Vec3::ZERO;
                        for (k, &index) in m.indices[start..stop].iter().enumerate() {
                            let v = index as usize + sub.base_vertex as usize;
                            let next = remap.len() as u32;
                            let glb = *remap.entry(v).or_insert(next);
                            if k < 3 * sample.triangle { continue; }
                            let corner = [0, 2, 1][k % 3];
                            if sample.indices[corner] != glb { continue 'probe; }
                            let factor = sample.barycentric[corner];
                            let [u, v0] = m.uv[0][v];
                            uv += glam::Vec2::new(u, 1. - v0) * factor;
                            let point = Vec3::from_array(m.positions[v]);
                            for (&joint, &weight) in m.joints[v].iter().zip(&m.weights[v]) {
                                if weight == 0. { continue; }
                                let j = joint as usize;
                                let local = Mat4::from_cols_array(&m.bind_poses[j]).transform_point3(point);
                                let posed = Mat4::from_cols_array(&probe.bones[j]).transform_point3(local);
                                world += posed * weight * factor;
                            }
                        }
                        if !uv.abs_diff_eq(sample.uv0.into(), 1e-5) { continue 'probe; }
                        worst = worst.max(Vec3::from(gltf::mirror_point(world.to_array())).distance(sample.midpoint.into()));
                    }
                    eprintln!("source skin probe {i}: {} triangles, max world error {worst}", probe.samples.len());
                    ensure!(!found[i], "ambiguous source mesh for probe {i}");
                    found[i] = true;
                    max_delta = max_delta.max(worst);
                }
            }
        }
    }
    ensure!(found.iter().all(|&v| v), "matching topology and UVs: {found:?}");
    ensure!(max_delta < 1e-4, "source skin world error {max_delta}");
    Ok(())
}
