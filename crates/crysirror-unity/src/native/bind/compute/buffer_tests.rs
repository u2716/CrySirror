// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use Value::I32 as N;

#[test]
fn compute_init_returns_owned_storage_and_preserves_write_mode() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [32, 32]);
    for args in [vec![N(3), N(8), N(4)], vec![N(3), N(8), N(4), N(4)]] {
        let p = init_compute(&e, &mut vm, &args)?.unwrap().as_native_int()?;
        let b = buffers(&e)?[&p];
        assert_eq!((b.count, b.stride, b.kind), (3, 8, 4));
        assert_eq!(b.uav, BufferUav::Counted);
        if args.len() == 4 {
            assert_eq!(b.usage, 4);
        }
        vm.write_native(range(b, 8, 8)?, &[1, 2, 3, 4, 5, 6, 7, 8])?;
        let view = BufferRange {
            buffer: p,
            offset: 8,
            size: 8,
        };
        assert_eq!(
            words(&e, &mut vm, view)?,
            Some(vec![0x04030201, 0x08070605])
        );
        buffers(&e)?.remove(&p);
        vm.release_domain_storage(b.base)?;
        assert!(words(&e, &mut vm, view)?.is_none());
    }
    assert!(init_compute(&e, &mut vm, &[N(3), N(2), N(4)]).is_err());
    assert!(init_compute(&e, &mut vm, &[N(3), N(8), N(4), Value::Null]).is_err());
    assert!(buffers(&e)?.is_empty());
    Ok(())
}

#[test]
fn packed_graphics_buffers_preserve_byte_ranges_and_target_constraints() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [32, 32]);
    for (target, stride) in [(2, 2), (2 | 4, 2), (1, 3), (8, 1)] {
        let p = new_graphics_buffer(&e, &mut vm, 3, stride, target)?;
        let (base, size) = batch_range(&e, p as u32, 0, 0)?;
        assert_eq!(size, 3 * stride as usize);
        let (last, len) = batch_range(&e, p as u32, (2 * stride) as u32, 0)?;
        assert_eq!(len, stride as usize);
        vm.fill_guest_memory(base, 0x22, size)?;
        vm.fill_guest_memory(last, 0x77, len)?;
        let data = vm.read_native(base, size)?;
        assert_eq!(data[..2 * len], vec![0x22; 2 * len]);
        assert_eq!(data[2 * len..], vec![0x77; len]);
        assert!(batch_range(&e, p as u32, (size - 1) as u32, 2).is_err());
        buffers(&e)?.remove(&p);
        vm.release_domain_storage(base)?;
    }
    for (target, stride) in [(2, 8), (2 | 32, 2), (16, 3), (1, 0)] {
        assert!(new_graphics_buffer(&e, &mut vm, 3, stride, target).is_err());
    }
    assert!(allocate_graphics(&e, &mut vm, 3, 4, 8, 1).is_err());
    assert!(buffers(&e)?.is_empty());
    Ok(())
}

#[test]
#[ignore = "requires original UnityEngine.CoreModule with ComputeBuffer.BeginBufferWrite"]
fn original_subupdates_write_and_partial_readback() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, CB)?;
    let obj = vm.new_object(&ty)?;
    let _root = vm.root(obj)?;
    let buffer = Value::Object(obj);
    let ctor = vm.find_method(asm, CB, ".ctor", 4)?;
    vm.invoke(ctor, &[buffer.clone(), N(4), N(4), N(0), N(4)])?;
    let usage = vm.find_method(asm, CB, "get_usage", 0)?;
    assert_eq!(vm.invoke(usage, &[buffer.clone()])?.unwrap().as_i32()?, 4);
    let (base, length) = readback_range(&e, &mut vm, &buffer, None)?.unwrap();
    vm.fill_guest_memory(base, 0xcc, length)?;
    let begin = vm.find_method(asm, CB, "BeginBufferWrite", 2)?;
    let ptr = vm
        .invoke(begin.clone(), &[buffer.clone(), N(4), N(8)])?
        .unwrap()
        .as_native_int()?;
    vm.write_native(ptr as usize, &[1, 2, 3, 4, 5, 6, 7, 8])?;
    let end = vm.find_method(asm, CB, "EndBufferWrite", 1)?;
    vm.invoke(end, &[buffer.clone(), N(5)])?;
    assert!(vm.read_native(ptr as usize, 1).is_err());
    let (at, size) = readback_range(&e, &mut vm, &buffer, Some((10, 3)))?.unwrap();
    assert_eq!(
        vm.read_native(at, size)?,
        [0xcc, 1, 2, 3, 4, 5, 0xcc, 0xcc, 0xcc, 0xcc]
    );
    let pending = vm
        .invoke(begin, &[buffer.clone(), N(8), N(4)])?
        .unwrap()
        .as_native_int()?;
    vm.invoke_static(asm, CB, "DestroyBuffer", &[buffer.clone()])?;
    assert!(vm.read_native(pending as usize, 1).is_err());
    assert!(readback_range(&e, &mut vm, &buffer, None).is_err());
    assert!(vm.read_native(base, 1).is_err());
    Ok(())
}

