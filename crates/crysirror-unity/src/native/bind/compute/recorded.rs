// SPDX-License-Identifier: MPL-2.0
//! Arrays and native slices belong to the caller only during recording.
//! Keep their payloads immutable across command list snapshots and replays.
use super::*;
use std::sync::Arc;

pub(in crate::native::bind) enum Recorded {
    // Keep managed roots, but a wrapper must not redirect an old command
    // to another allocation. Only the values in the allocation are live.
    Operands {
        first: usize,
        handle: isize,
        second: Option<isize>,
    },
    Keyword {
        shader: i32,
        name: String,
        enabled: bool,
    },
    Parameter {
        key: String,
        data: managed::Value,
    },
    Upload {
        handle: isize,
        offset: usize,
        bytes: Vec<u8>,
    },
}

impl Recorded {
    pub(in crate::native::bind) fn target_only(&self) -> bool {
        !matches!(self, Self::Operands { .. })
    }

    fn operands(e: &Engine, vm: &mut Runtime, args: &[Value], first: usize, pair: bool) -> R<Self> {
        let mut operand = |i: usize| {
            let value = args
                .get(i)
                .ok_or_else(|| host("missing command buffer operand"))?;
            let handle = binding_id(e, vm, value)?;
            if handle == 0 {
                return Err(host("released command buffer operand"));
            }
            Ok(handle)
        };
        Ok(Self::Operands {
            first,
            handle: operand(first)?,
            second: pair.then(|| operand(first + 1)).transpose()?,
        })
    }

