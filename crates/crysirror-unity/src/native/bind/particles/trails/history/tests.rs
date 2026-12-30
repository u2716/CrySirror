// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::managed::Value as Field;
use glam::Quat;

fn frame(local: bool, unity: Mat4) -> Published {
    let engine = Mat4::from_rotation_translation(
        Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        Vec3::new(-3., 7., -2.),
    );
    Published {
        local,
        unity,
        engine,
        system: crysirror_vfx::SystemSpec::default(),
    }
}

fn particle(frame: &Published, id: u64, point: Vec3) -> Particle {
    let position = engine_point(frame, point, true).to_array();
    Particle {
        id,
        position,
        previous_position: position,
        velocity: [0.; 3],
        lifetime: 2.,
        age: 0.,
        size: [1.; 2],
        color: [0.75, 0.5, 0.25, 0.125],
        rotation: 0.,
        ribbon_id: 0,
    }
}

fn module(die_with_particles: bool) -> Fields {
    Fields(vec![
        ("dieWithParticles".into(), Field::Bool(die_with_particles)),
        ("ratio".into(), Field::Float(1.)),
        ("minVertexDistance".into(), Field::Float(0.2)),
        (
            "lifetime".into(),
            Field::Struct(Fields(vec![
                ("scalar".into(), Field::Float(0.5)),
                ("minMaxState".into(), Field::Int(0)),
            ])),
        ),
    ])
}

#[test]
fn dead_strips_keep_expiring_without_stealing_a_reused_seed() -> R<()> {
    let f = frame(false, Mat4::IDENTITY);
    let m = module(false);
    let mut h = History::default();
    for x in [0., 0.25, 0.5] {
        let p = particle(&f, 23, Vec3::X * x);
        h.update(&m, &f, None, vec![p], x as f64)?;
    }
    let old = h.data.clone();
    h.update(&m, &f, None, vec![], 0.75)?;
    assert_eq!(h.data.counts, [3]);
    let mut replacement = particle(&f, 23, Vec3::Y * 9.);
    replacement.color = [1.; 4];
    h.update(&m, &f, None, vec![replacement.clone()], 1.)?;
    assert_eq!(h.data.counts, [1, 3]);
    assert_eq!(h.data.positions[0], [0., 9., 0., 1.]);
    assert_eq!(h.data.positions[4..7], old.positions[..3]);
    assert_eq!(h.tracks[0].particle.color, [1.; 4]);
    assert_eq!(h.tracks[1].particle.color, [0.75, 0.5, 0.25, 0.125]);
    h.update(&m, &f, None, vec![replacement.clone()], 1.375)?;
    assert_eq!(h.data.counts, [1, 2]);
    h.update(&m, &f, None, vec![replacement], 1.625)?;
    assert_eq!(h.data.counts, [1, 0]);
    assert_eq!(old.counts, [3]);
    h.update(&module(true), &f, None, vec![], 1.75)?;
    assert_eq!(h.data.counts, [0, 0]);
    assert_eq!(h.particles().count(), 0);
    Ok(())
}

#[test]
fn local_points_and_velocities_round_trip_while_world_trails_keep_each_pose() -> R<()> {
    let initial = Mat4::from_scale_rotation_translation(
        Vec3::new(2., 3., 1.5),
        Quat::from_rotation_z(0.7),
        Vec3::new(10., -5., 3.),
    );
    let moved = Mat4::from_translation(Vec3::Y * 6.) * initial;
    let position = Vec3::new(2., 3., -4.);
    let velocity = Vec3::new(-1., 7., 0.);
    for local in [false, true] {
        let f = frame(local, initial);
        for (v, point) in [(position, true), (velocity, false)] {
            let value = engine_point(&f, v, point);
            assert!(unity_point(&f, value, point).abs_diff_eq(v, 1e-5));
        }
        let mut h = History::default();
        let p = particle(&f, 18, position);
        for (i, matrix) in [initial, moved].into_iter().enumerate() {
            h.update(
                &module(true),
                &f,
                local.then_some(matrix),
                vec![p.clone()],
                i as f64 * 0.5,
            )?;
            let expected = if local {
                matrix.transform_point3(position)
            } else {
                position
            };
            let at = h.data.front[0] as usize;
            assert!(Vec3::from_slice(&h.data.positions[at]).abs_diff_eq(expected, 1e-5));
        }
        assert_eq!(h.data.counts, [if local { 2 } else { 1 }]);
    }
    Ok(())
}

