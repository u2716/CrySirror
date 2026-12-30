// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, gfx::TexEnv, session};

fn field(name: &str, rows: i64, cols: i64, count: i64) -> Fields {
    Fields(vec![
        ("name".into(), M::String(name.into())),
        ("offset".into(), M::Int(0)),
        ("rowCount".into(), M::Int(rows)),
        ("colCount".into(), M::Int(cols)),
        ("arraySize".into(), M::Int(count)),
    ])
}

// Hand-written SM5 test program. Store cb0[0].x into _Dest[0] and
// leave the second output word untouched.
fn shader_fields() -> Fields {
    #[rustfmt::skip]
    let mut body = [
        0x50050u32, 0,
        4 << 24 | 89, 0x208e46, 0, 1,
        4 << 24 | 158, 0x11e002, 0, 4,
        4 << 24 | 155, 1, 1, 1,
        10 << 24 | 168, 0x11e012, 0, 0x4001, 0, 0x4001, 0, 0x20800a, 0, 0,
        1 << 24 | 62,
    ];
    body[1] = body.len() as u32;
    let size = body[1] * 4;
    let code = [
        u32::from_le_bytes(*b"DXBC"),
        0,
        0,
        0,
        0,
        1,
        44 + size,
        1,
        36,
        u32::from_le_bytes(*b"SHEX"),
        size,
    ]
    .into_iter()
    .chain(body)
    .flat_map(u32::to_le_bytes)
    .collect();
    let binding = |name: &str| {
        M::Array(vec![M::Struct(Fields(vec![
            ("name".into(), M::String(name.into())),
            ("bindPoint".into(), M::Int(0)),
        ]))])
    };
    let kernel = Fields(vec![
        ("code".into(), M::Bytes(code)),
        ("cbs".into(), binding("Params")),
        ("outBuffers".into(), binding("_Dest")),
    ]);
    let layout = Fields(vec![
        ("name".into(), M::String("Params".into())),
        ("byteSize".into(), M::Int(16)),
        (
            "params".into(),
            M::Array(vec![M::Struct(field("_Value", 1, 1, 0))]),
        ),
    ]);
    Fields(vec![
        ("kernels".into(), M::Array(vec![M::Struct(kernel)])),
        ("constantBuffers".into(), M::Array(vec![M::Struct(layout)])),
    ])
}

#[test]
fn material_fields_keep_integer_words_and_texture_transform() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [32, 32]);
    let mut m = MaterialData::default();
    let mut k = load(&shader_fields(), 0, &[], &[])?;
    let (_, layout) = k.cb.pop().unwrap();
    let entry = record(&layout.array("params").unwrap()[0]).unwrap();
    assert_eq!(value(&e, &m, entry)?, None);
    m.integers.insert("_Value".into(), 0x70000001);
    let key = e.gfx()?.property_id("_Value").to_string();
    let word = value(&e, &m, entry)?.unwrap();
    e.gfx()?
        .compute_params
        .entry(3)
        .or_default()
        .insert(key, word);
    let mut bindings = cs::Bindings::default();
    bindings
        .constants
        .insert(0, constants(&e, &mut vm, 3, &layout)?);
    bindings.outputs.insert(
        0,
        cs::Buffer {
            stride: 4,
            data: vec![0, 0x12345678],
        },
    );
    let output = cs::dispatch(&k.program, [1, 1, 1], bindings).unwrap();
    assert_eq!(output[&0].data, [0x70000001, 0x12345678]);
    m.textures.insert(
        "_Mask".into(),
        TexEnv {
            texture: None,
            scale: glam::Vec2::new(2., 3.),
            offset: glam::Vec2::new(-0.25, 0.5),
        },
    );
    assert_eq!(
        value(&e, &m, &field("_Mask_ST", 1, 4, 0))?,
        Some(M::Floats(vec![2., 3., -0.25, 0.5]))
    );
    assert_eq!(value(&e, &m, &field("_Mask_TexelSize", 1, 4, 0))?, None);
    Ok(())
}

