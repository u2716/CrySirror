// SPDX-License-Identifier: MPL-2.0
//! Calls without a live integrated provider. An explicitly activated
//! VRTestMock owns its XRInputSubsystem lifecycle in subsystems.rs.
//!
//! - `Internal_SubsystemDescriptors.Create/GetId` (275AE0/39CDD0) read the
//!   native descriptor: an unknown pointer is a host error.
//! - `SubsystemManager.DestroyInstance_Internal` (275E80) ignores null.
//! - Legacy instance calls reject a null `m_Ptr` as `_unity_self`.
//!   Managed BindingsMarshaller wrappers perform their own null checks.
//! - Subsystem analytics have no offline collector.
use super::*;
use crate::native::text;

const DESC: &str = "UnityEngine.Internal_SubsystemDescriptors";
const MAN: &str = "UnityEngine.SubsystemManager";
const INTEGRATED: &str = "UnityEngine.IntegratedSubsystem";
const DESCRIPTOR_BINDINGS: &str = "UnityEngine.SubsystemDescriptorBindings";
const SUBSYSTEM_BINDINGS: &str = "UnityEngine.SubsystemBindings";
const EXAMPLE: &str = "UnityEngine.Subsystems.ExampleSubsystem";
const EXAMPLE_DESC: &str = "UnityEngine.Subsystems.ExampleSubsystemDescriptor";

pub(super) fn unity_self(vm: &mut Runtime, this: &Value) -> R<isize> {
    let ptr = if this.is_null() {
        0
    } else {
        vm.get_field(this.as_object()?, "m_Ptr")?.as_native_int()?
    };
    if ptr == 0 {
        return Err(crysirror_dotnet::clr::Error::Managed {
            type_name: "System.ArgumentNullException".into(),
            message: "_unity_self".into(),
            stack_trace: Vec::new(),
        });
    }
    Ok(ptr)
}

fn no_native(kind: &str, ptr: isize) -> crysirror_dotnet::clr::Error {
    host(format!(
        "no native subsystem {kind} at {ptr:#x}: no provider plugin is loaded"
    ))
}

