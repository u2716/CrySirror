// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use anyhow::{Context, Result};
use crysirror_dotnet::clr::{Value as V, metadata::Constant};

#[test]
fn indirect_view_keeps_record_bounds_and_rejects_incompatible_uavs() -> Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("2023.1.22f1", [32, 32]);
    for (handle, access) in [
        (new_buffer(&e, &mut vm, 2, 16, 256)?, BufferUav::Indirect),
        (
            new_graphics_buffer(&e, &mut vm, 2, 16, 256)?,
            BufferUav::Indirect,
        ),
        (new_buffer(&e, &mut vm, 2, 16, 1)?, BufferUav::Ordinary),
        (
            new_graphics_buffer(&e, &mut vm, 2, 16, 32)?,
            BufferUav::Ordinary,
        ),
        (new_buffer(&e, &mut vm, 2, 16, 4)?, BufferUav::Counted),
        (
            new_graphics_buffer(&e, &mut vm, 2, 16, 4)?,
            BufferUav::Ordinary,
        ),
        (
            new_graphics_buffer(&e, &mut vm, 2, 16, 128)?,
            BufferUav::Counted,
        ),
        (new_buffer(&e, &mut vm, 2, 16, 16)?, BufferUav::Ordinary),
    ] {
        let b = buffers(&e)?[&handle];
        assert_eq!(b.uav, access);
        let words = [9u32, 8, 7, 6, 5, 4, 0xfeed, 0xffffffff];
        let input = words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        vm.write_native(b.base, &input)?;
        let mut budget = 32;
        let mut view = snapshot_buffer(&mut vm, b, true, &mut budget);
        if access == BufferUav::Indirect {
            let view = view.as_mut().unwrap();
            assert_eq!(view.stride, 4);
            assert_eq!(view.data, words);
            view.data[7] = 0;
            assert_eq!(budget, 0);
            let mut short = 31;
            assert!(snapshot_buffer(&mut vm, b, true, &mut short).is_err());
            assert_eq!(short, 31);
        } else {
            assert!(view.is_err());
            assert_eq!(budget, 32);
        }
        let mut available = 32;
        let ordinary = snapshot_buffer(&mut vm, b, false, &mut available)?;
        assert_eq!(ordinary.stride, 16);
        assert_eq!(ordinary.data, words);
        assert_eq!(buffers(&e)?[&handle].stride, 16);
    }
    Ok(())
}

#[test]
#[ignore = "requires UNITY_DATA, UNITY_QA_STATE and the original Mono CoreModule"]
fn installed_indirect_compute_buffer_clear_and_readback() -> Result<()> {
    clear_and_readback(CB, "UnityEngine.ComputeBufferType")
}

#[test]
#[ignore = "requires UNITY_DATA, UNITY_QA_STATE and a Mono CoreModule with GraphicsBuffer.IndirectArguments"]
fn installed_indirect_graphics_buffer_clear_and_readback() -> Result<()> {
    clear_and_readback(GB, "UnityEngine.GraphicsBuffer+Target")
}

