// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use Value::{F32, I32, Object};

#[test]
fn compute_texture_names_and_ids_resolve_in_the_same_table() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [32, 32]);
    let src = Object(vm.string("_Input")?);
    let global = Object(vm.string("_Source")?);
    let args = [Value::Null, I32(7), src.clone(), global];
    let named = texture_args(&e, &vm, &args, true)?;
    let src_id = e.gfx()?.property_id("_Input");
    let global_id = e.gfx()?.property_id("_Source");
    assert_ne!(src_id, global_id);
    assert_eq!(named[2], I32(src_id));
    assert_eq!(named[3], I32(global_id));
    assert_eq!(property_id(&e, &vm, &src)?, src_id);
    assert_eq!(property_id(&e, &vm, &I32(src_id))?, src_id);
    assert!(property_id(&e, &vm, &Value::Null).is_err());
    assert!(property_id(&e, &vm, &F32(0.5)).is_err());
    // Direct texture calls carry an object, not a second property name.
    let direct = texture_args(&e, &vm, &args, false)?;
    assert_eq!(direct[2], I32(src_id));
    assert_eq!(direct[3], args[3]);
    Ok(())
}

#[test]
#[ignore = "requires a monolithic UnityEngine.dll with string ComputeShader icalls"]
fn original_named_compute_properties_reach_kernel_slots() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let shader = vm.new_object(&vm.find_type(asm, CS)?)?;
    let id = bind::material::new_asset(&e, &mut vm, shader, 72, "parameters", Fields::default())?;
    let set = |vm: &mut Runtime, method: &str, key: &str, value: Value| -> anyhow::Result<()> {
        let method = vm.find_method(asm, CS, method, 2)?;
        let name = Object(vm.string(key)?);
        vm.invoke(method, &[Object(shader), name, value])?;
        Ok(())
    };
    set(&mut vm, "SetFloat", "_Scale", F32(-1.25))?;
    set(&mut vm, "SetInt", "_Count", I32(-17))?;
    let vector = e
        .layouts
        .make(&mut vm, "UnityEngine.Vector4", &[1., 2., 3., 4.])?;
    set(&mut vm, "SetVector", "_Bias", vector)?;
    let integer = vm.builtin("System.Int32");
    let data = vm.new_array(integer, vec![I32(0x70000001), I32(-1)])?;
    set(&mut vm, "Internal_SetInts", "_Mask", Object(data))?;
    let single = vm.builtin("System.Single");
    let data = vm.new_array(single, vec![F32(-3.), F32(5.)])?;
    set(&mut vm, "Internal_SetFloats", "_Weights", Object(data))?;
    let field = |name: &str, offset, cols| {
        M::Struct(Fields(vec![
            ("name".into(), M::String(name.into())),
            ("offset".into(), M::Int(offset)),
            ("rowCount".into(), M::Int(1)),
            ("colCount".into(), M::Int(cols)),
            ("arraySize".into(), M::Int(1)),
        ]))
    };
    let layout = Fields(vec![
        ("name".into(), M::String("Params".into())),
        ("byteSize".into(), M::Int(48)),
        (
            "params".into(),
            M::Array(vec![
                field("_Scale", 0, 1),
                field("_Count", 4, 1),
                field("_Mask", 8, 2),
                field("_Bias", 16, 4),
                field("_Weights", 32, 2),
            ]),
        ),
    ]);
    let words = constants(&e, &mut vm, id, &layout)?;
    assert_eq!(
        &words[..4],
        &[(-1.25f32).to_bits(), (-17i32) as u32, 0x70000001, u32::MAX]
    );
    assert_eq!(words[4..10], [1., 2., 3., 4., -3., 5.].map(f32::to_bits));

    let obj = vm.new_object(&vm.find_type(asm, CB)?)?;
    let _root = vm.root(obj)?;
    let ctor = vm.find_method(asm, CB, ".ctor", 2)?;
    vm.invoke(ctor, &[Object(obj), I32(3), I32(4)])?;
    let set = vm.find_method(asm, CS, "SetBuffer", 3)?;
    let name = Object(vm.string("_Output")?);
    vm.invoke(set, &[Object(shader), I32(2), name, Object(obj)])?;
    let pid = e.gfx()?.property_id("_Output");
    let handle = ptr(&mut vm, &Object(obj))?;
    assert_eq!(
        e.gfx()?.compute_params[&id][&format!("2.{pid}")],
        M::Int(handle as i64)
    );
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(obj)])?;
    if let Ok(set) = vm.find_method(asm, CS, "SetTextureFromGlobal", 3) {
        let texture = Object(vm.string("_Input")?);
        let global = Object(vm.string("_Source")?);
        vm.invoke(set, &[Object(shader), I32(3), texture, global])?;
        let input = e.gfx()?.property_id("_Input");
        let source = e.gfx()?.property_id("_Source");
        assert!(matches!(
            e.gfx()?.compute_textures[&(id, 3, input)],
            textures::Binding::Global(prop) if prop == source
        ));
    }
    Ok(())
}