#[test]
#[ignore = "requires original CoreModule with ComputeShader and CommandBuffer indirect dispatch"]
fn original_indirect_dispatch_samples_argument_bytes_only_at_submission() -> anyhow::Result<()> {
    use Value::{I32, NativeInt, Object};
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let list = vm.new_object(&vm.find_type(asm, LIST)?)?;
    let _list = vm.root(list)?;
    let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let ty = vm.find_type(asm, CS)?;
    let shader = vm.new_object(&ty)?;
    material::new_asset(&e, &mut vm, shader, 72, "compute", shader_fields())?;
    let cb = vm.find_type(asm, CB)?;
    let dst = vm.new_object(&cb)?;
    let _dst = vm.root(dst)?;
    let dst_handle = new_buffer(&e, &mut vm, 2, 4, 0)?;
    vm.set_field(dst, "m_Ptr", NativeInt(dst_handle))?;
    let dst_address = buffers(&e)?[&dst_handle].base;
    let args = vm.new_object(&cb)?;
    let _args = vm.root(args)?;
    let args_handle = new_buffer(&e, &mut vm, 1, 16, 256)?;
    vm.set_field(args, "m_Ptr", NativeInt(args_handle))?;
    let args_address = buffers(&e)?[&args_handle].base;
    let output = e.gfx()?.property_id("_Dest");
    let key = e.gfx()?.property_id("_Value");
    let int = vm.builtin("System.Int32");
    let set = vm.find_method_by_signature(&ty, "SetInt", &[int.clone(), int.clone()])?;
    let bind_output = vm.find_method_by_signature(&ty, "SetBuffer", &[int.clone(), int, cb])?;
    vm.invoke(
        bind_output,
        &[Object(shader), I32(0), I32(output), Object(dst)],
    )?;
    let record = vm.find_method(asm, LIST, "Internal_DispatchComputeIndirect", 4)?;
    vm.invoke(
        record,
        &[Object(list), Object(shader), I32(0), Object(args), I32(4)],
    )?;
    let direct = vm.find_method(asm, CS, "Internal_DispatchIndirect", 3)?;
    for (x, n) in [(1u32, 15i32), (0, -17), (1, -19)] {
        vm.write_native(
            args_address,
            &[0u32, x, 1, 1]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        vm.invoke(set.clone(), &[Object(shader), I32(key), I32(n)])?;
        vm.fill_guest_memory(dst_address, 0xcd, 8)?;
        vm.invoke(
            direct.clone(),
            &[Object(shader), I32(0), Object(args), I32(4)],
        )?;
        let expected = vm.read_native(dst_address, 8)?;
        assert_eq!(
            expected[..4],
            if x == 0 { [0xcd; 4] } else { n.to_le_bytes() }
        );
        assert_eq!(expected[4..], [0xcd; 4]);
        vm.fill_guest_memory(dst_address, 0xcd, 8)?;
        bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
        assert_eq!(vm.read_native(dst_address, 8)?, expected);
    }
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(args)])?;
    vm.fill_guest_memory(dst_address, 0xff, 8)?;
    assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
    assert_eq!(vm.read_native(dst_address, 8)?, [0xff; 8]);
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(dst)])?;
    Ok(())
}

