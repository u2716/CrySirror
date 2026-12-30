// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use Value::{I32, NativeInt, Object};

#[test]
#[ignore = "requires original CoreModule with CommandBuffer.Internal_RequestAsyncReadback_2"]
fn original_partial_reads_keep_staged_bytes_and_reject_recycled_sources() -> anyhow::Result<()> {
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    const CB: &str = "UnityEngine.ComputeBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let list = vm.new_object(&vm.find_type(asm, LIST)?)?;
    let _list = vm.root(list)?;
    let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let source = vm.new_object(&vm.find_type(asm, CB)?)?;
    let _src = vm.root(source)?;
    let ctor = vm.find_method(asm, CB, ".ctor", 2)?;
    vm.invoke(ctor, &[Object(source), I32(3), I32(4)])?;
    let (base, _) = compute::readback_range(&e, &mut vm, &Object(source), None)?.unwrap();
    let read = vm.find_method(asm, LIST, "Internal_RequestAsyncReadback_2", 5)?;
    for (size, offset) in [(5, 7), (0, 12), (6, 7)] {
        vm.invoke(
            read.clone(),
            &[
                Object(list),
                Object(source),
                I32(size),
                I32(offset),
                Value::Null,
                NativeInt(0),
            ],
        )?;
    }
    assert!(requests(&e)?.live.is_empty());
    for n in [7, 9] {
        vm.fill_guest_memory(base + 7, n, 5)?;
        bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
    }
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(source)])?;
    bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
    let p = compute::new_buffer(&e, &mut vm, 3, 4, 0)?;
    vm.set_field(source, "m_Ptr", NativeInt(p))?;
    let (replacement, _) = compute::readback_range(&e, &mut vm, &Object(source), None)?.unwrap();
    vm.fill_guest_memory(replacement, 0x77, 12)?;
    bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
    complete(&e, &mut vm, None)?;
    let mut q = requests(&e)?;
    assert_eq!(q.live.len(), 12);
    for (i, r) in q.live.values_mut().enumerate() {
        assert!(r.completed.is_some());
        if matches!(i, 0 | 3) {
            assert!(!r.error);
            assert_eq!(r.layer_size, 5);
            let addr = r.address(&e, &mut vm, 0)?;
            assert_eq!(vm.read_native(addr, 5)?, [if i == 0 { 7 } else { 9 }; 5]);
        } else {
            assert!(r.error);
            assert!(r.base.is_none());
            assert!(r.address(&e, &mut vm, 0).is_err());
        }
    }
    drop(q);
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(source)])?;
    Ok(())
}