    pub(in crate::native::bind) fn capture(
        e: &Engine,
        vm: &mut Runtime,
        name: &str,
        args: &[Value],
    ) -> R<Option<Arc<Self>>> {
        let name = name.strip_suffix("_Injected").unwrap_or(name);
        let name = name.strip_prefix("INTERNAL_CALL_").unwrap_or(name);
        let op = match name {
            "CopyBufferImpl" => {
                modern::copy_views(e, vm, args)?;
                Self::operands(e, vm, args, 0, true)?
            }
            "CopyCounterValue" | "CopyCounterValueCC" | "CopyCounterValueGC"
            | "CopyCounterValueCG" | "CopyCounterValueGG" => {
                // Validate byte bounds now, read the hidden count at replay.
                counter_copy(e, vm, args)?;
                Self::operands(e, vm, args, 0, true)?
            }
            "InternalSetComputeBufferCounterValue"
            | "InternalSetGraphicsBufferCounterValue"
            | "SetComputeBufferCounterValue" => {
                let [target, value] = args else {
                    return Err(host("counter update arguments"));
                };
                value.as_i32()?;
                require_counter(&lookup(e, vm, target)?)?;
                Self::operands(e, vm, args, 0, false)?
            }
            "Internal_DispatchComputeIndirect"
            | "Internal_DispatchComputeIndirectGraphicsBuffer" => {
                let [_, _, buffer, offset] = args else {
                    return Err(host("indirect dispatch arguments"));
                };
                // An earlier dispatch or CopyCount may generate the uint3.
                // Check its view now without retaining an address or data.
                execute::indirect_address(lookup(e, vm, buffer)?, index(offset)?)?;
                Self::operands(e, vm, args, 2, false)?
            }
            // Null bindings explicitly unbind and have no resource identity.
            // The global resource command has (nameID, value), while a
            // global constant range has (buffer, nameID, offset, size).
            "SetGlobalBuffer" | "SetGlobalBufferInternal" | "SetGlobalGraphicsBufferInternal"
                if args.len() == 2 && !args[1].is_null() =>
            {
                Self::operands(e, vm, args, 1, false)?
            }
            "SetGlobalConstantBuffer"
            | "SetGlobalConstantBufferInternal"
            | "SetGlobalConstantGraphicsBufferInternal" => {
                let [buffer, _, offset, size] = args else {
                    return Err(host("global constant buffer arguments"));
                };
                let r = constant::binding(e, vm, buffer, offset, size)?;
                if buffer.is_null() {
                    return Ok(None);
                }
                Self::Operands {
                    first: 0,
                    handle: r.buffer,
                    second: None,
                }
            }
            "SetComputeBufferParam"
            | "Internal_SetComputeBufferParam"
            | "Internal_SetComputeGraphicsBufferParam"
                if args.len() == 4 =>
            {
                index(&args[1])?;
                if args[3].is_null() {
                    return Ok(None);
                }
                Self::operands(e, vm, args, 3, false)?
            }
            "SetComputeConstantBufferParam"
            | "Internal_SetComputeConstantComputeBufferParam"
            | "Internal_SetComputeConstantGraphicsBufferParam" => {
                let [_, _, buffer, offset, size] = args else {
                    return Err(host("compute constant buffer arguments"));
                };
                let r = constant::binding(e, vm, buffer, offset, size)?;
                if buffer.is_null() {
                    return Ok(None);
                }
                Self::Operands {
                    first: 2,
                    handle: r.buffer,
                    second: None,
                }
            }
            "EnableComputeKeyword" | "DisableComputeKeyword" | "SetComputeKeyword" => {
                let (shader, keyword, enabled) = match (name, args) {
                    ("EnableComputeKeyword", [s, k]) => (s, k, true),
                    ("DisableComputeKeyword", [s, k]) => (s, k, false),
                    ("SetComputeKeyword", [s, k, v]) => (s, k, crate::native::math::bool_arg(v)?),
                    _ => return Err(host("compute keyword arguments")),
                };
                let shader = e.world()?.id(shader)?;
                // The struct contains a managed string. Resolve it now while
                // its owner and index can still be checked, then retain only
                // the immutable name for repeated execution.
                let name =
                    super::super::shader_keywords::compute_space::resolve(e, vm, shader, keyword)?
                        .ok_or_else(|| host("invalid ComputeShader local keyword"))?;
                Self::Keyword {
                    shader,
                    name,
                    enabled,
                }
            }
            "Internal_SetComputeInts"
            | "Internal_SetComputeFloats"
            | "SetComputeVectorArrayParam"
            | "SetComputeMatrixArrayParam" => {
                let [_, id, array] = args else {
                    return Err(host("compute parameter array arguments"));
                };
                let kind = match name {
                    "Internal_SetComputeInts" => ArrayKind::Ints,
                    "SetComputeVectorArrayParam" => ArrayKind::Vectors,
                    "SetComputeMatrixArrayParam" => ArrayKind::Matrices,
                    _ => ArrayKind::Floats,
                };
                Self::Parameter {
                    key: property_id(e, vm, id)?.to_string(),
                    data: parameter_array(e, vm, array, kind)?,
                }
            }
            "InternalSetComputeBufferData"
            | "InternalSetGraphicsBufferData"
            | "InternalSetComputeBufferNativeData"
            | "InternalSetGraphicsBufferNativeData" => {
                let [dst, src, from, to, count, width] = args else {
                    return Err(host("buffer upload arguments"));
                };
                let (count, width) = (index(count)?, index(width)?);
                let (start, len) = transfer_range(index(from)?, count, width)?;
                let (offset, _) = transfer_range(index(to)?, count, width)?;
                let handle = ptr(vm, dst)?;
                let target = buffers(e)?
                    .get(&handle)
                    .copied()
                    .ok_or_else(|| host("released upload target"))?;
                range(target, offset, len)?;
                let bytes = if name.ends_with("NativeData") {
                    native_upload::snapshot(e, vm, src, start, len)?
                } else {
                    array_slice(vm, src, start, len, width)?
                };
                Self::Upload {
                    handle,
                    offset,
                    bytes,
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(Arc::new(op)))
    }

    /// Validate before any earlier write is published. Recheck at use as
    /// another command (e.g. a wait callback) can dispose or replace a buffer.
    pub(in crate::native::bind) fn validate(
        &self,
        e: &Engine,
        vm: &mut Runtime,
        args: &[Value],
    ) -> R<()> {
        let mut check = |i: usize, expected: isize| -> R<()> {
            let value = args
                .get(i)
                .ok_or_else(|| host("missing command buffer operand"))?;
            if binding_id(e, vm, value)? != expected {
                return Err(host("recorded buffer was released or replaced"));
            }
            Ok(())
        };
        match self {
            Self::Operands {
                first,
                handle,
                second,
            } => {
                check(*first, *handle)?;
                if let Some(next) = second {
                    check(*first + 1, *next)?;
                }
            }
            Self::Upload { handle, .. } => check(0, *handle)?,
            Self::Keyword { .. } | Self::Parameter { .. } => {}
        }
        Ok(())
    }

    /// Returns true for self-contained snapshots. A validated live command
    /// continues through the same dispatch path as its direct counterpart.
    pub(in crate::native::bind) fn replay(
        &self,
        e: &Engine,
        vm: &mut Runtime,
        args: &[Value],
    ) -> R<bool> {
        self.validate(e, vm, args)?;
        let target = args
            .first()
            .ok_or_else(|| host("missing compute command target"))?;
        match self {
            Self::Operands { .. } => return Ok(false),
            Self::Keyword {
                shader,
                name,
                enabled,
            } => {
                if e.world()?.id(target)? != *shader {
                    return Err(host("compute keyword owner has changed"));
                }
                super::super::shader_keywords::set_compute(e, *shader, name.clone(), *enabled)?;
            }
            Self::Parameter { key, data } => param(e, target, key.clone(), data.clone())?,
            Self::Upload { offset, bytes, .. } => {
                let b = lookup(e, vm, target)?;
                let at = range(b, *offset, bytes.len())?;
                if !bytes.is_empty() {
                    vm.write_native(at, bytes)?;
                    written(e, vm, b)?;
                }
            }
        }
        Ok(true)
    }
}

fn array_slice(
    vm: &mut Runtime,
    src: &Value,
    start: usize,
    len: usize,
    width: usize,
) -> R<Vec<u8>> {
    let array = src.as_object()?;
    let ObjectData::Array {
        element_type,
        elements,
        ..
    } = vm.heap.get(array)?
    else {
        return Err(host("expected managed buffer upload array"));
    };
    let count = elements.len();
    let ty = element_type.clone();
    let blank = vm.default_value(&ty)?;
    if width == 0 || vm.native_value_image(&ty, &blank)?.len() != width {
        return Err(host("buffer upload element layout mismatch"));
    }
    let end = start
        .checked_add(len)
        .ok_or_else(|| host("buffer upload overflow"))?;
    if start % width != 0 || len % width != 0 || end / width > count {
        return Err(host("upload exceeds managed array or splits an element"));
    }
    if start == 0 && end / width == count {
        return Ok(vm.native_array_image(src, &ty)?.1.into_owned());
    }
    // Recording a slice must not allocate a native image of the entire
    // backing array, which may be a much larger reused List<T> capacity.
    let mut bytes = Vec::with_capacity(len);
    for index in start / width..end / width {
        let value = vm.read_byref(&ManagedByRef::ArrayElement { array, index })?;
        bytes.extend_from_slice(&vm.native_value_image(&ty, &value)?);
    }
    Ok(bytes)
}

#[test]
fn recorded_arrays_keep_integer_bits_and_checked_source_slices() -> anyhow::Result<()> {
    use Value::{I32, Object};
    let mut vm = Runtime::with_game_config(Default::default());
    let e = crate::native::session::empty_engine("", [32, 32]);
    let integer = vm.builtin("System.Int32");
    let array = vm.new_array(integer, vec![I32(19), I32(0x70000001), I32(-9)])?;
    let values = Object(array);
    let args = [Value::Null, I32(4), values.clone()];
    let op = Recorded::capture(&e, &mut vm, "Internal_SetComputeInts", &args)?.unwrap();
    let bytes = array_slice(&mut vm, &values, 4, 8, 4)?;
    assert!(array_slice(&mut vm, &values, 4, 10, 4).is_err());
    assert!(array_slice(&mut vm, &values, 0, 2, 2).is_err());
    vm.write_byref(&ManagedByRef::ArrayElement { array, index: 1 }, I32(12))?;
    let Recorded::Parameter {
        key,
        data: managed::Value::Bytes(raw),
    } = op.as_ref()
    else {
        anyhow::bail!("expected recorded integer parameter")
    };
    assert_eq!(key, "4");
    assert_eq!(raw[4..], bytes);
    assert_eq!(bytes, [1, 0, 0, 0x70, 247, 255, 255, 255]);
    Ok(())
}

#[test]
#[ignore = "requires original CoreModule with CommandBuffer.InternalSetComputeBufferNativeData"]
fn original_command_uploads_snapshot_sources_and_replay_in_order() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use Value::{I32, Object};
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let list = vm.new_object(&vm.find_type(asm, LIST)?)?;
    let _list_root = vm.root(list)?;
    let ctor = vm.find_method(asm, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let dst = vm.new_object(&vm.find_type(asm, CB)?)?;
    let _dst_root = vm.root(dst)?;
    let ctor = vm.find_method(asm, CB, ".ctor", 2)?;
    vm.invoke(ctor, &[Object(dst), I32(4), I32(4)])?;
    let (base, len) = readback_range(&e, &mut vm, &Object(dst), None)?.unwrap();
    vm.fill_guest_memory(base, 0xcc, len)?;
    let integer = vm.builtin("System.Int32");
    let src = vm.new_array(integer, vec![I32(5), I32(-4), I32(13), I32(1000)])?;
    let _root = vm.root(src)?;
    let upload = vm.find_method(asm, LIST, "InternalSetComputeBufferData", 6)?;
    vm.invoke(
        upload,
        &[
            Object(list),
            Object(dst),
            Object(src),
            I32(1),
            I32(1),
            I32(2),
            I32(4),
        ],
    )?;
    let shader = vm.new_object(&vm.find_type(asm, CS)?)?;
    let id = bind::material::new_asset(
        &e,
        &mut vm,
        shader,
        72,
        "recording",
        managed::Fields::default(),
    )?;
    let pid = e.gfx()?.property_id("_Samples");
    let ints = vm.find_method(asm, LIST, "Internal_SetComputeInts", 3)?;
    vm.invoke(ints, &[Object(list), Object(shader), I32(pid), Object(src)])?;
    vm.write_byref(
        &ManagedByRef::ArrayElement {
            array: src,
            index: 1,
        },
        I32(42),
    )?;
    let data = vm.allocate_domain_storage(8, 4)?;
    vm.write_native(data, &[0, 0, 0, 0, 9, 8, 7, 6])?;
    let native = vm.find_method(asm, LIST, "InternalSetComputeBufferNativeData", 6)?;
    vm.invoke(
        native,
        &[
            Object(list),
            Object(dst),
            Value::NativeInt(data as isize),
            I32(1),
            I32(2),
            I32(1),
            I32(4),
        ],
    )?;
    vm.release_domain_storage(data)?;
    assert_eq!(vm.read_native(base, len)?, [0xcc; 16]);
    assert!(!e.gfx()?.compute_params.contains_key(&id));
    for fill in [0xcc, 0xaa] {
        vm.fill_guest_memory(base, fill, len)?;
        bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
        let bytes = vm.read_native(base, len)?;
        assert_eq!(bytes[..4], [fill; 4]);
        assert_eq!(bytes[4..8], (-4i32).to_le_bytes());
        assert_eq!(bytes[8..12], [9, 8, 7, 6]);
        assert_eq!(bytes[12..], [fill; 4]);
        let expected = [5i32, -4, 13, 1000]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect();
        assert_eq!(
            e.gfx()?.compute_params[&id][&pid.to_string()],
            managed::Value::Bytes(expected)
        );
    }
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(dst)])?;
    assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
    Ok(())
}

