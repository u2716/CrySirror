// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::managed::Value as Field;
use crate::native::bind::{core, physics::member};
use crysirror_dotnet::clr::value::ManagedByRef;

fn frame(engine: Mat4) -> Published {
    Published {
        system: crysirror_vfx::SystemSpec::default(),
        engine,
        unity: Mat4::IDENTITY,
        local: true,
    }
}

#[test]
fn independent_anchor_preserves_simulation_coordinates_without_accumulating_motion() -> R<()> {
    let initial =
        Mat4::from_rotation_translation(Quat::from_rotation_z(0.15), Vec3::new(7., 3., -2.));
    let emitter =
        Mat4::from_rotation_translation(Quat::from_rotation_x(0.45), Vec3::new(-4., 8., 2.));
    let mut f = frame(emitter);
    let anchor = Anchor::new(1, initial, emitter)?;
    anchor.apply(&mut f, initial)?;
    let position = Vec3::new(1., -2., 5.);
    let velocity = Vec3::new(-3., 4., -5.);
    let p = engine_point(&f, position, true);
    let v = engine_point(&f, velocity, false);
    let moved = Mat4::from_scale_rotation_translation(
        Vec3::new(1.5, 0.5, 2.),
        Quat::from_rotation_y(0.75),
        Vec3::new(-5., 1., 7.),
    );
    for matrix in [moved, initial, moved] {
        anchor.apply(&mut f, matrix)?;
        assert!(unity_point(&f, p, true).abs_diff_eq(position, 2e-5));
        assert!(unity_point(&f, v, false).abs_diff_eq(velocity, 2e-5));
        let render_to_world = mirror() * f.engine;
        assert!(
            render_to_world
                .transform_point3(p)
                .abs_diff_eq(matrix.transform_point3(position), 2e-5)
        );
        assert!(
            render_to_world
                .transform_vector3(v)
                .abs_diff_eq(matrix.transform_vector3(velocity), 2e-5)
        );
    }
    assert!(anchor.apply(&mut f, Mat4::from_scale(Vec3::X)).is_err());
    assert!(Anchor::new(2, Mat4::ZERO, emitter).is_err());
    Ok(())
}

#[test]
fn shape_birth_maps_translation_once_and_velocity_never_receives_it() {
    let m = Mat4::from_rotation_translation(
        Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
        Vec3::new(10., 3., 7.),
    );
    let spec = crysirror_vfx::SystemSpec::default();
    let em = spec.emitters[0].compile(&spec.parameters).unwrap();
    for offset in [false, true] {
        let mut row =
            crysirror_vfx::spawn_particle(&em, 1, Mat4::IDENTITY.to_cols_array_2d()).unwrap();
        row.position = Vec3::X.to_array();
        row.velocity = Vec3::Y.to_array();
        map_birth(&mut row, m, offset);
        let expected = if offset {
            Vec3::Y
        } else {
            Vec3::new(10., 4., 7.)
        };
        assert!(Vec3::from(row.position).abs_diff_eq(expected, 1e-5));
        assert_eq!(row.previous_position, row.position);
        assert!(Vec3::from(row.velocity).abs_diff_eq(-Vec3::X, 1e-5));
    }
}

fn transform(e: &Shared, vm: &mut Runtime, name: &str) -> R<i32> {
    let go = core::create_game_object(e, vm, None, name, false)?;
    e.world()?.transform_of(go)
}

fn reference(id: i32) -> Field {
    Field::PPtr(crate::PPtr {
        file_id: props::INSTANCE_FILE,
        path_id: id.into(),
    })
}

