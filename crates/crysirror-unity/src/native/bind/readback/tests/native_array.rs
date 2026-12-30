// SPDX-License-Identifier: MPL-2.0
use super::*;
use Value::{I32, NativeInt, Object};
use crysirror_dotnet::clr::{MethodHandle, metadata::TypeSig};

#[test]
fn zero_capacity_is_a_short_destination_and_disposed_outputs_report_errors() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = session::empty_engine("", [32, 32]);
    let desc = vm.allocate_domain_storage(16, 8)?;
    vm.fill_guest_memory(desc, 0, 16)?;
    let descriptor = NativeInt(desc as isize);
    let source = || Some(Source::Texture(vec![vec![1, 2, 3]], [1, 1, 1]));
    let empty = Destination::read(&e, &mut vm, &descriptor)?;
    assert!(empty.is_some());
    let mut request = stage(&mut vm, source(), empty)?;
    request.publish(&e, &mut vm, 0)?;
    assert!(request.has_error(&e, &vm));
    assert!(request.base.is_none());
    assert!(Destination::read(&e, &mut vm, &NativeInt(0))?.is_none());
    let storage = vm.allocate_domain_storage(16, 8)?;
    vm.fill_guest_memory(storage, 0xee, 16)?;
    vm.write_native(desc, &((storage + 4) as u64).to_le_bytes())?;
    vm.write_native(desc + 8, &8i64.to_le_bytes())?;
    let dst = Destination::read(&e, &mut vm, &descriptor)?;
    let mut live = stage(&mut vm, source(), dst)?;
    vm.release_domain_storage(desc)?;
    live.publish(&e, &mut vm, 2)?;
    assert!(!live.has_error(&e, &vm));
    assert_eq!(live.address(&e, &mut vm, 0)?, storage + 4);
    let mut wanted = [0xee; 16];
    wanted[4..7].copy_from_slice(&[1, 2, 3]);
    assert_eq!(vm.read_native(storage, 16)?, wanted);
    vm.release_domain_storage(storage)?;
    let replacement = vm.allocate_domain_storage(16, 8)?;
    assert!(live.has_error(&e, &vm));
    assert!(live.address(&e, &mut vm, 0).is_err());
    vm.release_domain_storage(replacement)?;
    vm.release_domain_storage(live.base.unwrap())?;
    Ok(())
}

#[test]
#[ignore = "requires original CoreModule with RequestIntoNativeArray<T> and GetData<T>"]
fn original_native_array_slice_preserves_byte_capacity_and_typed_view_lengths() -> anyhow::Result<()>
{
    const CB: &str = "UnityEngine.ComputeBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for module in ["mscorlib.dll", "netstandard.dll"] {
        if dir.join(module).is_file() {
            vm.load_assembly(&std::fs::read(dir.join(module))?)?;
        }
    }
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let (api, request) = types(&e);
    let owner = vm.find_type(asm, api)?;
    let ty = vm.find_type(asm, request)?;
    let buffer_ty = vm.find_type(asm, CB)?;
    let src = vm.new_object(&buffer_ty)?;
    let _src = vm.root(src)?;
    let ctor = vm.find_method(asm, CB, ".ctor", 2)?;
    vm.invoke(ctor, &[Object(src), I32(3), I32(4)])?;
    let (base, _) = bind::compute::readback_range(&e, &mut vm, &Object(src), None)?.unwrap();
    vm.write_native(base, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12])?;
    let capacity = vm.allocate_domain_storage(16, 16)?;
    vm.fill_guest_memory(capacity, 0xaa, 16)?;
    let int = vm.builtin("System.Int32");
    let mut array = vm.find_type(asm, "Unity.Collections.NativeArray`1")?;
    array.generic_args = vec![int.clone()].into();
    let blank = vm.default_value(&array)?;
    let cell = vm.new_array(array, vec![blank])?;
    let _cell = vm.root(cell)?;
    let out = Value::ByRef(ManagedByRef::ArrayElement {
        array: cell,
        index: 0,
    });
    put_fields(
        &mut vm,
        &out,
        &[
            ("m_Buffer", NativeInt((capacity + 4) as isize)),
            ("m_Length", I32(2)),
            ("m_AllocatorLabel", I32(4)),
        ],
    )?;
    let module = vm.assembly(asm)?;
    let methods = module
        .type_def(owner.token)?
        .methods
        .iter()
        .copied()
        .filter(|&token| {
            module.method(token).is_ok_and(|m| {
                m.name == "RequestIntoNativeArray"
                    && m.signature.generic_arity == 1
                    && matches!(
                        m.signature.params.as_slice(),
                        [TypeSig::ByRef(_), TypeSig::Class(buf), TypeSig::I4, TypeSig::I4, _]
                            if *buf == buffer_ty.token
                    )
            })
        })
        .collect::<Vec<_>>();
    let [token] = methods.as_slice() else {
        anyhow::bail!("missing typed readback overload")
    };
    let mut submit = MethodHandle::new(asm, *token);
    submit.method_args = vec![int].into();
    let r = vm
        .invoke(
            submit,
            &[out.clone(), Object(src), I32(7), I32(3), Value::Null],
        )?
        .unwrap();
    let boxed = vm.box_value(r, &ty)?.as_object()?;
    let _request = vm.root(boxed)?;
    let req = Value::ByRef(ManagedByRef::Boxed(boxed));
    // A descriptor lives on the caller's stack and the NativeArray header
    // may change before the engine publishes to the original storage.
    put_fields(
        &mut vm,
        &out,
        &[("m_Buffer", NativeInt(0)), ("m_Length", I32(0))],
    )?;
    vm.fill_guest_memory(base, 0xcc, 12)?;
    assert_eq!(vm.read_native(capacity, 16)?, [0xaa; 16]);
    let wait = vm.find_method(asm, request, "WaitForCompletion", 0)?;
    vm.invoke(wait, &[req.clone()])?;
    let mut expected = [0xaa; 16];
    expected[4..11].copy_from_slice(&[4, 5, 6, 7, 8, 9, 10]);
    assert_eq!(vm.read_native(capacity, 16)?, expected);
    for (element, len) in [
        ("System.Byte", 7),
        ("System.UInt16", 3),
        ("System.Int32", 1),
    ] {
        let mut get = vm.find_method(asm, request, "GetData", 1)?;
        get.method_args = vec![vm.builtin(element)].into();
        let view = vm.invoke(get, &[req.clone(), I32(0)])?.unwrap();
        assert_eq!(get_field(&vm, &view, "m_Length")?.as_i32()?, len);
        assert_eq!(
            get_field(&vm, &view, "m_Buffer")?.as_native_int()? as usize,
            capacity + 4
        );
    }
    vm.release_domain_storage(capacity)?;
    let error = vm.find_method(asm, request, "get_hasError", 0)?;
    assert_eq!(vm.invoke(error, &[req])?.unwrap().as_i32()?, 1);
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(src)])?;
    Ok(())
}