#[test]
#[ignore = "requires original CoreModule with CommandBuffer.CopyCounterValueCG"]
fn original_counter_replay_checks_both_handles_before_mutating_state() -> anyhow::Result<()> {
    use crate::native::{bind, session};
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
    let src = vm.new_object(&vm.find_type(asm, CB)?)?;
    let _src = vm.root(src)?;
    let src_id = new_buffer(&e, &mut vm, 2, 4, 4)?;
    vm.set_field(src, "m_Ptr", NativeInt(src_id))?;
    let dst = vm.new_object(&vm.find_type(asm, GB)?)?;
    let _dst = vm.root(dst)?;
    let dst_id = new_graphics_buffer(&e, &mut vm, 1, 16, 256 | 8)?;
    vm.set_field(dst, "m_Ptr", NativeInt(dst_id))?;
    let base = buffers(&e)?[&dst_id].base;
    let bad_reset = [Object(dst), I32(7)];
    assert!(set_counter(&e, &mut vm, &bad_reset).is_err());
    assert!(
        Recorded::capture(
            &e,
            &mut vm,
            "InternalSetGraphicsBufferCounterValue",
            &bad_reset
        )
        .is_err()
    );
    let bad_copy = [Object(src), Object(dst), I32(13)];
    assert!(Recorded::capture(&e, &mut vm, "CopyCounterValueCG", &bad_copy).is_err());
    assert!(copy_counter(&e, &mut vm, &bad_copy).is_err());
    for offset in [1, 8, -4] {
        let bad_args = [Value::Null, I32(0), Object(dst), I32(offset)];
        assert!(
            Recorded::capture(
                &e,
                &mut vm,
                "Internal_DispatchComputeIndirectGraphicsBuffer",
                &bad_args
            )
            .is_err()
        );
        assert!(execute::groups(&e, &mut vm, &bad_args).is_err());
    }
    let set = vm.find_method(asm, LIST, "InternalSetComputeBufferCounterValue", 2)?;
    let copy = vm.find_method(asm, LIST, "CopyCounterValueCG", 3)?;
    vm.invoke(set, &[Object(list), Object(src), I32(3)])?;
    vm.invoke(copy, &[Object(list), Object(src), Object(dst), I32(4)])?;
    let direct = vm.find_method(asm, CB, "SetCounterValue", 1)?;
    for i in [11i32, 19] {
        vm.invoke(direct.clone(), &[Object(src), I32(i)])?;
        vm.write_native(
            base,
            &[i, 0, 2, 1]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
        assert_eq!(buffers(&e)?[&src_id].counter, 3);
        assert_eq!(vm.read_native(base, 4)?, i.to_le_bytes());
        assert_eq!(
            execute::groups(&e, &mut vm, &[Value::Null, I32(0), Object(dst), I32(4)])?,
            [3, 2, 1]
        );
    }
    vm.invoke(direct, &[Object(src), I32(27)])?;
    vm.invoke_static(asm, GB, "DestroyBuffer", &[Object(dst)])?;
    assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
    assert_eq!(buffers(&e)?[&src_id].counter, 27);
    let replacement = new_graphics_buffer(&e, &mut vm, 1, 16, 256 | 8)?;
    vm.set_field(dst, "m_Ptr", NativeInt(replacement))?;
    let other = buffers(&e)?[&replacement].base;
    vm.fill_guest_memory(other, 0x55, 16)?;
    assert!(bind::commandbuffer::execute(&e, &mut vm, &Object(list)).is_err());
    assert_eq!(buffers(&e)?[&src_id].counter, 27);
    assert_eq!(vm.read_native(other, 16)?, [0x55; 16]);
    vm.invoke_static(asm, CB, "DestroyBuffer", &[Object(src)])?;
    vm.invoke_static(asm, GB, "DestroyBuffer", &[Object(dst)])?;
    Ok(())
}
