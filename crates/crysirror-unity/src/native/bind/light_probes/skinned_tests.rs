// SPDX-License-Identifier: MPL-2.0
use super::*;

#[test]
#[ignore = "installed Unity CoreModule"]
fn installed_skinned_probe_tracks_root_and_deformation() -> anyhow::Result<()> {
    use crate::managed::Value as F;
    use crate::native::{
        bind::{self, mesh, renderer},
        gfx::{MeshData, MeshSkin},
        session,
    };
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        Some(24),
    );
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Bounds", "Bounds.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Skin", false)?;
    let ty = vm.find_type(asm, "UnityEngine.SkinnedMeshRenderer")?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let rv = e.world()?.wrapper(id)?;
    let root_go = bind::core::create_game_object(&e, &mut vm, None, "Root", false)?;
    let root = e.world()?.transform_of(root_go)?;
    let ref_root = e.world()?.wrapper(root)?;
    let invoke = |vm: &mut Runtime, name: &str, args: &[Value]| -> anyhow::Result<Option<Value>> {
        let method = vm.find_method(asm, "UnityEngine.SkinnedMeshRenderer", name, args.len())?;
        let mut argv = vec![rv.clone()];
        argv.extend_from_slice(args);
        Ok(vm.invoke(method, &argv)?)
    };
    invoke(&mut vm, "set_rootBone", std::slice::from_ref(&ref_root))?;
    assert_eq!(
        invoke(&mut vm, "get_rootBone", &[])?,
        Some(ref_root.clone())
    );
    e.world()?
        .set_local_position(root, Vec3::new(0.25, 0.1, 0.1))?;
    let bounds = vm.find_method(asm, "UnityEngine.Renderer", "get_bounds", 0)?;
    let read = |vm: &mut Runtime| -> anyhow::Result<(Vec3, Vec3)> {
        let b = vm
            .invoke(bounds.clone(), std::slice::from_ref(&rv))?
            .unwrap();
        Ok(mesh::read_bounds(&e, vm, &b)?)
    };
    let probes = Probes {
        positions: vec![Vec3::X, Vec3::Y, Vec3::Z, Vec3::ZERO],
        coefficients: vec![[1.; 27], [0.; 27], [0.; 27], [0.; 27]],
        occlusion: [0., 1., 1., 1.]
            .map(|v| [(v, 2), (0., -1), (0., -1), (0., -1)])
            .to_vec(),
        tets: vec![Tet {
            indices: [0, 1, 2, 3],
            neighbors: [-1; 4],
            matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.],
        }],
        rays: Vec::new(),
        hints: Mutex::default(),
    };
    let check = |vm: &mut Runtime, x: f32| -> anyhow::Result<()> {
        let (sh, mask) = probes.sample_renderer(&e, vm, id)?.unwrap();
        let value = sh[0];
        assert!((value - x).abs() < 1e-5, "probe {value} expected {x}");
        assert_eq!([mask[0], mask[1], mask[3]], [1.; 3]);
        assert!((mask[2] - (1. - x)).abs() < 1e-5, "mask {mask:?} at {x}");
        Ok(())
    };
    let b = Fields(vec![
        ("m_Center".into(), F::Floats(vec![0.125, 0., 0.])),
        ("m_Extent".into(), F::Floats(vec![0.25, 0.125, 0.0625])),
    ]);
    props::update_fields(&e, id, |f| {
        props::set_field(f, "m_AABB", F::Struct(b));
        props::set_field(f, "m_LightProbeUsage", F::Int(1));
    })?;
    check(&mut vm, 0.375)?;
    e.world()?.set_local_rotation(
        root,
        glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
    )?;
    let (center, extent) = read(&mut vm)?;
    assert!(
        center.distance(Vec3::new(0.25, 0.225, 0.1)) < 1e-5,
        "{center:?}"
    );
    assert!(extent.distance(Vec3::new(0.125, 0.25, 0.0625)) < 1e-5);
    check(&mut vm, 0.25)?;
    e.world()?.set_local_rotation(root, glam::Quat::IDENTITY)?;
    let fixed = (Vec3::new(0.5, 0.1, 0.1), Vec3::splat(0.1));
    renderer::override_bounds(&e, id, true, Some(fixed))?;
    check(&mut vm, 0.5)?;
    props::set_object(&e, id, "m_ProbeAnchor", &ref_root)?;
    check(&mut vm, 0.25)?;
    props::set_object(&e, id, "m_ProbeAnchor", &Value::Null)?;
    renderer::override_bounds(&e, id, true, None)?;
    let mt = vm.find_type(asm, "UnityEngine.Mesh")?;
    let obj = vm.new_object(&mt)?;
    let mid = bind::material::new_asset(&e, &mut vm, obj, 43, "mesh", Fields::default())?;
    let data = MeshData {
        positions: vec![Vec3::ZERO, Vec3::X * 0.25],
        skin: Some(std::sync::Arc::new(MeshSkin {
            weight_layout: None,
            packed_weights: Default::default(),
            joints: vec![[0; 4]; 2],
            weights: vec![[1., 0., 0., 0.]; 2],
            bind_poses: vec![glam::Mat4::IDENTITY.to_cols_array()],
            shapes: vec![crate::unity6::BlendShape {
                name: "Extend".into(),
                frames: vec![(
                    100.,
                    vec![crate::unity6::BlendDelta {
                        index: 1,
                        position: [0.25, 0., 0.],
                        ..Default::default()
                    }],
                )],
            }],
        })),
        ..Default::default()
    };
    e.gfx()?.store_mesh(mid, data);
    invoke(&mut vm, "set_sharedMesh", &[Value::Object(obj)])?;
    assert_eq!(
        invoke(&mut vm, "get_sharedMesh", &[])?,
        Some(Value::Object(obj))
    );
    props::update_fields(&e, id, |f| {
        props::set_field(
            f,
            "m_Bones",
            F::Array(vec![F::PPtr(crate::PPtr {
                file_id: props::INSTANCE_FILE,
                path_id: i64::from(root),
            })]),
        );
        props::set_field(f, "m_UpdateWhenOffscreen", F::Bool(true));
    })?;
    let set = |vm: &mut Runtime, i, w| -> anyhow::Result<()> {
        invoke(vm, "SetBlendShapeWeight", &[Value::I32(i), Value::F32(w)])?;
        Ok(())
    };
    let get = |vm: &mut Runtime, i| invoke(vm, "GetBlendShapeWeight", &[Value::I32(i)]);
    set(&mut vm, 0, 100.)?;
    for i in [-1, 1, i32::MAX] {
        set(&mut vm, i, -12.)?;
        assert_eq!(get(&mut vm, i)?, Some(Value::F32(0.)));
        assert_eq!(get(&mut vm, 0)?, Some(Value::F32(100.)));
    }
    let baked = crate::native::render::static_world::bake_mesh(
        &e,
        &mut vm,
        id,
        (*mesh::mesh(&e, mid)?).clone(),
        true,
    )?;
    assert!(baked.positions[1].distance(Vec3::new(0.75, 0.1, 0.1)) < 1e-5);
    check(&mut vm, 0.5)?;
    assert_eq!(read(&mut vm)?.1, Vec3::X * 0.25);
    e.world()?
        .set_local_position(root, Vec3::new(0.125, 0.1, 0.1))?;
    check(&mut vm, 0.375)?;
    set(&mut vm, 0, -20.)?;
    assert_eq!(get(&mut vm, 0)?, Some(Value::F32(-20.)));
    set(&mut vm, 0, 0.)?;
    check(&mut vm, 0.25)?;
    set(&mut vm, 0, 87.)?;
    invoke(&mut vm, "set_sharedMesh", &[Value::Null])?;
    assert_eq!(get(&mut vm, 0)?, Some(Value::F32(0.)));
    assert_eq!(invoke(&mut vm, "get_sharedMesh", &[])?, Some(Value::Null));
    invoke(&mut vm, "set_rootBone", &[Value::Null])?;
    assert_eq!(invoke(&mut vm, "get_rootBone", &[])?, Some(Value::Null));
    Ok(())
}