#[test]
fn dispatch_reads_global_registers_and_respects_local_overrides() -> anyhow::Result<()> {
    let e = session::empty_engine("", [32, 32]);
    let mut vm = Runtime::with_game_config(Default::default());
    let field = |name: &str, offset, rows, cols, count| {
        M::Struct(Fields(vec![
            ("name".into(), M::String(name.into())),
            ("offset".into(), M::Int(offset)),
            ("rowCount".into(), M::Int(rows)),
            ("colCount".into(), M::Int(cols)),
            ("arraySize".into(), M::Int(count)),
        ]))
    };
    let mut layout = Fields(vec![
        ("name".into(), M::String("Globals".into())),
        ("byteSize".into(), M::Int(256)),
        (
            "params".into(),
            M::Array(vec![
                field("_Projection", 0, 4, 4, 0),
                field("_Weights", 64, 1, 1, 2),
                field("_Offsets", 96, 1, 2, 2),
                field("_Transforms", 128, 4, 4, 2),
            ]),
        ),
    ]);
    let matrix = std::array::from_fn(|i| i as f32 + 0.25);
    let transforms: Vec<_> = (1..=32).map(|i| i as f32 * 3.).collect();
    {
        let mut g = e.gfx()?;
        g.global_matrices
            .insert("_Projection".into(), glam::Mat4::from_cols_array(&matrix));
        g.global_arrays
            .insert("_Weights".into(), vec![0.5, -1.5, 100.]);
        g.global_arrays
            .insert("_Offsets".into(), vec![1., 2., 3., 4., 5., 6., 7., 8.]);
        g.global_arrays
            .insert("_Transforms".into(), transforms.clone());
    }
    let words = constants(&e, &mut vm, 7, &layout)?;
    assert_eq!(words[..16], matrix.map(f32::to_bits));
    assert_eq!(
        words[16..24],
        [0.5, 0., 0., 0., -1.5, 0., 0., 0.].map(f32::to_bits)
    );
    assert_eq!(
        words[24..32],
        [1., 2., 0., 0., 5., 6., 0., 0.].map(f32::to_bits)
    );
    assert_eq!(
        words[32..],
        transforms.iter().map(|n| n.to_bits()).collect::<Vec<_>>()
    );
    {
        let mut g = e.gfx()?;
        let key = g.property_id("_Weights").to_string();
        g.compute_params
            .entry(7)
            .or_default()
            .insert(key, M::Floats(vec![3., 4.]));
        g.global_arrays.get_mut("_Weights").unwrap()[0] = 9.;
    }
    let local = constants(&e, &mut vm, 7, &layout)?;
    assert_eq!([local[16], local[20]], [3., 4.].map(f32::to_bits));
    let other = constants(&e, &mut vm, 8, &layout)?;
    assert_eq!([other[16], other[20]], [9., -1.5].map(f32::to_bits));
    layout.0[1].1 = M::Int(252);
    assert!(constants(&e, &mut vm, 8, &layout).is_err());
    Ok(())
}

#[test]
fn packed_indices_are_not_truncated_to_whole_shader_words() -> anyhow::Result<()> {
    let e = session::empty_engine("", [32, 32]);
    let mut vm = Runtime::with_game_config(Default::default());
    let p = new_graphics_buffer(&e, &mut vm, 3, 2, 2)?;
    let b = buffers(&e)?[&p];
    let mut budget = 64;
    assert!(snapshot_buffer(&mut vm, b, false, &mut budget).is_err());
    assert_eq!(budget, 64);
    Ok(())
}