fn clear_and_readback(owner: &str, enum_type: &str) -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    // Recent CoreModule SetData wrappers use the managed kernel helpers.
    for name in [
        "Unity.Scripting.dll",
        "UnityEngine.ScriptingModule.dll",
        "UnityEngine.ManagedKernelModule.dll",
        "UnityEngine.BurstModule.dll",
    ] {
        let dependency = dir.join(name);
        if dependency.is_file() {
            vm.load_assembly(&std::fs::read(dependency)?)?;
        }
    }
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version, [32, 32], Some(24));
    bind::install(&mut vm, &e);
    let enums = vm.find_type(asm, enum_type)?;
    let module = vm.assembly(asm)?;
    let field = module
        .type_def(enums.token)?
        .fields
        .iter()
        .filter_map(|&t| module.field(t).ok())
        .find(|f| f.name == "IndirectArguments")
        .context("missing IndirectArguments constant")?;
    assert_eq!(field.constant, Some(Constant::I4(256)), "{enum_type}");

    let mut programs =
        kernel::tests::original_programs(&[("DepthOfFieldClearIndirectArgs", "KClear")])?;
    let (_, index, fields) = programs.pop().context("missing original clear kernel")?;
    let kernel = load(&fields, index, &[], &[])?;
    assert!(kernel.typed_buffers.contains(&0));
    assert!(
        kernel
            .views
            .iter()
            .any(|(write, slot, name)| *write && *slot == 0 && name == "_IndirectBuffer")
    );
    let ty = vm.find_type(asm, CS)?;
    let shader = vm.new_object(&ty)?;
    let id = bind::material::new_asset(&e, &mut vm, shader, 72, "indirect test", fields)?;
    assert_eq!(kernel::group_size(&e, id, index as i32)?, [2, 1, 1]);
    let buffer_ty = vm.find_type(asm, owner)?;
    let int = vm.builtin("System.Int32");
    let set_buffer = vm.find_method_by_signature(
        &ty,
        "SetBuffer",
        &[int.clone(), int.clone(), buffer_ty.clone()],
    )?;
    let dispatch = vm.find_method(asm, CS, "Dispatch", 4)?;
    let sig = [
        vm.builtin("System.Array"),
        int.clone(),
        int.clone(),
        int.clone(),
    ];
    let upload = vm.find_method_by_signature(&buffer_ty, "SetData", &sig)?;
    let download = vm.find_method_by_signature(&buffer_ty, "GetData", &sig)?;
    let pid = e.gfx()?.property_id("_IndirectBuffer");
    let n = V::I32;
    let sentinels = [12, 13, 14, 15, 16, 17, -1, 0x5a5a5a5a];
    let src = vm.new_array(int.clone(), sentinels.map(n).to_vec())?;
    let _hold = vm.root(src)?;
    // Eight DWORDs, once as an indirect view over two 16-byte records,
    // once as individual words. Raw storage must not acquire a typed view.
    let raw = if owner == CB { 1 } else { 32 };
    for (kind, count, stride) in [(256, 2, 16), (256, 8, 4), (raw, 8, 4)] {
        let obj = vm.new_object(&buffer_ty)?;
        let _keep = vm.root(obj)?;
        let args = if owner == CB {
            vec![n(count), n(stride), n(kind), n(0)]
        } else if vm.find_method(asm, GB, "InitBuffer", 4).is_ok() {
            vec![n(kind), n(0), n(count), n(stride)]
        } else {
            vec![n(kind), n(count), n(stride)]
        };
        let ptr = vm
            .invoke_static(asm, owner, "InitBuffer", &args)?
            .context("InitBuffer")?;
        vm.set_field(obj, "m_Ptr", ptr)?;
        let transfer = |array| [V::Object(obj), V::Object(array), n(0), n(0), n(8)];
        vm.invoke(upload.clone(), &transfer(src))?;
        vm.invoke(
            set_buffer.clone(),
            &[V::Object(shader), n(index as i32), n(pid), V::Object(obj)],
        )?;
        vm.invoke(
            dispatch.clone(),
            &[V::Object(shader), n(index as i32), n(1), n(1), n(1)],
        )?;
        let dst = vm.new_array(int.clone(), vec![n(-2); 8])?;
        let _hold_dst = vm.root(dst)?;
        vm.invoke(download.clone(), &transfer(dst))?;
        let expected = if kind == 256 {
            [0, 1, 1, 0, 1, 1, sentinels[6], sentinels[7]]
        } else {
            // Dispatch reports failure via e.warn and publishes no writes.
            assert!(run(&e, &mut vm, id, index as i32, [1; 3]).is_err());
            sentinels
        };
        assert_eq!(
            vm.array_values(&V::Object(dst))?,
            expected.map(n).to_vec(),
            "{owner} {kind}:{stride}"
        );
        for (property, expected) in [("get_count", count), ("get_stride", stride)] {
            let getter = vm.find_method(asm, owner, property, 0)?;
            assert_eq!(
                vm.invoke(getter, &[V::Object(obj)])?
                    .context(property)?
                    .as_i32()?,
                expected
            );
        }
    }
    Ok(())
}