#[test]
#[ignore = "requires original CoreModule with CommandBuffer.SetComputeParamsFromMaterial"]
fn original_material_command_rebinds_before_dispatch_on_every_replay() -> anyhow::Result<()> {
    use Value::{I32, Object};
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    const MAT: &str = "UnityEngine.Material";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let list = vm.new_object(&vm.find_type(asm, LIST)?)?;
    let _list = vm.root(list)?;
    let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let dst = vm.new_object(&vm.find_type(asm, CB)?)?;
    let _dst = vm.root(dst)?;
    let ctor = vm.find_method(asm, CB, ".ctor", 2)?;
    vm.invoke(ctor, &[Object(dst), I32(2), I32(4)])?;
    let (base, len) = readback_range(&e, &mut vm, &Object(dst), None)?.unwrap();
    vm.fill_guest_memory(base, 0xcc, len)?;
    let ty = vm.find_type(asm, CS)?;
    let shader = vm.new_object(&ty)?;
    let id = material::new_asset(&e, &mut vm, shader, 72, "compute", shader_fields())?;
    let mat = vm.new_object(&vm.find_type(asm, MAT)?)?;
    let mid = material::new_asset(
        &e,
        &mut vm,
        mat,
        material::CLASS_MATERIAL,
        "properties",
        Fields::default(),
    )?;
    let pid = e.gfx()?.property_id("_Value");
    let output = e.gfx()?.property_id("_Dest");
    let bind_output = vm.find_method(asm, MAT, "SetBufferImpl", 2)?;
    vm.invoke(bind_output, &[Object(mat), I32(output), Object(dst)])?;
    let set = vm.find_method(asm, LIST, "SetComputeParamsFromMaterial", 3)?;
    vm.invoke(set, &[Object(list), Object(shader), I32(0), Object(mat)])?;
    let dispatch = vm.find_method(asm, LIST, "DispatchCompute", 5)?;
    vm.invoke(
        dispatch,
        &[Object(list), Object(shader), I32(0), I32(1), I32(1), I32(1)],
    )?;
    assert!(!e.gfx()?.compute_params.contains_key(&id));
    let write = vm.find_method(asm, MAT, "SetIntImpl", 2)?;
    let int = vm.builtin("System.Int32");
    let direct = vm.find_method_by_signature(&ty, "SetInt", &[int.clone(), int])?;
    let launch = vm.find_method(asm, CS, "Dispatch", 4)?;
    for number in [0x70000001i32, -19] {
        vm.invoke(write.clone(), &[Object(mat), I32(pid), I32(number)])?;
        bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
        assert_eq!(vm.read_native(base, 4)?, number.to_le_bytes());
        vm.invoke(direct.clone(), &[Object(shader), I32(pid), I32(!number)])?;
        vm.invoke(
            launch.clone(),
            &[Object(shader), I32(0), I32(1), I32(1), I32(1)],
        )?;
        assert_eq!(vm.read_native(base, 4)?, (!number).to_le_bytes());
        assert_eq!(vm.read_native(base + 4, 4)?, [0xcc; 4]);
    }
    let handle = ptr(&mut vm, &Object(dst))?;
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(dst)])?;
    let prior = e.gfx()?.compute_params[&id].clone();
    material::update_material(&e, &mut vm, mid, |m| {
        m.integers.insert("_Value".into(), 5);
        m.compute_buffers.insert(output, handle);
    })?;
    assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
    assert_eq!(e.gfx()?.compute_params[&id], prior);
    Ok(())
}

fn array_layout(rows: i64, cols: i64) -> Fields {
    Fields(vec![
        ("name".into(), M::String("Params".into())),
        ("byteSize".into(), M::Int(32 * rows)),
        (
            "params".into(),
            M::Array(vec![M::Struct(field("_Array", rows, cols, 2))]),
        ),
    ])
}

