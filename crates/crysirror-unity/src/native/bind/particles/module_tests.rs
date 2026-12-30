// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{
    bind::{self, core, physics::member},
    session,
};

pub(super) fn system() -> anyhow::Result<(Shared, Runtime, TypeHandle, i32)> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let split = dir.join("UnityEngine.ParticleSystemModule.dll").is_file();
    for name in [
        "mscorlib",
        "netstandard",
        "UnityEngine",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule",
        "UnityEngine.ParticleSystemModule",
    ] {
        if name == "UnityEngine" && split {
            continue;
        }
        let path = dir.join(format!("{name}.dll"));
        if path.is_file() {
            vm.load_assembly(&std::fs::read(path)?)?;
        }
    }
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [80, 45],
        Some(bind::x64_framework_target()?),
    );
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Particles", "Particles.unity", 0);
    e.world()?.scene_mut(scene).unwrap().loaded = true;
    e.world()?.active_scene = scene;
    let emitter = core::create_game_object(&e, &mut vm, None, "Emitter", false)?;
    let ps = e.managed_type(&mut vm, PS)?;
    let id = core::add_component(&e, &mut vm, emitter, &ps)?;

    Ok((e, vm, ps, id))
}

#[test]
#[ignore = "requires original Unity Mono ParticleSystem.Emit and GetParticles"]
fn single_particle_emit_preserves_size_motion_color_and_seed() -> anyhow::Result<()> {
    let (e, mut vm, ps, id) = system()?;
    let object = e.world()?.wrapper(id)?;
    let emit = vm.find_method(ps.assembly, PS, "Emit", 5)?;
    let layout = particle_layout(&e, &mut vm)?;
    let position = e.layouts.new_vec3(&mut vm, glam::Vec3::new(2., -3., 4.))?;
    let velocity = e.layouts.new_vec3(&mut vm, glam::Vec3::new(-6., 8., 0.))?;
    let color = e
        .layouts
        .make(&mut vm, "UnityEngine.Color32", &[19., 56., 211., 77.])?;
    vm.invoke(
        emit,
        &[
            object.clone(),
            position.clone(),
            velocity.clone(),
            Value::F32(4.5),
            Value::F32(8.),
            color.clone(),
        ],
    )?;
    let array_ty = vm.sz_array_type(&layout.ty)?;
    let get = vm.find_method_by_signature(&ps, "GetParticles", &[array_ty])?;
    let blank = vm.default_value(&layout.ty)?;
    let array = vm.new_array(layout.ty.clone(), vec![blank.clone(), blank])?;
    let _root = vm.root(array)?;
    let args = [object.clone(), Value::Object(array)];
    assert_eq!(vm.invoke(get.clone(), &args)?, Some(Value::I32(1)));
    let first = vm.array_values(&args[1])?[0].clone();
    assert_eq!(member(&vm, &first, "m_Position")?, position);
    assert_eq!(member(&vm, &first, "m_Velocity")?, velocity);
    assert_eq!(member(&vm, &first, "m_StartLifetime")?.as_f32()?, 8.);
    let c = member(&vm, &first, "m_StartColor").or_else(|_| member(&vm, &first, "m_Color"))?;
    assert_eq!(
        e.layouts.read(&mut vm, "UnityEngine.Color32", &c)?,
        [19., 56., 211., 77.]
    );
    let size = member(&vm, &first, "m_StartSize").or_else(|_| member(&vm, &first, "m_Size"))?;
    match size {
        Value::F32(x) => assert_eq!(x, 4.5),
        v => assert_eq!(e.layouts.vec3(&mut vm, &v)?.x, 4.5),
    }
    let Value::Struct(mut second) = first else {
        unreachable!()
    };
    set_struct_field(
        &mut vm,
        &mut second,
        &layout.ty,
        "m_RandomSeed",
        Value::I32(0x7abc),
    )?;
    for (name, angle) in [("m_Rotation", 0.75), ("m_AngularVelocity", -1.25)] {
        let v = match member(&vm, &Value::Struct(second.clone()), name)? {
            Value::F32(_) => Value::F32(angle),
            _ => e.layouts.new_vec3(&mut vm, glam::Vec3::Z * angle)?,
        };
        set_struct_field(&mut vm, &mut second, &layout.ty, name, v)?;
    }
    let emit_single = vm.find_method_by_signature(&ps, "Emit", std::slice::from_ref(&layout.ty))?;
    vm.invoke(emit_single, &[object, Value::Struct(second)])?;
    assert_eq!(vm.invoke(get, &args)?, Some(Value::I32(2)));
    let second = vm.array_values(&args[1])?[1].clone();
    assert_eq!(member(&vm, &second, "m_RandomSeed")?.as_i32()?, 0x7abc);
    for (name, angle) in [("m_Rotation", 0.75), ("m_AngularVelocity", -1.25)] {
        let actual = match member(&vm, &second, name)? {
            Value::F32(x) => x,
            v => e.layouts.vec3(&mut vm, &v)?.z,
        };
        assert_eq!(actual, angle);
    }
    Ok(())
}