#[test]
#[ignore = "requires CoreModule with four-argument Internal_SetComputeTextureParam"]
fn original_short_texture_command_matches_direct_default_view() -> anyhow::Result<()> {
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    vm.find_method(asm, LIST, "Internal_SetComputeTextureParam", 4)?;
    let list_ty = vm.find_type(asm, LIST)?;
    let list = vm.new_object(&list_ty)?;
    let _list = vm.root(list)?;
    let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let ty = vm.find_type(asm, CS)?;
    let shader = vm.new_object(&ty)?;
    let id = bind::material::new_asset(&e, &mut vm, shader, 72, "compute", Fields::default())?;
    let rt = vm.new_object(&vm.find_type(asm, "UnityEngine.RenderTexture")?)?;
    let texture = bind::material::new_asset(
        &e,
        &mut vm,
        rt,
        84,
        "surface",
        rendertexture::defaults(2, 2),
    )?;
    let rti = vm.find_type(asm, "UnityEngine.Rendering.RenderTargetIdentifier")?;
    let tex_ty = vm.find_type(asm, "UnityEngine.Texture")?;
    let convert = vm.find_method_by_signature(&rti, "op_Implicit", &[tex_ty.clone()])?;
    let target = vm.invoke(convert, &[Object(rt)])?.unwrap();
    let pid = e.gfx()?.property_id("_Source");
    let int = vm.builtin("System.Int32");
    let command = vm.find_method_by_signature(
        &list_ty,
        "SetComputeTextureParam",
        &[ty.clone(), int.clone(), int.clone(), rti],
    )?;
    vm.invoke(
        command,
        &[Object(list), Object(shader), I32(1), I32(pid), target],
    )?;
    let direct = vm.find_method_by_signature(&ty, "SetTexture", &[int.clone(), int, tex_ty])?;
    vm.invoke(direct, &[Object(shader), I32(0), I32(pid), Object(rt)])?;
    assert!(!e.gfx()?.compute_textures.contains_key(&(id, 1, pid)));
    bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
    for kernel in 0..=1 {
        assert!(
            matches!(e.gfx()?.compute_textures[&(id,kernel,pid)], textures::Binding::Direct{id,mip:0,element:3} if id==texture)
        );
    }
    Ok(())
}

#[test]
fn indirect_arguments_respect_combined_targets_byte_offsets_and_live_data() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [32, 32]);
    for p in [
        new_buffer(&e, &mut vm, 2, 16, 256)?,
        new_graphics_buffer(&e, &mut vm, 2, 16, 256 | 4)?,
        new_graphics_buffer(&e, &mut vm, 2, 16, 256 | 8)?,
        new_graphics_buffer(&e, &mut vm, 2, 16, 256 | 4 | 8)?,
    ] {
        let b = buffers(&e)?[&p];
        let words = [11u32, 0, 7, 9, 13, 3, 2, 1];
        vm.write_native(
            b.base,
            &words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        assert_eq!(indirect_groups(&mut vm, b, 4)?, [0, 7, 9]);
        assert_eq!(indirect_groups(&mut vm, b, 20)?, [3, 2, 1]);
        vm.write_native(b.base + 4, &5u32.to_le_bytes())?;
        assert_eq!(indirect_groups(&mut vm, b, 4)?, [5, 7, 9]);
        let mut budget = 32;
        let typed = snapshot_buffer(&mut vm, b, true, &mut budget)?;
        assert_eq!(typed.stride, 4);
        assert_eq!(typed.data, [11, 5, 7, 9, 13, 3, 2, 1]);
        for invalid in [2, 24, usize::MAX - 3] {
            assert!(indirect_groups(&mut vm, b, invalid).is_err());
        }
        write_map::release(&e, &mut vm, p)?;
    }
    let p = new_graphics_buffer(&e, &mut vm, 4, 4, 32 | 4 | 8)?;
    let ordinary = buffers(&e)?[&p];
    assert!(indirect_groups(&mut vm, ordinary, 0).is_err());
    write_map::release(&e, &mut vm, p)?;
    Ok(())
}

#[test]
fn compute_constant_views_check_full_range_before_limiting_to_layout() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [32, 32]);
    let layout = Fields(vec![
        ("name".into(), M::String("Params".into())),
        ("byteSize".into(), M::Int(8)),
    ]);
    for buffer in [
        new_buffer(&e, &mut vm, 2, 16, 8)?,
        new_graphics_buffer(&e, &mut vm, 2, 16, 512)?,
    ] {
        let b = buffers(&e)?[&buffer];
        let src = [1u32, 2, 3, 4, 5, 6, 7, 8];
        vm.write_native(
            b.base,
            &src.into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        let key = e.gfx()?.property_id("Params");
        let read = |vm: &mut Runtime, offset, size| {
            e.gfx()?.compute_constants.insert(
                (11, key),
                BufferRange {
                    buffer,
                    offset,
                    size,
                },
            );
            constants(&e, vm, 11, &layout)
        };
        assert_eq!(read(&mut vm, 4, 16)?, [2, 3]);
        assert_eq!(read(&mut vm, 20, 0)?, [6, 7]);
        assert_eq!(read(&mut vm, 28, 4)?, [8]);
        vm.write_native(b.base + 28, &0xf0000001u32.to_le_bytes())?;
        assert_eq!(read(&mut vm, 28, 0)?, [0xf0000001]);
        for (offset, size) in [
            (1, 4),
            (4, 7),
            (24, 12),
            (32, 0),
            (36, 4),
            (usize::MAX, 0),
            (0, usize::MAX),
        ] {
            assert!(read(&mut vm, offset, size).is_err());
        }
        write_map::release(&e, &mut vm, buffer)?;
        assert!(read(&mut vm, 0, 4).is_err());
    }
    Ok(())
}