#[test]
fn material_struct_arrays_respect_source_stride_and_destination_registers() -> anyhow::Result<()> {
    let e = session::empty_engine("", [32, 32]);
    let mut vm = Runtime::with_game_config(Default::default());
    let mut mat = MaterialData::default();
    let key = e.gfx()?.property_id("_Array").to_string();
    for (rows, cols, width, expected) in [
        (1, 2, 4, vec![1., 2., 0., 0., 5., 6., 0., 0.]),
        (
            2,
            3,
            16,
            vec![
                1., 2., 3., 0., 5., 6., 7., 0., 17., 18., 19., 0., 21., 22., 23., 0.,
            ],
        ),
    ] {
        let layout = array_layout(rows, cols);
        let field = record(&layout.array("params").unwrap()[0]).unwrap();
        mat.arrays
            .insert("_Array".into(), (1..=2 * width).map(|i| i as f32).collect());
        let parameter = value(&e, &mat, field)?.unwrap();
        e.gfx()?
            .compute_params
            .entry(1)
            .or_default()
            .insert(key.clone(), parameter);
        assert_eq!(
            constants(&e, &mut vm, 1, &layout)?,
            expected.into_iter().map(f32::to_bits).collect::<Vec<_>>()
        );
        mat.arrays.get_mut("_Array").unwrap().pop();
        assert!(value(&e, &mat, field).is_err());
    }
    // SetFloats passes a flat component list even for a float2 array.
    e.gfx()?
        .compute_params
        .entry(1)
        .or_default()
        .insert(key, M::Floats(vec![1., 2., 3., 4.]));
    assert_eq!(
        constants(&e, &mut vm, 1, &array_layout(1, 2))?,
        [1., 2., 0., 0., 3., 4., 0., 0.].map(f32::to_bits)
    );
    Ok(())
}

#[test]
#[ignore = "requires original CoreModule with compute vector and matrix array commands"]
fn original_struct_arrays_match_direct_setters_after_source_reuse() -> anyhow::Result<()> {
    use Value::{I32, Object};
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let list_ty = vm.find_type(asm, LIST)?;
    let list = vm.new_object(&list_ty)?;
    let _list = vm.root(list)?;
    let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let ty = vm.find_type(asm, CS)?;
    let shader = vm.new_object(&ty)?;
    let id = material::new_asset(&e, &mut vm, shader, 72, "compute", Fields::default())?;
    let pid = e.gfx()?.property_id("_Array");
    let int = vm.builtin("System.Int32");
    for (element, kind, rows, width) in [
        ("UnityEngine.Vector4", "Vector", 1, 4),
        ("UnityEngine.Matrix4x4", "Matrix", 2, 16),
    ] {
        let clear = vm.find_method(asm, LIST, "Clear", 0)?;
        vm.invoke(clear, &[Object(list)])?;
        let element_ty = vm.find_type(asm, element)?;
        let array_ty = vm.sz_array_type(&element_ty)?;
        let direct = vm.find_method_by_signature(
            &ty,
            &format!("Set{kind}Array"),
            &[int.clone(), array_ty.clone()],
        )?;
        let record = vm.find_method_by_signature(
            &list_ty,
            &format!("SetCompute{kind}ArrayParam"),
            &[ty.clone(), int.clone(), array_ty],
        )?;
        let lanes = (1..=2 * width).map(|n| n as f32).collect::<Vec<_>>();
        let first = e.layouts.make(&mut vm, element, &lanes[..width])?;
        let second = e.layouts.make(&mut vm, element, &lanes[width..])?;
        let src = vm.new_array(element_ty, vec![first, second.clone()])?;
        let _src = vm.root(src)?;
        let layout = array_layout(rows, 2);
        let args = [Object(shader), I32(pid), Object(src)];
        vm.invoke(direct.clone(), &args)?;
        let original = constants(&e, &mut vm, id, &layout)?;
        assert_eq!(original[4 * rows as usize], lanes[width].to_bits());
        vm.invoke(
            record,
            &[Object(list), Object(shader), I32(pid), Object(src)],
        )?;
        vm.write_byref(
            &ManagedByRef::ArrayElement {
                array: src,
                index: 0,
            },
            second,
        )?;
        vm.invoke(direct, &args)?;
        assert_ne!(constants(&e, &mut vm, id, &layout)?, original);
        bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
        assert_eq!(constants(&e, &mut vm, id, &layout)?, original);
    }
    Ok(())
}