#[test]
fn releasing_a_buffer_detaches_only_its_material_and_global_views() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [32, 32]);
    let first = new_buffer(&e, &mut vm, 4, 4, 4)?;
    let second = new_graphics_buffer(&e, &mut vm, 4, 4, 128)?;
    let a = (5, "_Source".to_string());
    let b = (5, "_Replacement".to_string());
    let c = (11, "_Source".to_string());
    for (key, p) in [(&a, first), (&b, first), (&c, second), (&b, second)] {
        let mut g = e.gfx()?;
        g.material_buffers.insert(key.clone(), p);
        let view = BufferRange {
            buffer: p,
            offset: 4,
            size: 8,
        };
        g.material_constants.insert(key.clone(), view);
        if key.0 == a.0 {
            g.global_buffers.insert(key.1.clone(), p);
            g.global_constants.insert(key.1.clone(), view);
        }
    }
    write_map::release(&e, &mut vm, first)?;
    write_map::release(&e, &mut vm, first)?;
    {
        let g = e.gfx()?;
        assert!(!g.material_buffers.contains_key(&a));
        assert!(!g.material_constants.contains_key(&a));
        assert!(!g.global_buffers.contains_key(&a.1));
        assert!(!g.global_constants.contains_key(&a.1));
        assert_eq!(g.global_buffers[&b.1], second);
        assert_eq!(g.global_constants[&b.1].buffer, second);
        for key in [&b, &c] {
            assert_eq!(g.material_buffers[key], second);
            assert_eq!(g.material_constants[key].buffer, second);
        }
    }
    assert_eq!(live_handle(&e, first as u32)?, 0);
    assert_eq!(live_handle(&e, second as u32)?, second);
    write_map::release(&e, &mut vm, second)?;
    assert!(e.gfx()?.material_buffers.is_empty());
    assert!(e.gfx()?.material_constants.is_empty());
    assert!(e.gfx()?.global_buffers.is_empty());
    assert!(e.gfx()?.global_constants.is_empty());
    Ok(())
}