#[test]
#[ignore = "requires original ComputeShader and CommandBuffer constant-buffer methods"]
fn original_constant_bindings_are_live_and_failed_updates_preserve_the_previous_range()
-> anyhow::Result<()> {
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let cb = vm.find_type(asm, CB)?;
    let ty = vm.find_type(asm, CS)?;
    let list_ty = vm.find_type(asm, LIST)?;
    let list = vm.new_object(&list_ty)?;
    let _list = vm.root(list)?;
    let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let shader = vm.new_object(&ty)?;
    let id = bind::material::new_asset(&e, &mut vm, shader, 72, "compute", Fields::default())?;
    let src = vm.new_object(&cb)?;
    let _src = vm.root(src)?;
    let buffer = new_buffer(&e, &mut vm, 2, 16, 8)?;
    vm.set_field(src, "m_Ptr", Value::NativeInt(buffer))?;
    let base = buffers(&e)?[&buffer].base;
    let layout = Fields(vec![
        ("name".into(), M::String("Params".into())),
        ("byteSize".into(), M::Int(16)),
    ]);
    let key = e.gfx()?.property_id("Params");
    let int = vm.builtin("System.Int32");
    let direct = vm.find_method_by_signature(
        &ty,
        "SetConstantBuffer",
        &[int.clone(), cb.clone(), int.clone(), int.clone()],
    )?;
    let cmd = vm.find_method_by_signature(
        &list_ty,
        "SetComputeConstantBufferParam",
        &[
            ty.clone(),
            int.clone(),
            cb.clone(),
            int.clone(),
            int.clone(),
        ],
    )?;
    vm.invoke(
        cmd,
        &[
            Object(list),
            Object(shader),
            I32(key),
            Object(src),
            I32(16),
            I32(16),
        ],
    )?;
    assert!(!e.gfx()?.compute_constants.contains_key(&(id, key)));
    for pattern in [0x11111111u32, 0x76543210] {
        vm.invoke(
            direct.clone(),
            &[Object(shader), I32(key), Object(src), I32(0), I32(16)],
        )?;
        vm.write_native(base, &(!pattern).to_le_bytes())?;
        vm.write_native(base + 16, &pattern.to_le_bytes())?;
        assert_eq!(constants(&e, &mut vm, id, &layout)?[0], !pattern);
        bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
        assert_eq!(constants(&e, &mut vm, id, &layout)?[0], pattern);
        let before = e.gfx()?.compute_constants[&(id, key)];
        let invalid = [Object(shader), I32(key), Object(src), I32(16), I32(20)];
        assert!(bind_constant(&e, &mut vm, &invalid).is_err());
        assert!(
            recorded::Recorded::capture(&e, &mut vm, "SetComputeConstantBufferParam", &invalid)
                .is_err()
        );
        assert_eq!(e.gfx()?.compute_constants[&(id, key)], before);
    }
    let stale = vm.new_object(&cb)?;
    let _stale = vm.root(stale)?;
    let old = new_buffer(&e, &mut vm, 2, 4, 0)?;
    vm.set_field(stale, "m_Ptr", Value::NativeInt(old))?;
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(stale)])?;
    let bad = [Object(shader), I32(key), Object(stale), I32(0), I32(4)];
    assert!(bind_constant(&e, &mut vm, &bad).is_err());
    assert_eq!(e.gfx()?.compute_constants[&(id, key)].offset, 16);
    let bind_view =
        |vm: &mut Runtime, v| bind_buffer(&e, vm, &[Object(shader), I32(1), I32(key), v]);
    bind_view(&mut vm, Object(src))?;
    assert!(bind_view(&mut vm, Object(stale)).is_err());
    assert_eq!(
        e.gfx()?.compute_params[&id][&format!("1.{key}")],
        M::Int(buffer as i64)
    );
    vm.invoke(
        direct,
        &[Object(shader), I32(key), Value::Null, I32(0), I32(0)],
    )?;
    assert!(!e.gfx()?.compute_constants.contains_key(&(id, key)));
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(src)])?;
    assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
    Ok(())
}
