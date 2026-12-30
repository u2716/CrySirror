// SPDX-License-Identifier: MPL-2.0
//! Pre-2023, no DXR device. The void native overloads still enforce
//! NotNull and handle lifetime. Do not intercept managed AddInstance
//! wrappers or guess the error handle of the newer int-returning overload.
use super::*;
use crate::native::bind::{compute, native_entry};
use crysirror_dotnet::clr::metadata::TypeSig;

const BUFFER: &str = "UnityEngine.GraphicsBuffer";
const FLAGS: &str = "UnityEngine.Experimental.Rendering.RayTracingSubMeshFlags";
const ADD_FLAGS: &str = "AddInstanceSubMeshFlagsArray";
const TRANSFORM: &str = "UpdateInstanceTransform_InstanceID_Injected";
const RENDERER: &str = "UpdateInstanceTransform_Renderer";

fn instance(vm: &Runtime, asm: usize, name: &str, params: &[TypeSig]) -> bool {
    native_entry(vm, asm, AS_EXP, name, params.len()).is_some_and(|sig| {
        sig.has_this
            && !sig.explicit_this
            && sig.sentinel.is_none()
            && sig.calling_convention == 0
            && sig.params == params
            && sig.return_type == TypeSig::Void
    })
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) -> bool {
    use TypeSig::{Bool, ByRef, Class, I4, SzArray, U4, ValueType};
    if e.build_target != Some(19)
        || props::mono6::conflicting_core_target(vm, e)
        || !matches!(
            e.unity_version.as_str(),
            "2020.2.8f1"
                | "2020.3.49f1"
                | "2021.1.29f1"
                | "2021.2.20f1"
                | "2021.3.45f2"
                | "2022.1.25f1"
                | "2022.2.23f1"
                | "2022.3.62f3"
        )
    {
        return false;
    }
    let Some(asm) = vm
        .assemblies()
        .find_map(|(i, m)| (m.name == "UnityEngine.CoreModule").then_some(i))
    else {
        return false;
    };
    let (Ok(buffer), Ok(material), Ok(matrix), Ok(renderer)) = (
        vm.find_type(asm, BUFFER),
        vm.find_type(asm, "UnityEngine.Material"),
        vm.find_type(asm, "UnityEngine.Matrix4x4"),
        vm.find_type(asm, "UnityEngine.Renderer"),
    ) else {
        return false;
    };
    let matrix = ByRef(Box::new(ValueType(matrix.token)));
    let mask = SzArray(Box::new(Bool));
    let mut geometry = vec![Class(renderer.token), mask.clone(), mask, Bool, Bool, U4];
    let mut bounds = vec![
        Class(buffer.token),
        U4,
        Class(material.token),
        matrix.clone(),
        Bool,
        Bool,
        Bool,
        U4,
        Bool,
    ];
    if e.since(2021, 2) {
        geometry.push(U4);
        bounds.push(U4);
    }
    let procedural = if e.since(2022, 2) {
        "AddInstance_Procedural_Deprecated_Injected"
    } else {
        "AddInstance_Procedural_Injected"
    };
    if !instance(vm, asm, "AddInstance", &geometry) || !instance(vm, asm, procedural, &bounds) {
        return false;
    }
    // Individual flags arrays can be null. Only the renderer carries
    // NotNull("ArgumentNullException") on these signatures.
    let add = |vm: &mut Runtime, name: &str, count: usize, arrays: usize| {
        let engine = e.clone();
        vm.bind_named(AS_EXP, name, count, false, move |vm, a| {
            structure(&engine, vm, &a[0])?;
            object(&engine, &a[1], "targetRenderer")?;
            for arg in &a[2..2 + arrays] {
                if arg.is_null() {
                    continue;
                }
                let array = vm.runtime_type(arg)?;
                if vm.array_rank(&array) != Some(1) {
                    return Err(host("expected a ray tracing flags array"));
                }
            }
            for arg in &a[2 + arrays..] {
                arg.as_i32()?;
            }
            Ok(None)
        });
    };
    add(vm, "AddInstance", geometry.len(), 2);
    if let Ok(flags) = vm.find_type(asm, FLAGS) {
        let args = [
            Class(renderer.token),
            SzArray(Box::new(ValueType(flags.token))),
            Bool,
            Bool,
            U4,
            U4,
        ];
        if instance(vm, asm, ADD_FLAGS, &args) {
            add(vm, ADD_FLAGS, args.len(), 1);
        }
    }
    let engine = e.clone();
    vm.bind_named(AS_EXP, procedural, bounds.len(), false, move |vm, a| {
        structure(&engine, vm, &a[0])?;
        if compute::binding_id(&engine, vm, &a[1])? == 0 {
            return Err(argument_null("aabbBuffer"));
        }
        a[2].as_i32()?;
        object(&engine, &a[3], "material")?;
        engine.layouts.mat4(vm, &a[4])?;
        for arg in &a[5..] {
            arg.as_i32()?;
        }
        Ok(None)
    });
    if instance(vm, asm, RENDERER, &[Class(renderer.token)]) {
        let engine = e.clone();
        vm.bind_named(AS_EXP, RENDERER, 1, false, move |vm, a| {
            structure(&engine, vm, &a[0])?;
            object(&engine, &a[1], "renderer")?;
            Ok(None)
        });
    }
    if instance(vm, asm, TRANSFORM, &[I4, matrix]) {
        let engine = e.clone();
        vm.bind_named(AS_EXP, TRANSFORM, 2, false, move |vm, a| {
            structure(&engine, vm, &a[0])?;
            a[1].as_i32()?;
            engine.layouts.mat4(vm, &a[2])?;
            Ok(None)
        });
    }
    true
}