// Leave the generated instance method and its argument conversions in IL.
// XRInputSubsystem.TryGetBoundaryPoints, for example, validates the list,
// then its wrapper checks ConvertToNative(this) and throws NullReferenceException
// before pinning any array. Only the bodyless native entry has no endpoint.
fn unavailable_receivers(vm: &mut Runtime, e: &Shared, owner: &str) {
    use crysirror_dotnet::clr::metadata::TypeSig;
    use std::sync::Arc;
    let mut calls = Vec::new();
    for (module, asm) in vm.assemblies() {
        if !asm.name.starts_with("UnityEngine") {
            continue;
        }
        let Ok(ty) = vm.find_type(module, owner) else {
            continue;
        };
        let Ok(def) = asm.type_def(ty.token) else {
            continue;
        };
        for method in def
            .methods
            .iter()
            .filter_map(|&token| asm.method(token).ok())
        {
            if method.body.is_some() || method.impl_flags & 0x1003 != 0x1000 {
                continue;
            }
            let signature = &method.signature;
            let injected = !signature.has_this
                && method.name.ends_with("_Injected")
                && signature.params.first() == Some(&TypeSig::I)
                && asm.params.iter().any(|p| {
                    p.method == method.token && p.sequence == 1 && p.name == "_unity_self"
                });
            if signature.has_this || injected {
                calls.push((method.name.clone(), signature.params.len(), injected));
            }
        }
    }
    let kind = if owner.ends_with("Descriptor") {
        "descriptor"
    } else {
        "instance"
    };
    for (method, arity, injected) in calls {
        // An activated input provider already has a real lifecycle binding.
        if vm.has_any_binding(owner, &method, arity, injected) {
            continue;
        }
        super::super::register(
            vm,
            e,
            owner,
            &method,
            arity,
            injected,
            Arc::new(move |_, vm, a| {
                let ptr = if injected {
                    a[0].as_native_int()?
                } else {
                    unity_self(vm, &a[0])?
                };
                Err(no_native(kind, ptr))
            }),
        );
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for namespace in ["UnityEngine.XR", "UnityEngine.Experimental.XR"] {
        for subsystem in ["XRInputSubsystem", "XRDisplaySubsystem", "XRMeshSubsystem"] {
            let owner = format!("{namespace}.{subsystem}");
            unavailable_receivers(vm, e, &owner);
            unavailable_receivers(vm, e, &format!("{owner}Descriptor"));
        }
    }
    // Internal_AddDescriptor has already inserted the standalone descriptor
    // when it reports its id. The analytics backend does not queue events
    // offline, and this void entry has no AnalyticsResult return channel.
    for manager in ["UnityEngine.Experimental.SubsystemManager", MAN] {
        if vm.assemblies().any(|(module, _)| {
            vm.find_method(module, manager, "ReportSingleSubsystemAnalytics", 1)
                .is_ok()
        }) {
            on(
                vm,
                e,
                manager,
                &["ReportSingleSubsystemAnalytics"],
                1,
                true,
                |_, vm, a| {
                    if !a[0].is_null() {
                        text(vm, &a[0])?;
                    }
                    Err(crysirror_dotnet::clr::Error::Unsupported(
                        "subsystem analytics have no local collector".into(),
                    ))
                },
            );
        }
    }
    let present = |owner| vm.assemblies().any(|(m, _)| vm.find_type(m, owner).is_ok());
    if !present(MAN) {
        return;
    }
    // IntegratedSubsystem.Destroy now calls SubsystemBindings before
    // clearing m_Ptr. get_running checks get_valid in IL before IsRunning.
    let (descriptor, destroy_owner, destroy) =
        if present(DESCRIPTOR_BINDINGS) && present(SUBSYSTEM_BINDINGS) {
            (DESCRIPTOR_BINDINGS, SUBSYSTEM_BINDINGS, "DestroySubsystem")
        } else {
            (DESC, MAN, "DestroyInstance_Internal")
        };
    if !vm.has_any_binding(MAN, "StaticConstructScriptingClassMap", 0, true) {
        // 277D10 builds the managed class map before publishing descriptors.
        on(
            vm,
            e,
            MAN,
            &["StaticConstructScriptingClassMap"],
            0,
            true,
            |e, vm, _| {
                for name in [INTEGRATED, "UnityEngine.IntegratedSubsystemDescriptor"] {
                    e.managed_type(vm, name)?;
                }
                Ok(None)
            },
        );
        on(
            vm,
            e,
            destroy_owner,
            &[destroy],
            1,
            true,
            |_, _, a| match a[0].as_native_int()? {
                0 => Ok(None),
                ptr => Err(no_native("instance", ptr)),
            },
        );
        on(
            vm,
            e,
            descriptor,
            &["Create", "GetId"],
            1,
            true,
            |_, _, a| Err(no_native("descriptor", a[0].as_native_int()?)),
        );

        unavailable_receivers(vm, e, INTEGRATED);
    }
    unavailable_receivers(vm, e, EXAMPLE);
    unavailable_receivers(vm, e, EXAMPLE_DESC);
}

#[test]
#[ignore = "requires original SubsystemsModule with SubsystemBindings"]
fn split_subsystem_bindings_reject_unknown_handles() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::path::PathBuf;
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let module = vm.load_assembly(&std::fs::read(
        dir.join("UnityEngine.SubsystemsModule.dll"),
    )?)?;
    let engine = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [640, 480]);
    bind::install(&mut vm, &engine);
    vm.invoke_static(module, MAN, "StaticConstructScriptingClassMap", &[])?;
    let unknown = [Value::NativeInt(37)];
    for method in ["GetId", "Create"] {
        let err = vm
            .invoke_static(module, DESCRIPTOR_BINDINGS, method, &unknown)
            .unwrap_err();
        assert!(err.to_string().contains("no native subsystem descriptor"));
    }
    let err = vm
        .invoke_static(module, SUBSYSTEM_BINDINGS, "DestroySubsystem", &unknown)
        .unwrap_err();
    assert!(err.to_string().contains("no native subsystem instance"));
    vm.invoke_static(
        module,
        SUBSYSTEM_BINDINGS,
        "DestroySubsystem",
        &[Value::NativeInt(0)],
    )?;
    let ty = vm.find_type(module, INTEGRATED)?;
    let instance = vm.new_object(&ty)?;
    let _root = vm.root(instance)?;
    let args = [Value::Object(instance)];
    let running = vm.find_method(module, INTEGRATED, "get_running", 0)?;
    assert_eq!(vm.invoke(running.clone(), &args)?, boolean(false));
    let start = vm.find_method(module, INTEGRATED, "Start", 0)?;
    let expected = if vm
        .find_method(module, INTEGRATED, "Start_Injected", 1)
        .is_ok()
    {
        "System.NullReferenceException"
    } else {
        "System.ArgumentNullException"
    };
    assert!(
        matches!(vm.invoke(start, &args), Err(crysirror_dotnet::clr::Error::Managed { type_name, .. }) if type_name == expected)
    );
    vm.set_field(instance, "m_Ptr", Value::NativeInt(37))?;
    let err = vm.invoke(running, &args).unwrap_err();
    assert!(err.to_string().contains("no native subsystem instance"));
    Ok(())
}