#[test]
#[ignore = "requires original Mono ParticleSystem.MainModule with customSimulationSpace"]
fn original_custom_space_moves_world_trail_but_not_managed_positions() -> anyhow::Result<()> {
    let (e, mut vm, ps, id) = module_tests::system()?;
    let owner = e.world()?.wrapper(id)?;
    let target = transform(&e, &mut vm, "Anchor")?;
    let target_object = e.world()?.wrapper(target)?;
    e.world()?.set_local_position(target, Vec3::X * 2.)?;
    props::update_fields(&e, id, |f| {
        props::set_field(f, "moveWithCustomTransform", reference(target));
        props::set_field(f, "TrailModule.enabled", Field::Bool(true));
        props::set_field(f, "TrailModule.mode", Field::Int(0));
        props::set_field(f, "TrailModule.worldSpace", Field::Bool(true));
        props::set_field(f, "TrailModule.minVertexDistance", Field::Float(0.01));
        props::set_field(f, "TrailModule.ratio", Field::Float(1.));
    })?;
    let api = "UnityEngine.ParticleSystem+MainModule";
    let getter = vm.find_method(ps.assembly, PS, "get_main", 0)?;
    let main = vm.invoke(getter, std::slice::from_ref(&owner))?.unwrap();
    let ty = vm.runtime_type(&main)?;
    let boxed = vm.box_value(main, &ty)?.as_object()?;
    let _held = vm.root(boxed)?;
    let receiver = Value::ByRef(ManagedByRef::Boxed(boxed));
    let anchor = vm.find_method(ps.assembly, api, "get_customSimulationSpace", 0)?;
    let set_anchor = vm.find_method(ps.assembly, api, "set_customSimulationSpace", 1)?;
    let set_mode = vm.find_method(ps.assembly, api, "set_simulationSpace", 1)?;
    assert_eq!(
        vm.invoke(anchor.clone(), std::slice::from_ref(&receiver))?,
        Some(target_object)
    );
    vm.invoke(set_mode, &[receiver.clone(), Value::I32(2)])?;
    let ty = particle_layout(&e, &mut vm)?.ty;
    let array_ty = vm.sz_array_type(&ty)?;
    let int = vm.builtin("System.Int32");
    let set = vm.find_method_by_signature(&ps, "SetParticles", &[array_ty.clone(), int])?;
    let get = vm.find_method_by_signature(&ps, "GetParticles", &[array_ty])?;
    let Value::Struct(mut particle) = vm.default_value(&ty)? else {
        unreachable!()
    };
    let point = Vec3::X * 2.;
    let speed = Vec3::new(3., -1., 0.);
    for (name, v) in [("m_Position", point), ("m_Velocity", speed)] {
        let value = e.layouts.new_vec3(&mut vm, v)?;
        set_struct_field(&mut vm, &mut particle, &ty, name, value)?;
    }
    for name in ["m_Lifetime", "m_StartLifetime"] {
        set_struct_field(&mut vm, &mut particle, &ty, name, Value::F32(3.))?;
    }
    let array = vm.new_array(ty, vec![Value::Struct(particle)])?;
    let _root = vm.root(array)?;
    let args = [owner, Value::Object(array), Value::I32(1)];
    vm.invoke(set, &args)?;
    let data = trails::snapshot(&e, &mut vm, id)?.unwrap();
    assert_eq!(data.counts, [1]);
    let origin = Vec3::from_slice(&data.positions[0]);
    assert!(origin.abs_diff_eq(Vec3::X * 4., 1e-5));
    e.world()?
        .set_local_position(target, Vec3::new(10., 1., 0.))?;
    e.world()?
        .set_local_rotation(target, Quat::from_rotation_z(std::f32::consts::FRAC_PI_2))?;
    set_playback(&e, id, |p| {
        p.paused = true;
        p.paused_time = 0.25;
    })?;
    let data = trails::snapshot(&e, &mut vm, id)?.unwrap();
    assert_eq!(data.counts, [2]);
    assert!(Vec3::from_slice(&data.positions[1]).abs_diff_eq(Vec3::new(10., 3., 0.), 1e-5));
    assert!(Vec3::from_slice(&data.positions[0]).abs_diff_eq(origin, 1e-5));
    assert_eq!(vm.invoke(get, &args[..2])?, Some(Value::I32(1)));
    let row = vm.array_values(&args[1])?[0].clone();
    for (name, expected) in [("m_Position", point), ("m_Velocity", speed)] {
        let v = member(&vm, &row, name)?;
        assert!(e.layouts.vec3(&mut vm, &v)?.abs_diff_eq(expected, 1e-5));
    }
    assert!(published_frame(&e, id)?.is_none());
    let other = transform(&e, &mut vm, "Another anchor")?;
    let object = e.world()?.wrapper(other)?;
    vm.invoke(set_anchor.clone(), &[receiver.clone(), object.clone()])?;
    assert_eq!(
        vm.invoke(anchor, std::slice::from_ref(&receiver))?,
        Some(object)
    );
    assert_eq!(
        particle_io_frame(&e, &mut vm, id)?.unity,
        e.world()?.world_matrix(other)?
    );
    vm.invoke(set_anchor, &[receiver, Value::Null])?;
    assert!(particle_io_frame(&e, &mut vm, id).is_err());
    Ok(())
}