#[test]
#[ignore = "original 2020.2 to 2022.3 standalone Win64 Mono modules"]
fn original_experimental_ray_ownership_and_not_null() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use Value::I32 as I;
    use crysirror_dotnet::clr::Error;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "mscorlib",
        "netstandard",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule",
    ] {
        let file = dir.join(format!("{name}.dll"));
        if file.is_file() {
            vm.load_assembly(&std::fs::read(file)?)?;
        }
    }
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [32, 32],
        Some(19),
    );
    bind::install(&mut vm, &e);
    let ty = e.managed_type(&vm, AS_EXP)?;
    let asm = ty.assembly;
    let settings = e.managed_type(&vm, &format!("{AS_EXP}/RASSettings"))?;
    let desc = vm.default_value(&settings)?;
    let raw = vm.invoke_static(asm, AS_EXP, "Create", &[desc])?.unwrap();
    let h = vm.new_object(&ty)?;
    let _guard = vm.root(h)?;
    vm.set_field(h, "m_Ptr", raw.clone())?;
    let this = Value::Object(h);
    let scene = e.world()?.new_scene("Ray", "Ray.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Subject", false)?;
    let owner = vm.find_type(asm, "UnityEngine.MeshRenderer")?;
    let id = bind::core::add_component(&e, &mut vm, go, &owner)?;
    let renderer = e.world()?.wrapper(id)?;
    let call = |vm: &mut Runtime, method: &str, args: &[Value]| -> R<Option<Value>> {
        let m = vm.find_method(asm, AS_EXP, method, args.len())?;
        let mut values = vec![this.clone()];
        values.extend_from_slice(args);
        vm.invoke(m, &values)
    };
    let check_null = |err: Error, arg: &str| {
        assert!(
            matches!(&err, Error::Managed{type_name,message,..}
            if type_name == "System.ArgumentNullException" && message.contains(arg)),
            "{err}"
        );
    };
    let mut params = vec![Value::Null, Value::Null, Value::Null, I(1), I(0), I(255)];
    if e.since(2021, 2) {
        params.push(I(-1));
    }
    check_null(
        call(&mut vm, "AddInstance", &params).unwrap_err(),
        "targetRenderer",
    );
    params[0] = renderer.clone();
    assert_eq!(call(&mut vm, "AddInstance", &params)?, None);
    if e.since(2021, 2) {
        let flags = vm.find_type(asm, FLAGS)?;
        let bits = Value::Object(vm.new_array(flags, vec![I(1), I(0), I(3)])?);
        let _flags_root = vm.root(bits.as_object()?)?;
        let mut args = [Value::Null, bits.clone(), I(1), I(0), I(255), I(-1)];
        check_null(
            call(&mut vm, "AddInstance", &args).unwrap_err(),
            "targetRenderer",
        );
        args[0] = renderer.clone();
        assert_eq!(call(&mut vm, "AddInstance", &args)?, None);
        assert_eq!(vm.array_values(&bits)?, vec![I(1), I(0), I(3)]);
        assert_eq!(call(&mut vm, "GetInstanceCount", &[])?, Some(I(0)));
    }
    let matrix = e
        .layouts
        .new_mat4(&mut vm, glam::Mat4::from_translation(glam::Vec3::Y))?;
    if e.since(2022, 2) {
        check_null(
            call(&mut vm, RENDERER, &[Value::Null]).unwrap_err(),
            "renderer",
        );
        assert_eq!(call(&mut vm, RENDERER, &[renderer])?, None);
        call(
            &mut vm,
            "UpdateInstanceTransform_InstanceID",
            &[I(5), matrix.clone()],
        )?;
    }
    let mut args = vec![
        Value::Null,
        I(1),
        Value::Null,
        matrix,
        I(0),
        I(1),
        I(0),
        I(255),
        I(0),
    ];
    if e.since(2021, 2) {
        args.push(I(-1));
    }
    check_null(
        call(&mut vm, "AddInstance", &args).unwrap_err(),
        "aabbBuffer",
    );
    assert_eq!(call(&mut vm, "GetSize", &[])?, Some(Value::I64(0)));
    vm.invoke_static(asm, AS_EXP, "Destroy", &[this.clone()])?;
    assert!(
        !e.device_settings()?
            .acceleration_structures
            .contains(&raw.as_native_int()?)
    );
    assert!(call(&mut vm, "AddInstance", &params).is_err());
    Ok(())
}
