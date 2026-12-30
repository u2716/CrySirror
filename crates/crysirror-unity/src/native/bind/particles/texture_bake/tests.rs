// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::bind::core;

#[test]
#[ignore = "requires original Mono ParticleSystemRenderer.BakeMesh"]
fn moving_custom_transform_agrees_across_mesh_and_texture_streams() -> anyhow::Result<()> {
    let (e, mut vm, _, id) = module_tests::system()?;
    let go = e.world()?.owner(id)?;
    let renderer = e.managed_type(&vm, RENDERER)?;
    let rid = core::add_component(&e, &mut vm, go, &renderer)?;
    let camera = e.managed_type(&vm, "UnityEngine.Camera")?;
    let cid = core::add_component(&e, &mut vm, go, &camera)?;
    let mesh_ty = e.managed_type(&vm, "UnityEngine.Mesh")?;
    let object = vm.new_object(&mesh_ty)?;
    let mid = material::new_asset(
        &e,
        &mut vm,
        object,
        43,
        "Baked particles",
        Fields::default(),
    )?;
    let other = core::create_game_object(&e, &mut vm, None, "Particle anchor", false)?;
    let anchor = e.world()?.transform_of(other)?;
    let emitter = e.world()?.transform_of(go)?;
    e.world()?.set_local_position(emitter, Vec3::X * 4.)?;
    let world = e.world()?.world_matrix(emitter)?;
    props::update_fields(&e, id, |f| {
        props::set_field(f, "moveWithTransform", managed::Value::Int(2));
        props::set_field(
            f,
            "moveWithCustomTransform",
            managed::Value::PPtr(crate::PPtr {
                file_id: props::INSTANCE_FILE,
                path_id: anchor.into(),
            }),
        );
    })?;
    props::update_fields(&e, rid, |f| {
        props::set_field(f, "m_RenderMode", managed::Value::Int(0));
        props::set_field(
            f,
            "m_VertexStreams",
            managed::Value::Bytes(vec![0, 10, 19, 20]),
        );
    })?;
    let frame = particle_io_frame(&e, &mut vm, id)?;
    let em = frame.system.emitters[0].compile(&frame.system.parameters)?;
    let mut row = crysirror_vfx::spawn_particle(&em, 4, Mat4::IDENTITY.to_cols_array_2d())?;
    row.position = engine_point(&frame, Vec3::X * 2., true).to_array();
    row.velocity = engine_point(&frame, Vec3::Y * 3., false).to_array();
    row.previous_position = row.position;
    row.size = [1., 3.];
    row.lifetime = 2.;
    let epoch = playback(&e, id)?.restarts;
    e.particles()?.explicit.insert(id, (epoch, 1, vec![row]));
    e.world()?.set_local_position(anchor, Vec3::X * 10.)?;
    e.world()?.set_local_rotation(
        anchor,
        glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
    )?;
    let boolean = vm.builtin("System.Boolean");
    let old = vm.find_method_by_signature(
        &renderer,
        "BakeMesh",
        &[mesh_ty.clone(), camera.clone(), boolean],
    )?;
    let mut methods = vec![(old.clone(), 0), (old, 1)];
    if let Ok(options) = e.managed_type(&vm, "UnityEngine.ParticleSystemBakeMeshOptions") {
        let method =
            vm.find_method_by_signature(&renderer, "BakeMesh", &[mesh_ty, camera, options])?;
        methods.extend([(method.clone(), 2), (method, 3)]);
    }
    for (method, bits) in methods {
        let expected = Vec3::new(if bits & 2 == 0 { 6. } else { 10. }, 2., 0.);
        let args = {
            let w = e.world()?;
            [
                w.wrapper(rid)?,
                Value::Object(object),
                w.wrapper(cid)?,
                Value::I32(bits),
            ]
        };
        vm.invoke(method, &args)?;
        let mesh = mesh::mesh(&e, mid)?;
        assert_eq!(mesh.positions.len(), 4);
        assert!(((mesh.positions[0] + mesh.positions[2]) * 0.5).abs_diff_eq(expected, 1e-5));
        let data = particles(&e, &mut vm, id, rid, world, glam::Quat::IDENTITY, bits | 8)?;
        assert_eq!(data.stride, 10);
        assert_eq!(data.vertices.len(), 10);
        assert!(Vec3::from_slice(&data.vertices).abs_diff_eq(expected, 1e-5));
        assert!(Vec3::from_slice(&data.vertices[3..]).abs_diff_eq(expected, 1e-5));
        assert!(Vec3::from_slice(&data.vertices[6..]).abs_diff_eq(-Vec3::X * 3., 1e-5));
        assert!((data.vertices[9] - 3.).abs() < 1e-5);
    }
    assert!(published_frame(&e, id)?.is_none());
    Ok(())
}