#[test]
#[ignore = "requires original Mono ParticleSystem and Transform"]
fn contact_uses_the_updated_custom_frame_and_returns_local_velocity() -> anyhow::Result<()> {
    let (e, mut vm, _, id) = module_tests::system()?;
    let target = transform(&e, &mut vm, "Anchor")?;
    let plane = transform(&e, &mut vm, "Plane")?;
    e.world()?.set_local_position(target, Vec3::Y * 4.)?;
    props::update_fields(&e, id, |f| {
        props::set_field(f, "moveWithTransform", Field::Int(2));
        props::set_field(f, "moveWithCustomTransform", reference(target));
        props::set_field(f, "CollisionModule.enabled", Field::Bool(true));
        props::set_field(f, "CollisionModule.type", Field::Int(0));
        props::set_field(
            f,
            "CollisionModule.m_Planes",
            Field::Array(vec![reference(plane)]),
        );
        props::set_field(f, "CollisionModule.radiusScale", Field::Float(0.));
        props::set_field(f, "CollisionModule.m_Bounce", Field::Float(0.5));
    })?;
    let frame = particle_io_frame(&e, &mut vm, id)?;
    let spec = crysirror_vfx::SystemSpec::default();
    let em = spec.emitters[0].compile(&spec.parameters)?;
    let mut row = crysirror_vfx::spawn_particle(&em, 1, Mat4::IDENTITY.to_cols_array_2d())?;
    row.position = engine_point(&frame, Vec3::X, true).to_array();
    row.previous_position = row.position;
    row.velocity = engine_point(&frame, -Vec3::X * 120., false).to_array();
    row.lifetime = 3.;
    let epoch = playback(&e, id)?.restarts;
    e.particles()?.explicit.insert(id, (epoch, 1, vec![row]));
    e.particles()?.explicit_time.insert(id, 0.);
    e.world()?.set_local_position(target, Vec3::X * 6.)?;
    e.world()?
        .set_local_rotation(target, Quat::from_rotation_z(std::f32::consts::FRAC_PI_2))?;
    set_playback(&e, id, |p| {
        p.paused = true;
        p.paused_time = 1. / 60.;
    })?;
    collision::advance(&e, &mut vm, id)?;
    let after = particle_io_frame(&e, &mut vm, id)?;
    let particle = live(&e, id)?.remove(0);
    let v = unity_point(&after, particle.velocity.into(), false);
    assert!(v.abs_diff_eq(Vec3::X * 60., 1e-4), "{v:?}");
    let local = unity_point(&after, particle.position.into(), true);
    assert!(
        after
            .unity
            .transform_point3(local)
            .abs_diff_eq(Vec3::X * 6., 1e-4)
    );
    Ok(())
}