#[test]
#[ignore = "requires original Mono ParticleSystem.GetTrails and Particle[] methods"]
fn original_particle_array_edits_sample_trails_before_a_render_pass() -> anyhow::Result<()> {
    use crate::native::bind::particles::module_tests;
    use crysirror_dotnet::clr::value::ManagedByRef;
    let (e, mut vm, ps, id) = module_tests::system()?;
    let owner = e.world()?.wrapper(id)?;
    let transform = {
        let w = e.world()?;
        w.transform_of(w.owner(id)?)?
    };
    e.world()?
        .set_local_position(transform, Vec3::new(10., 0., 0.))?;
    props::update_fields(&e, id, |f| {
        props::set_field(f, "moveWithTransform", Field::Int(0));
        props::set_field(f, "TrailModule", Field::Struct(module(true)));
        props::set_field(f, "TrailModule.enabled", Field::Bool(true));
        props::set_field(f, "TrailModule.worldSpace", Field::Bool(true));
        props::set_field(f, "TrailModule.sizeAffectsLifetime", Field::Bool(true));
        props::set_field(f, "SizeModule.enabled", Field::Bool(true));
        props::set_field(f, "SizeModule.curve.minMaxState", Field::Int(0));
        props::set_field(f, "SizeModule.curve.scalar", Field::Float(0.25));
    })?;
    let ty = particle_layout(&e, &mut vm)?.ty;
    let array_ty = vm.sz_array_type(&ty)?;
    let set = vm.find_method_by_signature(&ps, "SetParticles", std::slice::from_ref(&array_ty))?;
    let get = vm.find_method_by_signature(&ps, "GetParticles", &[array_ty])?;
    let trails = vm.find_method(ps.assembly, PS, "GetTrails", 0)?;
    let value = vm.default_value(&ty)?;
    let Value::Struct(mut row) = value.clone() else {
        unreachable!()
    };
    let array = vm.new_array(ty.clone(), vec![value])?;
    let _root = vm.root(array)?;
    let args = [owner.clone(), Value::Object(array)];
    for name in ["m_Lifetime", "m_StartLifetime"] {
        set_struct_field(&mut vm, &mut row, &ty, name, Value::F32(2.))?;
    }
    set_struct_field(&mut vm, &mut row, &ty, "m_RandomSeed", Value::I32(47))?;
    let size = e.layouts.new_vec3(&mut vm, Vec3::splat(8.))?;
    set_struct_field(&mut vm, &mut row, &ty, "m_StartSize", size)?;
    let velocity = Vec3::new(-1., 3., 2.);
    let v = e.layouts.new_vec3(&mut vm, velocity)?;
    set_struct_field(&mut vm, &mut row, &ty, "m_Velocity", v)?;
    for i in 0..2 {
        let position = Vec3::new(3. + i as f32, 0., 1.);
        let pos = e.layouts.new_vec3(&mut vm, position)?;
        set_struct_field(&mut vm, &mut row, &ty, "m_Position", pos)?;
        vm.write_byref(
            &ManagedByRef::ArrayElement { array, index: 0 },
            Value::Struct(row.clone()),
        )?;
        vm.invoke(set.clone(), &args)?;
        let data = vm
            .invoke(trails.clone(), std::slice::from_ref(&owner))?
            .unwrap();
        let points = member(&vm, &data, "positions")?.as_object()?;
        let counts = member(&vm, &data, "positionCounts")?.as_object()?;
        assert_eq!(vm.list_values(counts)?, vec![Value::I32(i as i32 + 1)]);
        let point = vm.list_values(points)?[i].clone();
        let xyz = e.layouts.vec4(&mut vm, &point)?.truncate();
        assert!(xyz.abs_diff_eq(position + Vec3::X * 10., 1e-5));
        assert_eq!(e.particles()?.trails[&id].tracks[0].life, 2.);
        assert_eq!(vm.invoke(get.clone(), &args)?, Some(Value::I32(1)));
        let result = vm.array_values(&args[1])?[0].clone();
        for (name, expected) in [
            ("m_Position", position),
            ("m_Velocity", velocity),
            ("m_StartSize", Vec3::splat(8.)),
        ] {
            let v = member(&vm, &result, name)?;
            assert!(e.layouts.vec3(&mut vm, &v)?.abs_diff_eq(expected, 1e-5));
        }
    }
    assert!(published_frame(&e, id)?.is_none());
    Ok(())
}

#[test]
#[ignore = "requires original Mono ParticleSystem.TrailModule"]
fn original_trail_multipliers_share_their_curves() -> anyhow::Result<()> {
    use crate::native::bind::particles::module_tests;
    use crysirror_dotnet::clr::value::ManagedByRef;
    let (e, mut vm, ps, id) = module_tests::system()?;
    let owner = e.world()?.wrapper(id)?;
    let get_module = vm.find_method(ps.assembly, PS, "get_trails", 0)?;
    let module = vm.invoke(get_module, &[owner])?.unwrap();
    let ty = vm.runtime_type(&module)?;
    let obj = vm.box_value(module, &ty)?.as_object()?;
    let _held = vm.root(obj)?;
    let receiver = Value::ByRef(ManagedByRef::Boxed(obj));
    let api = "UnityEngine.ParticleSystem+TrailModule";
    let curve_ty = e.managed_type(&vm, "UnityEngine.ParticleSystem+MinMaxCurve")?;
    for (prop, scale) in [("lifetime", 0.375), ("widthOverTrail", 2.25)] {
        let curve = min_max_curve(
            &e,
            &mut vm,
            &curve_ty,
            &Fields(vec![
                ("minMaxState".into(), Field::Int(0)),
                ("scalar".into(), Field::Float(3.25)),
            ]),
        )?;
        let set = vm.find_method(ps.assembly, api, &format!("set_{prop}"), 1)?;
        let get = vm.find_method(ps.assembly, api, &format!("get_{prop}"), 0)?;
        let set_scale = vm.find_method(ps.assembly, api, &format!("set_{prop}Multiplier"), 1)?;
        let get_scale = vm.find_method(ps.assembly, api, &format!("get_{prop}Multiplier"), 0)?;
        vm.invoke(set, &[receiver.clone(), curve])?;
        assert_eq!(
            vm.invoke(get_scale, std::slice::from_ref(&receiver))?,
            Some(Value::F32(3.25))
        );
        vm.invoke(set_scale, &[receiver.clone(), Value::F32(scale)])?;
        let read = vm.invoke(get, std::slice::from_ref(&receiver))?.unwrap();
        assert_eq!(member(&vm, &read, "m_ConstantMax")?, Value::F32(scale));
        let fields = effective_fields(&e, &mut vm, id)?;
        let v = fields.fields("TrailModule").unwrap().fields(prop).unwrap();
        assert_eq!(v.float("scalar"), Some(f64::from(scale)));
    }
    Ok(())
}