#[test]
#[ignore = "requires original Mono modules with native particle array calls"]
fn native_particle_array_ranges_preserve_prefix_and_caller_padding() -> anyhow::Result<()> {
    use anyhow::Context;
    let (e, mut vm, ps, id) = system()?;
    let object = e.world()?.wrapper(id)?;
    let get = vm.find_method(ps.assembly, PS, "GetParticlesWithNativeArray", 4)?;
    let set = vm.find_method(ps.assembly, PS, "SetParticlesWithNativeArray", 4)?;
    let ty = particle_layout(&e, &mut vm)?.ty;
    let stride = vm.unmanaged_size(&ty)?.context("blittable particle")?;
    let base = vm.allocate_domain_storage(2 * stride, 16)?;
    let args = |size: i32, offset: i32| {
        [
            object.clone(),
            Value::NativeInt(base as isize),
            Value::I32(2),
            Value::I32(size),
            Value::I32(offset),
        ]
    };
    let Value::Struct(mut row) = vm.default_value(&ty)? else {
        unreachable!()
    };
    for name in ["m_Lifetime", "m_StartLifetime"] {
        set_struct_field(&mut vm, &mut row, &ty, name, Value::F32(2.))?;
    }
    for i in 0..2 {
        set_struct_field(
            &mut vm,
            &mut row,
            &ty,
            "m_RandomSeed",
            Value::I32(31 + i as i32),
        )?;
        vm.native_typed_write(base + i * stride, &ty, &Value::Struct(row.clone()))?;
    }
    vm.invoke(set.clone(), &args(-1, 0))?;
    assert_eq!(live(&e, id)?.len(), 2);
    vm.fill_guest_memory(base, 0xa5, 2 * stride)?;
    assert_eq!(vm.invoke(get.clone(), &args(2, 1))?, Some(Value::I32(1)));
    let tail = vm.native_typed_read(base, &ty)?;
    assert_eq!(member(&vm, &tail, "m_RandomSeed")?.as_i32()?, 32);
    assert_eq!(vm.read_native(base + stride, stride)?, vec![0xa5; stride]);
    set_struct_field(&mut vm, &mut row, &ty, "m_RandomSeed", Value::I32(57))?;
    vm.native_typed_write(base, &ty, &Value::Struct(row))?;
    vm.invoke(set.clone(), &args(1, 1))?;
    let seeds: Vec<_> = live(&e, id)?.into_iter().map(|p| p.id as u32).collect();
    assert_eq!(seeds, [31, 57]);
    vm.release_domain_storage(base)?;
    assert!(vm.invoke(set, &args(2, 0)).is_err());
    assert_eq!(live(&e, id)?.len(), 2);
    Ok(())
}

#[test]
#[ignore = "requires original Mono ParticleSystem.MinMaxCurve"]
fn size_and_x_share_the_curve_and_multiplier_across_guest_layouts() -> anyhow::Result<()> {
    let (e, mut vm, _, id) = system()?;
    let ty = e.managed_type(&vm, "UnityEngine.ParticleSystem+MinMaxCurve")?;
    let number = vm.builtin("System.Single");
    let curve = Fields(vec![
        ("minMaxState".into(), managed::Value::Int(1)),
        ("scalar".into(), managed::Value::Float(2.5)),
    ]);
    for module in ["SizeOverLifetimeModule", "SizeBySpeedModule"] {
        let value = min_max_curve(&e, &mut vm, &ty, &curve)?;
        set_value(&e, &mut vm, id, module, "size", "", value)?;
        assert_eq!(
            get_value(&e, &mut vm, id, module, "xMultiplier", "", &number)?,
            Value::F32(2.5)
        );
        set_value(&e, &mut vm, id, module, "xMultiplier", "", Value::F32(3.75))?;
        let size = get_value(&e, &mut vm, id, module, "size", "", &ty)?;
        assert_eq!(member(&vm, &size, "m_Mode")?, Value::I32(1));
        let scale = member(&vm, &size, "m_CurveMultiplier")
            .or_else(|_| member(&vm, &size, "m_CurveScalar"))?;
        assert_eq!(scale, Value::F32(3.75));
        let fields = effective_fields(&e, &mut vm, id)?;
        let (key, _) = serialized_path(module, "x");
        let Some(managed::Value::Struct(v)) = props::field(&fields, &key) else {
            panic!("missing serialized size curve")
        };
        assert_eq!(v.float("scalar"), Some(3.75));
    }
    Ok(())
}

