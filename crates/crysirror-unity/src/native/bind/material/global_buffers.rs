// SPDX-License-Identifier: MPL-2.0
//! Shader receives (property, buffer). The recorded constant-buffer command
//! reverses them. Resolve both only after validating the resource view.
use super::*;
use crate::native::{bind::compute, gfx::BufferRange};

const SHADER: &str = "UnityEngine.Shader";

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        SHADER,
        &[
            "SetGlobalBuffer",
            "SetGlobalBufferImpl",
            "SetGlobalGraphicsBufferImpl",
        ],
        2,
        true,
        |e, vm, a| {
            set(e, vm, &a[0], &a[1], None)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        SHADER,
        &[
            "SetGlobalConstantBufferImpl",
            "SetGlobalConstantGraphicsBufferImpl",
        ],
        4,
        true,
        |e, vm, a| {
            set(e, vm, &a[0], &a[1], Some((&a[2], &a[3])))?;
            Ok(None)
        },
    );
}

pub(in crate::native::bind) fn set(
    e: &Engine,
    vm: &mut Runtime,
    property: &Value,
    buffer: &Value,
    constant: Option<(&Value, &Value)>,
) -> R<()> {
    let view = if let Some((offset, size)) = constant {
        compute::constant::binding(e, vm, buffer, offset, size)?
    } else {
        let handle = compute::binding_id(e, vm, buffer)?;
        if handle == 0 && !buffer.is_null() {
            return Err(host("Shader.SetGlobalBuffer received a released buffer"));
        }
        BufferRange::whole(handle)
    };
    // The monolithic framework passes a string to SetGlobalBuffer directly.
    let property = compute::property_id(e, vm, property)?;
    let mut g = e.gfx()?;
    let name = g
        .registered_property_name(property)
        .ok_or_else(|| host("unregistered shader buffer property"))?
        .to_owned();
    g.shader_changes.property(property);
    match (constant.is_some(), buffer.is_null()) {
        (true, true) => {
            g.global_constants.remove(&name);
        }
        (true, false) => {
            g.global_constants.insert(name, view);
        }
        (false, true) => {
            g.global_buffers.remove(&name);
        }
        (false, false) => {
            g.global_buffers.insert(name, view.buffer);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{bind, session};
    use Value::{I32, Object};

    #[test]
    fn clearing_a_named_buffer_keeps_other_names_and_binding_kinds() -> R<()> {
        let mut vm = Runtime::with_game_config(Default::default());
        let e = session::empty_engine("", [16, 16]);
        install(&mut vm, &e);
        let name = Object(vm.string("_Source")?);
        let _name = vm.root(name.as_object()?)?;
        let key = e.gfx()?.property_id("_Source");
        let a = compute::new_buffer(&e, &mut vm, 4, 4, 0)?;
        let b = compute::new_buffer(&e, &mut vm, 4, 4, 0)?;
        {
            let mut g = e.gfx()?;
            g.global_buffers.insert("_Source".into(), a);
            g.global_buffers.insert("_Second".into(), b);
            g.global_constants
                .insert("_Source".into(), BufferRange::whole(b));
        }
        let clear = vm
            .named_callback(SHADER, "SetGlobalBuffer", 2, true)
            .unwrap();
        assert!(clear(&mut vm, &[I32(-1), Value::Null]).is_err());
        assert_eq!(e.gfx()?.global_buffers["_Source"], a);
        clear(&mut vm, &[name, Value::Null])?;
        assert!(!e.gfx()?.global_buffers.contains_key("_Source"));
        assert_eq!(e.gfx()?.global_constants["_Source"].buffer, b);
        let unbind = vm
            .named_callback(SHADER, "SetGlobalConstantGraphicsBufferImpl", 4, true)
            .unwrap();
        unbind(&mut vm, &[I32(key), Value::Null, I32(0), I32(0)])?;
        assert!(e.gfx()?.global_constants.is_empty());
        assert_eq!(e.gfx()?.global_buffers["_Second"], b);
        Ok(())
    }

    #[test]
    #[ignore = "requires monolithic UnityEngine.dll with Shader.SetGlobalBuffer(string,ComputeBuffer)"]
    fn original_string_property_replacement_and_release() -> anyhow::Result<()> {
        const BUFFER: &str = "UnityEngine.ComputeBuffer";
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.dll"))?)?;
        let e = session::empty_engine(&version, [32, 32]);
        bind::install(&mut vm, &e);
        let ty = vm.find_type(asm, BUFFER)?;
        let shader = vm.find_type(asm, SHADER)?;
        let string = vm.builtin("System.String");
        let set = vm.find_method_by_signature(&shader, "SetGlobalBuffer", &[string, ty.clone()])?;
        let name = Object(vm.string("_Input")?);
        let _name = vm.root(name.as_object()?)?;
        let a = vm.new_object(&ty)?;
        let _a = vm.root(a)?;
        let b = vm.new_object(&ty)?;
        let _b = vm.root(b)?;
        for object in [a, b] {
            vm.invoke_static(
                asm,
                BUFFER,
                "InitBuffer",
                &[Object(object), I32(4), I32(4), I32(0)],
            )?;
            vm.invoke(set.clone(), &[name.clone(), Object(object)])?;
            let handle = vm.get_field(object, "m_Ptr")?.as_native_int()?;
            assert_ne!(handle, 0);
            assert_eq!(e.gfx()?.global_buffers["_Input"], handle);
        }
        let id = vm
            .invoke_static(asm, SHADER, "PropertyToID", std::slice::from_ref(&name))?
            .unwrap();
        assert_eq!(
            e.gfx()?.registered_property_name(id.as_i32()?),
            Some("_Input")
        );
        let current = e.gfx()?.global_buffers["_Input"];
        vm.invoke_static(asm, BUFFER, "DestroyBuffer", &[Object(a)])?;
        assert!(vm.invoke(set, &[name, Object(a)]).is_err());
        assert_eq!(e.gfx()?.global_buffers["_Input"], current);
        vm.invoke_static(asm, BUFFER, "DestroyBuffer", &[Object(b)])?;
        assert!(!e.gfx()?.global_buffers.contains_key("_Input"));
        Ok(())
    }

    #[test]
    #[ignore = "requires original CoreModule with GraphicsBuffer.InitBuffer(Target,UsageFlags,int,int)"]
    fn original_graphics_views_reject_bad_ranges_before_replacing_data() -> anyhow::Result<()> {
        const GB: &str = "UnityEngine.GraphicsBuffer";
        const MAT: &str = "UnityEngine.Material";
        const PB: &str = "UnityEngine.MaterialPropertyBlock";
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        let e = session::empty_engine(&version, [32, 32]);
        bind::install(&mut vm, &e);
        let mat = vm.new_object(&vm.find_type(asm, MAT)?)?;
        let mid = new_asset(
            &e,
            &mut vm,
            mat,
            CLASS_MATERIAL,
            "material",
            Fields::default(),
        )?;
        let block = vm.new_object(&vm.find_type(asm, PB)?)?;
        let _block = vm.root(block)?;
        let ctor = vm.find_method(asm, PB, ".ctor", 0)?;
        vm.invoke(ctor, &[Object(block)])?;
        let key = e.gfx()?.property_id("_Data");
        for (target, global, local) in [
            (16, "SetGlobalGraphicsBufferImpl", "SetGraphicsBufferImpl"),
            (
                512,
                "SetGlobalConstantGraphicsBufferImpl",
                "SetConstantGraphicsBufferImpl",
            ),
        ] {
            let buffer = vm.new_object(&vm.find_type(asm, GB)?)?;
            let _root = vm.root(buffer)?;
            let handle = vm
                .invoke_static(
                    asm,
                    GB,
                    "InitBuffer",
                    &[I32(target), I32(0), I32(4), I32(16)],
                )?
                .unwrap();
            let ptr = handle.as_native_int()?;
            vm.set_field(buffer, "m_Ptr", handle)?;
            let mut args = vec![I32(key), Object(buffer)];
            if target == 512 {
                args.extend([I32(0), I32(16)]);
            }
            vm.invoke_static(asm, SHADER, global, &args)?;
            for (owner, object) in [(MAT, mat), (PB, block)] {
                let method = vm.find_method(asm, owner, local, args.len())?;
                let mut receiver = vec![Object(object)];
                receiver.extend_from_slice(&args);
                vm.invoke(method, &receiver)?;
            }
            let slot = (mid, String::from("_Data"));
            let (_, data) = bind::renderer::block(&e, &mut vm, &Object(block))?;
            if target == 512 {
                let view = BufferRange {
                    buffer: ptr,
                    offset: 0,
                    size: 16,
                };
                args[2] = I32(64);
                assert!(vm.invoke_static(asm, SHADER, global, &args).is_err());
                assert_eq!(e.gfx()?.global_constants["_Data"], view);
                assert_eq!(e.gfx()?.material_constants[&slot], view);
                assert_eq!(data.constant_buffers["_Data"], view);
            } else {
                assert_eq!(e.gfx()?.global_buffers["_Data"], ptr);
                assert_eq!(e.gfx()?.material_buffers[&slot], ptr);
                assert_eq!(data.compute_buffers[&key], ptr);
            }
            vm.invoke_static(asm, GB, "DestroyBuffer", &[Object(buffer)])?;
            let g = e.gfx()?;
            assert!(!g.material_constants.contains_key(&slot));
            assert!(!g.material_buffers.contains_key(&slot));
            assert!(!g.global_buffers.contains_key("_Data"));
            assert!(!g.global_constants.contains_key("_Data"));
        }
        Ok(())
    }
}