#[test]
#[ignore = "requires monolithic UnityEngine.dll with ComputeBuffer.SetCounterValue and CommandBuffer.CopyCounterValue"]
fn original_legacy_counter_copies_observe_live_values_but_not_reused_wrappers() -> anyhow::Result<()>
{
    use Value::{NativeInt, Object};
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, CB)?;
    let init = |vm: &mut Runtime, object, flags| {
        vm.invoke_static(
            asm,
            CB,
            "InitBuffer",
            &[Object(object), N(3), N(4), N(flags)],
        )
    };
    let src = vm.new_object(&ty)?;
    let _src = vm.root(src)?;
    init(&mut vm, src, 2)?;
    let original = ptr(&mut vm, &Object(src))?;
    let alias = vm.new_object(&ty)?;
    let _alias = vm.root(alias)?;
    vm.set_field(alias, "m_Ptr", NativeInt(original))?;
    let dst = vm.new_object(&ty)?;
    let _dst = vm.root(dst)?;
    init(&mut vm, dst, 1)?;
    let address = lookup(&e, &mut vm, &Object(dst))?.base;
    vm.fill_guest_memory(address, 0xcc, 12)?;
    let set = vm.find_method(asm, CB, "SetCounterValue", 1)?;
    vm.invoke(set.clone(), &[Object(alias), N(-3)])?;
    vm.invoke_static(asm, CB, "CopyCount", &[Object(src), Object(dst), N(8)])?;
    assert_eq!(vm.read_native(address + 8, 4)?, (-3i32).to_le_bytes());
    let before = vm.read_native(address, 12)?;
    for offset in [-1, 9, i32::MAX] {
        let args = [Object(src), Object(dst), N(offset)];
        assert!(copy_counter(&e, &mut vm, &args).is_err());
        assert!(recorded::Recorded::capture(&e, &mut vm, "CopyCounterValue", &args).is_err());
    }
    assert_eq!(vm.read_native(address, 12)?, before);
    let invalid = [Object(dst), N(7)];
    assert!(set_counter(&e, &mut vm, &invalid).is_err());
    let list = vm.new_object(&vm.find_type(asm, LIST)?)?;
    let _list = vm.root(list)?;
    let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let copy = vm.find_method(asm, LIST, "CopyCounterValue", 3)?;
    vm.invoke(copy, &[Object(list), Object(src), Object(dst), N(4)])?;
    let read = vm.find_method(asm, CB, "InternalGetData", 2)?;
    let int = vm.builtin("System.Int32");
    let output = vm.new_array(int.clone(), vec![N(0); 3])?;
    let _output = vm.root(output)?;
    for x in [0, i32::MIN, 0x70000001] {
        vm.invoke(set.clone(), &[Object(alias), N(x)])?;
        bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
        vm.invoke(read.clone(), &[Object(dst), Object(output), N(4)])?;
        assert_eq!(
            vm.array_values(&Object(output))?,
            [N(i32::from_le_bytes([0xcc; 4])), N(x), N(-3)]
        );
    }
    let clear = vm.find_method(asm, LIST, "Clear", 0)?;
    vm.invoke(clear, &[Object(list)])?;
    let list_ty = vm.find_type(asm, LIST)?;
    let global = vm.find_method_by_signature(&list_ty, "SetGlobalBuffer", &[int, ty])?;
    let key = e.gfx()?.property_id("_Input");
    vm.invoke(global, &[Object(list), N(key), Object(src)])?;
    bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
    assert_eq!(e.gfx()?.global_buffers["_Input"], original);
    let other = ptr(&mut vm, &Object(dst))?;
    e.gfx()?.global_buffers.insert("_Input".into(), other);
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(alias)])?;
    assert_eq!(binding_id(&e, &mut vm, &Object(src))?, 0);
    let intptr = vm.builtin("System.IntPtr");
    let array = vm.new_array(intptr, vec![NativeInt(-1)])?;
    let _array = vm.root(array)?;
    let out = Value::ByRef(ManagedByRef::ArrayElement { array, index: 0 });
    let native = vm.find_method(asm, CB, "INTERNAL_CALL_GetNativeBufferPtr", 2)?;
    assert!(vm.invoke(native, &[Object(src), out]).is_err());
    assert_eq!(vm.array_values(&Object(array))?, [NativeInt(-1)]);
    for name in ["get_count", "get_stride"] {
        let get = vm.find_method(asm, CB, name, 0)?;
        assert!(vm.invoke(get, &[Object(src)]).is_err());
    }
    assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
    init(&mut vm, src, 4)?;
    assert_ne!(ptr(&mut vm, &Object(src))?, original);
    assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
    assert_eq!(e.gfx()?.global_buffers["_Input"], other);
    for obj in [src, dst] {
        vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(obj)])?;
    }
    Ok(())
}

#[test]
#[ignore = "requires original CoreModule with both CommandBuffer global constant buffer calls"]
fn original_global_constant_commands_check_byte_ranges_and_track_the_original_handle()
-> anyhow::Result<()> {
    use Value::{NativeInt, Object};
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let property = e.gfx()?.property_id("_Params");
    for (owner, method) in [
        (CB, "SetGlobalConstantBufferInternal"),
        (GB, "SetGlobalConstantGraphicsBufferInternal"),
    ] {
        let list = vm.new_object(&vm.find_type(asm, LIST)?)?;
        let _list = vm.root(list)?;
        let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
        vm.invoke(ctor, &[Object(list)])?;
        let obj = vm.new_object(&vm.find_type(asm, owner)?)?;
        let _obj = vm.root(obj)?;
        let allocate = |vm: &mut Runtime| {
            if owner == CB {
                new_buffer(&e, vm, 4, 4, 8)
            } else {
                new_graphics_buffer(&e, vm, 4, 4, 512)
            }
        };
        let original = allocate(&mut vm)?;
        vm.set_field(obj, "m_Ptr", NativeInt(original))?;
        let base = buffers(&e)?[&original].base;
        for (offset, size) in [(2, 4), (8, 12), (4, -1), (16, 0)] {
            let args = [Object(obj), N(property), N(offset), N(size)];
            assert!(recorded::Recorded::capture(&e, &mut vm, method, &args).is_err());
        }
        let set = vm.find_method(asm, LIST, method, 4)?;
        vm.invoke(set, &[Object(list), Object(obj), N(property), N(4), N(8)])?;
        assert!(!e.gfx()?.global_constants.contains_key("_Params"));
        for value in [0x147u32, 0x80000000] {
            vm.write_native(base + 4, &value.to_le_bytes())?;
            vm.write_native(base + 8, &(!value).to_le_bytes())?;
            bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
            let view = e.gfx()?.global_constants["_Params"];
            assert_eq!(view.buffer, original);
            assert_eq!(words(&e, &mut vm, view)?, Some(vec![value, !value]));
        }
        vm.invoke_static(asm, owner, "DestroyBuffer", &[Object(obj)])?;
        assert!(!e.gfx()?.global_constants.contains_key("_Params"));
        let replacement = allocate(&mut vm)?;
        vm.set_field(obj, "m_Ptr", NativeInt(replacement))?;
        let sentinel = BufferRange::whole(replacement);
        e.gfx()?.global_constants.insert("_Params".into(), sentinel);
        assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
        assert_eq!(e.gfx()?.global_constants["_Params"], sentinel);
        vm.invoke_static(asm, owner, "DestroyBuffer", &[Object(obj)])?;
    }
    Ok(())
}