#[test]
#[ignore = "requires original Mono ParticleSystem.Simulate and Particle[] methods"]
fn original_simulate_moves_script_rows_once_and_records_fixed_steps() -> anyhow::Result<()> {
    use crate::managed::Value as Field;
    use glam::Vec3;
    let (e, mut vm, ps, id) = system()?;
    let owner = e.world()?.wrapper(id)?;
    e.clock()?.fixed_delta = 0.125;
    let has_trails = vm
        .find_type(ps.assembly, "UnityEngine.ParticleSystem+TrailModule")
        .is_ok();
    props::update_fields(&e, id, |f| {
        props::set_field(f, "moveWithTransform", Field::Int(0));
        props::set_field(f, "InitialModule.maxNumParticles", Field::Int(16));
        props::set_field(f, "ShapeModule.enabled", Field::Bool(false));
        if has_trails {
            props::set_field(f, "TrailModule.enabled", Field::Bool(true));
            props::set_field(f, "TrailModule.mode", Field::Int(0));
            props::set_field(f, "TrailModule.ratio", Field::Float(1.));
            props::set_field(f, "TrailModule.minVertexDistance", Field::Float(0.01));
            props::set_field(f, "TrailModule.lifetime.minMaxState", Field::Int(0));
            props::set_field(f, "TrailModule.lifetime.scalar", Field::Float(1.));
        }
    })?;
    let ty = particle_layout(&e, &mut vm)?.ty;
    let array_ty = vm.sz_array_type(&ty)?;
    let count = vm.builtin("System.Int32");
    let set = vm.find_method_by_signature(&ps, "SetParticles", &[array_ty.clone(), count])?;
    let get = vm.find_method_by_signature(&ps, "GetParticles", &[array_ty])?;
    let Value::Struct(mut row) = vm.default_value(&ty)? else {
        unreachable!()
    };
    for key in ["m_StartLifetime", "m_Lifetime"] {
        set_struct_field(&mut vm, &mut row, &ty, key, Value::F32(2.))?;
    }
    let velocity = e.layouts.new_vec3(&mut vm, Vec3::X * 8.)?;
    set_struct_field(&mut vm, &mut row, &ty, "m_Velocity", velocity)?;
    let array = vm.new_array(ty, vec![Value::Struct(row)])?;
    let _held = vm.root(array)?;
    let args = [owner.clone(), Value::Object(array), Value::I32(1)];
    vm.invoke(set, &args)?;
    let mut sim_args = vec![owner, Value::F32(0.375), Value::I32(0), Value::I32(0)];
    let simulate = if let Ok(m) = vm.find_method(ps.assembly, PS, "Simulate", 4) {
        sim_args.push(Value::I32(1));
        m
    } else {
        vm.find_method(ps.assembly, PS, "Simulate", 3)?
    };
    vm.invoke(simulate.clone(), &sim_args)?;
    for _ in 0..2 {
        assert_eq!(vm.invoke(get.clone(), &args[..2])?, Some(Value::I32(1)));
        let result = vm.array_values(&args[1])?[0].clone();
        let point = member(&vm, &result, "m_Position")?;
        assert!(
            e.layouts
                .vec3(&mut vm, &point)?
                .abs_diff_eq(Vec3::X * 3., 1e-5)
        );
        let life = member(&vm, &result, "m_Lifetime")?.as_f32()?;
        assert!((life - 1.625).abs() < 1e-5);
    }
    if has_trails && sim_args.len() == 5 {
        let data = trails::snapshot(&e, &mut vm, id)?.unwrap();
        assert_eq!(data.counts, [3]);
        for (i, point) in data.positions[..3].iter().enumerate() {
            assert!((point[0] - (i + 1) as f32).abs() < 1e-5);
            assert_eq!(point[3], (i + 1) as f32 * 0.125);
        }
    }
    sim_args[1] = Value::F32(0.);
    sim_args[3] = Value::I32(1);
    vm.invoke(simulate, &sim_args)?;
    assert_eq!(vm.invoke(get, &args[..2])?, Some(Value::I32(0)));
    assert!(!e.particles()?.trails.contains_key(&id));
    Ok(())
}