#[test]
#[ignore = "requires original XRModule and SubsystemsModule without a loaded provider"]
fn invalid_xr_receivers_preserve_managed_checks_and_list_order() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::{Error, value::ManagedByRef};
    use std::path::PathBuf;
    const INPUT: &str = "UnityEngine.XR.XRInputSubsystem";
    const DISPLAY: &str = "UnityEngine.XR.XRDisplaySubsystem";
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["Core", "Subsystems", "XR"] {
        vm.load_assembly(&std::fs::read(
            dir.join(format!("UnityEngine.{name}Module.dll")),
        )?)?;
    }
    let engine = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [640, 480]);
    bind::install(&mut vm, &engine);
    let ty = engine.managed_type(&vm, INPUT)?;
    let xr = ty.assembly;
    let receiver = vm.new_object(&ty)?;
    let _receiver = vm.root(receiver)?;
    let expected = if vm
        .find_method(xr, INPUT, "GetSupportedTrackingOriginModes_Injected", 1)
        .is_ok()
    {
        "System.NullReferenceException"
    } else {
        "System.ArgumentNullException"
    };
    let check = |result: R<Option<Value>>, expected: &str| {
        assert!(
            matches!(&result, Err(Error::Managed { type_name, .. }) if type_name == expected),
            "{result:?}"
        );
    };
    for method in [
        "GetSupportedTrackingOriginModes",
        "GetTrackingOriginMode",
        "TryRecenter",
    ] {
        let call = vm.find_method(xr, INPUT, method, 0)?;
        check(vm.invoke(call, &[Value::Object(receiver)]), expected);
    }
    for (method, item, cleared) in [
        ("TryGetBoundaryPoints", "UnityEngine.Vector3", false),
        ("TryGetInputDevices", "UnityEngine.XR.InputDevice", true),
    ] {
        let call = vm.find_method(xr, INPUT, method, 1)?;
        check(
            vm.invoke(call.clone(), &[Value::Object(receiver), Value::Null]),
            "System.ArgumentNullException",
        );
        let item = engine.managed_type(&vm, item)?;
        let initial = vm.default_value(&item)?;
        let mut list_ty = vm.builtin("System.Collections.Generic.List`1");
        list_ty.generic_args = vec![item].into();
        let list = vm.new_list(&list_ty, vec![initial.clone()])?;
        let _list = vm.root(list)?;
        check(
            vm.invoke(call, &[Value::Object(receiver), Value::Object(list)]),
            expected,
        );
        // TryGetInputDevices clears before the native query. The boundary
        // wrapper validates the list but leaves it intact on a bad receiver.
        assert_eq!(
            vm.list_values(list)?,
            if cleared { vec![] } else { vec![initial] }
        );
    }
    let ty = engine.managed_type(&vm, DISPLAY)?;
    let display = vm.new_object(&ty)?;
    let _display = vm.root(display)?;
    for method in ["get_displayOpaque", "GetRenderPassCount"] {
        let call = vm.find_method(xr, DISPLAY, method, 0)?;
        check(vm.invoke(call, &[Value::Object(display)]), expected);
    }
    // A non-null pointer does not establish that a compositor exists.
    // Neither an invalid receiver nor a missing provider may invent timing.
    for (method, counter) in [
        ("TryGetAppGPUTimeLastFrame", false),
        ("TryGetCompositorGPUTimeLastFrame", false),
        ("TryGetDisplayRefreshRate", false),
        ("TryGetMotionToPhoton", false),
        ("TryGetDroppedFrameCount", true),
        ("TryGetFramePresentCount", true),
    ] {
        let (ty, initial) = if counter {
            (vm.builtin("System.Int32"), Value::I32(17))
        } else {
            (vm.builtin("System.Single"), Value::F32(3.25))
        };
        let boxed = vm.box_value(initial.clone(), &ty)?.as_object()?;
        let _out = vm.root(boxed)?;
        let out = ManagedByRef::Boxed(boxed);
        let args = [Value::Object(display), Value::ByRef(out.clone())];
        let call = vm.find_method(xr, DISPLAY, method, 1)?;
        check(vm.invoke(call.clone(), &args), expected);
        assert_eq!(vm.read_byref(&out)?, initial);
        vm.set_field(display, "m_Ptr", Value::NativeInt(37))?;
        let err = vm.invoke(call, &args).unwrap_err();
        assert!(err.to_string().contains("no native subsystem instance"));
        assert_eq!(vm.read_byref(&out)?, initial);
        vm.set_field(display, "m_Ptr", Value::NativeInt(0))?;
    }
    Ok(())
}