#[test]
#[ignore = "requires original CoreModule with Graphics and CommandBuffer.CopyBufferImpl"]
fn original_buffer_copies_validate_targets_and_read_live_bytes_across_different_strides()
-> anyhow::Result<()> {
    use Value::{NativeInt, Object};
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    const COPY: &str = "CopyBufferImpl";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, GB)?;
    let src = vm.new_object(&ty)?;
    let _src = vm.root(src)?;
    let dst = vm.new_object(&ty)?;
    let _dst = vm.root(dst)?;
    let args = [Object(src), Object(dst)];
    for (source, dest, count) in [(1, 8, 3), (4, 32, 3), (4, 8, 2)] {
        let p = new_graphics_buffer(&e, &mut vm, 4, 3, source)?;
        let q = new_graphics_buffer(&e, &mut vm, count, 4, dest)?;
        vm.set_field(src, "m_Ptr", NativeInt(p))?;
        vm.set_field(dst, "m_Ptr", NativeInt(q))?;
        let base = buffers(&e)?[&q].base;
        vm.fill_guest_memory(base, 0xcc, 8)?;
        assert!(modern::copy_whole(&e, &mut vm, &args).is_err());
        assert!(recorded::Recorded::capture(&e, &mut vm, COPY, &args).is_err());
        assert_eq!(vm.read_native(base, 8)?, [0xcc; 8]);
        write_map::release(&e, &mut vm, p)?;
        write_map::release(&e, &mut vm, q)?;
    }
    let p = new_graphics_buffer(&e, &mut vm, 4, 3, 1 | 4)?;
    let q = new_graphics_buffer(&e, &mut vm, 3, 4, 32 | 8)?;
    vm.set_field(src, "m_Ptr", NativeInt(p))?;
    vm.set_field(dst, "m_Ptr", NativeInt(q))?;
    let from = buffers(&e)?[&p].base;
    let to = buffers(&e)?[&q].base;
    vm.write_native(from, b"0123456789ab")?;
    vm.invoke_static(asm, "UnityEngine.Graphics", COPY, &args)?;
    assert_eq!(vm.read_native(to, 12)?, b"0123456789ab".to_vec());
    let list = vm.new_object(&vm.find_type(asm, LIST)?)?;
    let _list = vm.root(list)?;
    let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let record = vm.find_method(asm, LIST, COPY, 2)?;
    vm.invoke(record, &[Object(list), Object(src), Object(dst)])?;
    for byte in [0x9d, 0x31] {
        vm.fill_guest_memory(from, byte, 12)?;
        bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
        assert_eq!(vm.read_native(to, 12)?, [byte; 12]);
    }
    vm.invoke_static(asm, GB, "DestroyBuffer", &[Object(src)])?;
    let replacement = new_graphics_buffer(&e, &mut vm, 4, 3, 1 | 4)?;
    vm.set_field(src, "m_Ptr", NativeInt(replacement))?;
    assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
    assert_eq!(vm.read_native(to, 12)?, [0x31; 12]);
    for obj in [src, dst] {
        vm.invoke_static(asm, GB, "DestroyBuffer", &[Object(obj)])?;
    }
    Ok(())
}
