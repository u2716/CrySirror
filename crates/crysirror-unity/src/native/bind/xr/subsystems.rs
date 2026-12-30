// SPDX-License-Identifier: MPL-2.0
//! XRModule and SubsystemsModule use the same descriptor/instance callback
//! protocol. Resolve each callback in its declaring module: the XR input
//! subclass and the registry need not live in the same assembly.
use super::subsystems_2019::unity_self;
use super::*;
use crysirror_dotnet::clr::heap::RootedObject;

#[derive(Clone, Copy, Debug)]
struct Api {
    manager: &'static str,
    descriptors: &'static str,
    instances: &'static str,
    descriptor: &'static str,
    input: &'static str,
    base: &'static str,
}

const EXPERIMENTAL: Api = Api {
    manager: "UnityEngine.Experimental.SubsystemManager",
    descriptors: "UnityEngine.Experimental.Internal_SubsystemDescriptors",
    instances: "UnityEngine.Experimental.Internal_SubsystemInstances",
    descriptor: "UnityEngine.Experimental.XR.XRInputSubsystemDescriptor",
    input: "UnityEngine.Experimental.XR.XRInputSubsystem",
    base: "UnityEngine.Experimental.IntegratedSubsystem",
};
const INTEGRATED: Api = Api {
    manager: "UnityEngine.SubsystemManager",
    descriptors: "UnityEngine.Internal_SubsystemDescriptors",
    instances: "UnityEngine.Internal_SubsystemInstances",
    descriptor: "UnityEngine.XR.XRInputSubsystemDescriptor",
    input: "UnityEngine.XR.XRInputSubsystem",
    base: "UnityEngine.IntegratedSubsystem",
};

// This provider is registered by the legacy VR module itself. Its poses
// feed InputTracking, while controller updates go through InputManager.
// Neither legacy path is exclusive to the integrated XR interface.
struct Provider {
    name: &'static str,
    legacy_vr: bool,
    legacy_input: bool,
}
const VR_TEST: Provider = Provider {
    name: "VRTestMock",
    legacy_vr: true,
    legacy_input: true,
};

#[derive(Default, Clone, Debug)]
pub(super) struct Registry {
    mapped: Option<Api>,
    descriptor: Option<isize>,
    managed_descriptor: Option<RootedObject>,
    generation: isize,
    instance: Option<isize>,
    managed_instance: Option<RootedObject>,
    linked: bool,
    running: bool,
}
impl Registry {
    pub(super) fn index(&self) -> i32 {
        self.generation as i32
    }
    pub(super) fn suspended(&self) -> bool {
        self.generation != 0 && !self.running
    }
    pub(super) fn running_instance(&self) -> Option<isize> {
        self.instance.filter(|_| self.linked && self.running)
    }
    pub(super) fn running(&self, ptr: isize) -> R<bool> {
        self.validate(ptr)?;
        Ok(self.running_instance().is_some())
    }
    fn create(&mut self, descriptor: isize) -> R<isize> {
        self.identity(descriptor)?;
        self.generation = self
            .generation
            .checked_add(1)
            .filter(|&index| (index as u64) < u64::from(u32::MAX))
            .ok_or_else(|| host("XR handle overflow"))?;
        self.instance = Some(self.generation);
        self.linked = false;
        self.running = false;
        Ok(self.generation)
    }
    fn set_running(&mut self, id: isize, running: bool) -> R<()> {
        self.validate(id)?;
        if !self.linked {
            return Err(host("unlinked XR subsystem"));
        }
        self.running = running;
        Ok(())
    }
    fn destroy(&mut self, id: isize) -> R<()> {
        // The managed Destroy wrapper zeroes m_Ptr before a repeated call.
        if id == 0 {
            return Ok(());
        }
        self.validate(id)?;
        self.instance = None;
        self.managed_instance = None;
        self.linked = false;
        self.running = false;
        Ok(())
    }
    pub(super) fn validate(&self, id: isize) -> R<()> {
        if self.instance != Some(id) {
            return Err(host("XR subsystem instance was destroyed"));
        }
        Ok(())
    }
    fn identity(&self, id: isize) -> R<&'static Provider> {
        if self.descriptor != Some(id) {
            return Err(host("unknown XR provider descriptor"));
        }
        Ok(&VR_TEST)
    }
    fn descriptor_owner(
        &self,
        vm: &mut Runtime,
        id: isize,
    ) -> R<(&'static Provider, &RootedObject)> {
        let provider = self.identity(id)?;
        let owner = self
            .managed_descriptor
            .as_ref()
            .ok_or_else(|| host("missing managed XR descriptor"))?;
        if !attached(vm, owner, id)? {
            return Err(host("XR descriptor was cleared"));
        }
        Ok((provider, owner))
    }
}

pub(super) fn instance_ptr(e: &Engine, vm: &mut Runtime, this: &Value) -> R<isize> {
    let ptr = unity_self(vm, this)?;
    let input = e.input()?;
    let registry = &input.tracking.registry;
    registry.validate(ptr)?;
    if registry.managed_instance.as_ref().map(RootedObject::object) != Some(this.as_object()?) {
        return Err(host(
            "XR subsystem handle belongs to a different managed instance",
        ));
    }
    Ok(ptr)
}

// Both Experimental and Integrated Internal_ClearManaged* clear m_Ptr and
// the managed lists, without calling the native Destroy. A subsequent map
// initialization needs new managed owners for the same live native handles.
fn attached(vm: &mut Runtime, owner: &RootedObject, expected: isize) -> R<bool> {
    match vm.get_field(owner.object(), "m_Ptr")?.as_native_int()? {
        0 => Ok(false),
        ptr if ptr == expected => Ok(true),
        _ => Err(host("XR managed owner changed its native handle")),
    }
}

pub(super) fn discover(e: &Engine, vm: &mut Runtime) -> R<()> {
    let (api, previous) = {
        let input = e.input()?;
        let r = &input.tracking.registry;
        let Some(api) = r.mapped else { return Ok(()) };
        if r.descriptor.is_none() && input.tracking.nodes.is_empty() {
            return Ok(());
        }
        (api, r.clone())
    };
    if let (Some(ptr), Some(owner)) = (previous.descriptor, &previous.managed_descriptor)
        && attached(vm, owner, ptr)?
    {
        if previous.instance.is_some() {
            ensure_instance(e, vm, api, ptr)?;
        }
        return Ok(());
    }
    let ty = e.managed_type(vm, api.descriptor)?;
    let registry = e.managed_type(vm, api.descriptors)?;
    let obj = vm.new_object(&ty)?;
    let root = vm.root(obj)?;
    let ptr = match previous.descriptor {
        Some(ptr) => ptr,
        None => vm.allocate_domain_storage(8, 8)? as isize,
    };
    {
        let mut input = e.input()?;
        input.tracking.registry.descriptor = Some(ptr);
        input.tracking.registry.managed_descriptor = Some(root);
    }
    if let Err(err) = vm.invoke_static(
        registry.assembly,
        api.descriptors,
        "Internal_InitializeManagedDescriptor",
        &[Value::NativeInt(ptr), Value::Object(obj)],
    ) {
        if previous.descriptor.is_none() {
            vm.release_domain_storage(ptr as usize)?;
        }
        e.input()?.tracking.registry = previous;
        return Err(err);
    }
    if previous.instance.is_some() {
        ensure_instance(e, vm, api, ptr)?;
    }
    Ok(())
}

fn ensure_instance(e: &Engine, vm: &mut Runtime, api: Api, descriptor: isize) -> R<isize> {
    let previous = e.input()?.tracking.registry.clone();
    let (_, owner) = previous.descriptor_owner(vm, descriptor)?;
    let desc = Value::Object(owner.object());
    if let (Some(id), Some(instance)) = (previous.instance, &previous.managed_instance)
        && attached(vm, instance, id)?
    {
        // Descriptor and instance lists can be cleared independently.
        if vm.get_field(instance.object(), "m_subsystemDescriptor")? != desc {
            vm.set_field(instance.object(), "m_subsystemDescriptor", desc)?;
        }
        return Ok(id);
    }
    let ty = e.managed_type(vm, api.input)?;
    let registry = e.managed_type(vm, api.instances)?;
    let obj = vm.new_object(&ty)?;
    let root = vm.root(obj)?;
    // SubsystemDescriptor<T>.Create normally sets this after resolving the
    // instance by ptr. Reloading the class map has no Create caller.
    vm.set_field(obj, "m_subsystemDescriptor", desc)?;
    let id = {
        let mut input = e.input()?;
        let r = &mut input.tracking.registry;
        let id = match previous.instance {
            Some(id) => id,
            None => r.create(descriptor)?,
        };
        r.managed_instance = Some(root);
        r.linked = false;
        id
    };
    if let Err(err) = vm.invoke_static(
        registry.assembly,
        api.instances,
        "Internal_InitializeManagedInstance",
        &[Value::NativeInt(id), Value::Object(obj)],
    ) {
        e.input()?.tracking.registry = previous;
        return Err(err);
    }
    if previous.instance.is_none() {
        update_provider(e, vm, false)?;
        // A synchronous disconnect callback may itself destroy the instance.
        e.input()?.tracking.registry.validate(id)?;
    }
    Ok(id)
}
pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    // XRModule split the managed standalone Subsystem from the native
    // IntegratedSubsystem. Only bind the owner declaring the icall.
    let native = |owner, name, count| {
        vm.assemblies().any(|(module, asm)| {
            asm.name.starts_with("UnityEngine")
                && !super::super::native_entries(vm, module, owner, name, count).is_empty()
        })
    };
    // The descriptor and instance registries also exist in projects built
    // without VRModule. Only the source of test devices depends on it.
    let has_source = native("UnityEngine.Internal.VR.VRTestMock", "AddTrackedDevice", 1);
    let Some(api) = [
        INTEGRATED,
        EXPERIMENTAL,
        Api {
            base: "UnityEngine.Experimental.Subsystem",
            ..EXPERIMENTAL
        },
    ]
    .into_iter()
    .find(|api| {
        native(api.base, "SetHandle", 1)
            && native(api.descriptors, "Create", 1)
            && native(api.manager, "DestroyInstance_Internal", 1)
            && vm
                .assemblies()
                .any(|(module, _)| vm.find_type(module, api.input).is_ok())
    }) else {
        return;
    };
    let owner = api.base;
    let supports_running = native(owner, "Internal_IsRunning", 0);
    let supports_origin = native(api.input, "TryRecenter", 0);
    let legacy_vr_flag = native(api.descriptors, "GetDisablesLegacyVR", 1);
    if supports_origin {
        super::origin::install_input(vm, e, api.input);
    }
    if supports_running {
        on(
            vm,
            e,
            owner,
            &["Internal_IsRunning"],
            0,
            false,
            |e, vm, a| {
                let ptr = instance_ptr(e, vm, &a[0])?;
                Ok(boolean(e.input()?.tracking.registry.running(ptr)?))
            },
        );
    }
    on(
        vm,
        e,
        api.descriptor,
        &["get_disablesLegacyInput"],
        0,
        false,
        |e, vm, a| {
            let ptr = unity_self(vm, &a[0])?;
            let registry = e.input()?.tracking.registry.clone();
            let (provider, owner) = registry.descriptor_owner(vm, ptr)?;
            if owner.object() != a[0].as_object()? {
                return Err(host("XR descriptor owner mismatch"));
            }
            Ok(boolean(!provider.legacy_input))
        },
    );
    on(
        vm,
        e,
        api.manager,
        &["StaticConstructScriptingClassMap"],
        0,
        true,
        move |e, vm, _| {
            for name in [api.descriptors, api.instances, api.descriptor, api.input] {
                e.managed_type(vm, name)?;
            }
            if has_source {
                e.input()?.tracking.registry.mapped = Some(api);
                discover(e, vm)?;
            }
            Ok(None)
        },
    );
    on(vm, e, api.descriptors, &["GetId"], 1, true, |e, vm, a| {
        let registry = e.input()?.tracking.registry.clone();
        let (provider, _) = registry.descriptor_owner(vm, a[0].as_native_int()?)?;
        e.string(vm, provider.name)
    });
    if legacy_vr_flag {
        // Experimental.IntegratedSubsystemDescriptor.get_disablesLegacyVr
        // delegates to a static IntPtr query, not the XR input flag above.
        on(
            vm,
            e,
            api.descriptors,
            &["GetDisablesLegacyVR"],
            1,
            true,
            |e, vm, a| {
                let registry = e.input()?.tracking.registry.clone();
                let (provider, _) = registry.descriptor_owner(vm, a[0].as_native_int()?)?;
                Ok(boolean(!provider.legacy_vr))
            },
        );
    }
    on(
        vm,
        e,
        api.descriptors,
        &["Create"],
        1,
        true,
        move |e, vm, a| {
            let id = ensure_instance(e, vm, api, a[0].as_native_int()?)?;
            Ok(Some(Value::NativeInt(id)))
        },
    );
    on(vm, e, owner, &["SetHandle"], 1, false, |e, vm, a| {
        if a[0] != a[1] {
            return Err(host("XR handle owner mismatch"));
        }
        let ptr = instance_ptr(e, vm, &a[0])?;
        let mut i = e.input()?;
        let r = &mut i.tracking.registry;
        r.validate(ptr)?;
        r.linked = true;
        Ok(None)
    });
    for (name, start) in [("Start", true), ("Stop", false)] {
        on(vm, e, owner, &[name], 0, false, move |e, vm, a| {
            let ptr = instance_ptr(e, vm, &a[0])?;
            let mut input = e.input()?;
            let registry = &mut input.tracking.registry;
            let was_running = registry.running;
            registry.set_running(ptr, start)?;
            drop(input);
            if was_running != start {
                update_provider(e, vm, start)?;
            }
            Ok(None)
        });
    }
    on(
        vm,
        e,
        api.manager,
        &["DestroyInstance_Internal"],
        1,
        true,
        |e, vm, a| {
            let mut input = e.input()?;
            let registry = &mut input.tracking.registry;
            let was_running = registry.running;
            let ptr = a[0].as_native_int()?;
            registry.destroy(ptr)?;
            if ptr != 0 {
                // Recenter is relative to the instance's tracking space.
                // Stop/Start retains it, a replacement instance does not.
                input.tracking.clear_origin();
            }
            drop(input);
            if ptr != 0 && was_running {
                update_provider(e, vm, false)?;
            }
            Ok(None)
        },
    );
}
fn update_provider(e: &Engine, vm: &mut Runtime, running: bool) -> R<()> {
    if !running {
        let motors = e.input()?.tracking.disconnect()?;
        return output::stop_all(motors.into_values()).and(tracking::publish(e, vm));
    }
    tracking::publish(e, vm)
}

#[test]
fn reconnect_isolates_provider_identity_and_sample_history() -> anyhow::Result<()> {
    let mut t = Tracking::default();
    t.registry.descriptor = Some(3);
    let first = t.registry.create(3)?;
    t.registry.linked = true;
    t.registry.set_running(first, true)?;
    let id = t.register(4)?.id;
    assert_eq!((id >> 32) as i32, t.provider_index());
    t.record(4, Vec3::X, Quat::IDENTITY, Some(51));
    assert_eq!(t.features(4, Some(51)).unwrap().position, Vec3::X);
    t.registry.set_running(first, false)?;
    assert!(t.disconnect()?.is_empty());
    assert!(t.devices().next().is_none());
    t.record(4, Vec3::Y, Quat::IDENTITY, Some(52));
    t.registry.set_running(first, true)?;
    let current = t.devices().next().unwrap().1;
    assert_ne!(current, id);
    assert_eq!(current >> 32, id >> 32);
    assert_eq!(t.device_node(id), None);
    assert_eq!(t.tracking_flags(4), 0);
    assert!(t.features(4, Some(51)).is_none());
    assert!(t.features(4, Some(52)).is_none());
    t.record(4, Vec3::Z, Quat::IDENTITY, Some(51));
    assert_eq!(t.features(4, Some(51)).unwrap().position, Vec3::Z);
    t.registry.destroy(first)?;
    assert!(t.disconnect()?.is_empty());
    let second = t.registry.create(3)?;
    assert!(t.disconnect()?.is_empty());
    t.registry.linked = true;
    t.registry.set_running(second, true)?;
    let replacement = t.devices().next().unwrap().1;
    assert_ne!(replacement >> 32, current >> 32);
    assert_eq!((replacement >> 32) as i32, t.provider_index());
    assert!(t.features(4, Some(51)).is_none());
    Ok(())
}

#[test]
fn stale_handles_and_suspension() {
    let mut r = Registry {
        descriptor: Some(3),
        ..Default::default()
    };
    assert!(r.create(4).is_err());
    assert!(!r.suspended());
    let first = r.create(3).unwrap();
    assert!(r.suspended());
    assert!(!r.running(first).unwrap());
    assert!(r.set_running(first, true).is_err());
    r.linked = true;
    r.set_running(first, true).unwrap();
    assert!(!r.suspended());
    assert_eq!(r.running_instance(), Some(first));
    r.set_running(first, false).unwrap();
    assert!(r.running_instance().is_none());
    assert!(r.suspended());
    r.set_running(first, true).unwrap();
    r.destroy(first).unwrap();
    r.destroy(0).unwrap();
    assert!(r.suspended());
    let next = r.create(3).unwrap();
    assert_ne!(first, next);
    r.linked = true;
    assert!(r.set_running(first, true).is_err());
    assert!(r.destroy(first).is_err());
    r.set_running(next, true).unwrap();
    assert!(!r.suspended());
}

#[test]
#[ignore = "requires original VRTestMock and Experimental or Integrated XR registry"]
fn managed_registry_relinks_cleared_lists_without_duplicate_devices() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::path::PathBuf;
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["Core", "Subsystems", "XR", "VR"] {
        let file = dir.join(format!("UnityEngine.{name}Module.dll"));
        if file.is_file() {
            vm.load_assembly(&std::fs::read(file)?)?;
        }
    }
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [640, 480]);
    bind::install(&mut vm, &e);
    let manager = if e.managed_type_if_loaded(&vm, INTEGRATED.manager)?.is_some() {
        INTEGRATED.manager
    } else {
        EXPERIMENTAL.manager
    };
    let module = e.managed_type(&vm, manager)?.assembly;
    let initialize = |vm: &mut Runtime| {
        vm.invoke_static(module, manager, "StaticConstructScriptingClassMap", &[])
    };
    initialize(&mut vm)?;
    let api = e.input()?.tracking.registry.mapped.unwrap();
    let mock = "UnityEngine.Internal.VR.VRTestMock";
    let source = e.managed_type(&vm, mock)?.assembly;
    vm.invoke_static(source, mock, "AddTrackedDevice", &[Value::I32(4)])?;
    let enumerate = |vm: &mut Runtime, method: &str, ty: &str| -> anyhow::Result<Value> {
        let item = e.managed_type(vm, ty)?;
        let mut list_ty = vm.builtin("System.Collections.Generic.List`1");
        list_ty.generic_args = vec![item.clone()].into();
        let list = vm.new_list(&list_ty, vec![])?;
        let _root = vm.root(list)?;
        let mut call = vm.find_method(module, manager, method, 1)?;
        call.method_args = vec![item].into();
        for _ in 0..2 {
            vm.invoke(call.clone(), &[Value::Object(list)])?;
            assert_eq!(vm.list_values(list)?.len(), 1);
        }
        Ok(vm.list_values(list)?[0].clone())
    };
    let descriptor = enumerate(&mut vm, "GetSubsystemDescriptors", api.descriptor)?;
    let _descriptor = vm.root(descriptor.as_object()?)?;
    let ptr = vm.get_field(descriptor.as_object()?, "m_Ptr")?;
    let create = |vm: &mut Runtime| {
        vm.invoke_static(
            module,
            api.descriptors,
            "Create",
            std::slice::from_ref(&ptr),
        )
    };
    let handle = create(&mut vm)?.unwrap();
    let instance = enumerate(&mut vm, "GetInstances", api.input)?;
    let _instance = vm.root(instance.as_object()?)?;
    let start = vm.find_method(module, api.base, "Start", 0)?;
    vm.invoke(start.clone(), std::slice::from_ref(&instance))?;
    let devices = e.input()?.tracking.devices().collect::<Vec<_>>();
    assert_eq!(devices.len(), 1);
    assert_eq!(create(&mut vm)?, Some(handle.clone()));
    initialize(&mut vm)?;
    assert_eq!(enumerate(&mut vm, "GetInstances", api.input)?, instance);
    let reload = vm
        .find_method(module, manager, "Internal_ReloadSubsystemsStarted", 0)
        .is_ok();
    if reload {
        use crysirror_dotnet::clr::value::{DelegateTarget, ObjectData};
        // These events are managed notifications. Use the real clear and
        // reinitialization methods as subscribers, preserving the original
        // spelling of reloadSubsytems in the framework's event accessors.
        for (add, owner, name) in [
            (
                "add_reloadSubsytemsStarted",
                api.descriptors,
                "Internal_ClearManagedDescriptors",
            ),
            (
                "add_reloadSubsytemsCompleted",
                manager,
                "StaticConstructScriptingClassMap",
            ),
        ] {
            let method = vm.find_method(module, owner, name, 0)?;
            let ty = vm.builtin("System.Action");
            let callback = vm.heap.allocate(ObjectData::Delegate {
                ty,
                invocations: vec![DelegateTarget {
                    method,
                    target: Value::Null,
                }],
            })?;
            let _root = vm.root(callback)?;
            vm.invoke_static(module, manager, add, &[Value::Object(callback)])?;
        }
        vm.invoke_static(module, manager, "Internal_ReloadSubsystemsStarted", &[])?;
        assert_eq!(enumerate(&mut vm, "GetInstances", api.input)?, instance);
    } else {
        vm.invoke_static(
            module,
            api.descriptors,
            "Internal_ClearManagedDescriptors",
            &[],
        )?;
    }
    assert_eq!(
        vm.get_field(descriptor.as_object()?, "m_Ptr")?,
        Value::NativeInt(0)
    );
    assert!(
        vm.invoke_static(module, api.descriptors, "GetId", std::slice::from_ref(&ptr))
            .unwrap_err()
            .to_string()
            .contains("descriptor was cleared")
    );
    assert!(
        create(&mut vm)
            .unwrap_err()
            .to_string()
            .contains("descriptor was cleared")
    );
    if reload {
        vm.invoke_static(module, manager, "Internal_ReloadSubsystemsCompleted", &[])?;
    } else {
        initialize(&mut vm)?;
    }
    let next_descriptor = enumerate(&mut vm, "GetSubsystemDescriptors", api.descriptor)?;
    assert_ne!(next_descriptor, descriptor);
    assert_eq!(
        vm.get_field(instance.as_object()?, "m_subsystemDescriptor")?,
        next_descriptor
    );
    vm.invoke_static(module, api.instances, "Internal_ClearManagedInstances", &[])?;
    assert_eq!(
        vm.get_field(instance.as_object()?, "m_Ptr")?,
        Value::NativeInt(0)
    );
    assert_eq!(create(&mut vm)?, Some(handle.clone()));
    let next = enumerate(&mut vm, "GetInstances", api.input)?;
    assert_ne!(instance, next);
    assert_eq!(
        vm.get_field(next.as_object()?, "m_subsystemDescriptor")?,
        next_descriptor
    );
    assert_eq!(e.input()?.tracking.devices().collect::<Vec<_>>(), devices);
    // Even copying m_Ptr into an old object cannot reclaim its successor.
    vm.set_field(instance.as_object()?, "m_Ptr", handle.clone())?;
    let err = vm.invoke(start, &[instance]).unwrap_err();
    assert!(err.to_string().contains("different managed instance"));
    let _next = vm.root(next.as_object()?)?;
    let destroy = vm.find_method(module, api.base, "Destroy", 0)?;
    for _ in 0..2 {
        vm.invoke(destroy.clone(), std::slice::from_ref(&next))?;
        assert_eq!(
            vm.get_field(next.as_object()?, "m_Ptr")?,
            Value::NativeInt(0)
        );
        assert_eq!(
            vm.invoke_static(
                module,
                api.instances,
                "Internal_GetInstanceByPtr",
                std::slice::from_ref(&handle)
            )?,
            Some(Value::Null)
        );
    }
    assert_ne!(create(&mut vm)?, Some(handle));
    assert_ne!(enumerate(&mut vm, "GetInstances", api.input)?, next);
    Ok(())
}

#[test]
#[ignore = "requires Experimental.SubsystemManager with GetDisablesLegacyVR and VRTestMock"]
fn experimental_descriptors_keep_registration_order_and_legacy_capabilities() -> anyhow::Result<()>
{
    use crate::native::{bind, session, text};
    use std::path::PathBuf;
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let mut load = |name: &str| -> anyhow::Result<usize> {
        Ok(vm.load_assembly(&std::fs::read(
            dir.join(format!("UnityEngine.{name}Module.dll")),
        )?)?)
    };
    load("Core")?;
    let xr = load("XR")?;
    let vr = load("VR")?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [640, 480]);
    bind::install(&mut vm, &e);
    let api = EXPERIMENTAL;
    vm.invoke_static(xr, api.manager, "StaticConstructScriptingClassMap", &[])?;
    let standalone = vm.find_type(xr, "UnityEngine.Experimental.Subsystem")?;
    let mut descriptor_ty = vm.find_type(xr, "UnityEngine.Experimental.SubsystemDescriptor`1")?;
    descriptor_ty.generic_args = vec![standalone].into();
    let descriptor = vm.new_object(&descriptor_ty)?;
    let _descriptor = vm.root(descriptor)?;
    let set_id = vm.find_method(
        xr,
        "UnityEngine.Experimental.SubsystemDescriptor",
        "set_id",
        1,
    )?;
    let id = vm.string("standalone")?;
    vm.invoke(set_id, &[Value::Object(descriptor), Value::Object(id)])?;
    let register = |vm: &mut Runtime| {
        vm.invoke_static(
            xr,
            api.descriptors,
            "Internal_AddDescriptor",
            &[Value::Object(descriptor)],
        )
    };
    // The original IL adds to the list before reporting. No telemetry sink
    // exists, and retrying the same object should take the duplicate branch.
    assert!(matches!(
        register(&mut vm),
        Err(crysirror_dotnet::clr::Error::Unsupported(message)) if message.contains("subsystem analytics")
    ));
    assert_eq!(register(&mut vm)?, boolean(false));
    vm.invoke_static(
        vr,
        "UnityEngine.Internal.VR.VRTestMock",
        "AddTrackedDevice",
        &[Value::I32(3)],
    )?;
    let mut list_ty = vm.builtin("System.Collections.Generic.List`1");
    list_ty.generic_args =
        vec![vm.find_type(xr, "UnityEngine.Experimental.ISubsystemDescriptor")?].into();
    let list = vm.new_list(&list_ty, vec![])?;
    let _list = vm.root(list)?;
    let enumerate = |vm: &mut Runtime| {
        vm.invoke_static(
            xr,
            api.manager,
            "GetAllSubsystemDescriptors",
            &[Value::Object(list)],
        )?;
        vm.list_values(list)
    };
    let rows = enumerate(&mut vm)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1], Value::Object(descriptor));
    let integrated = "UnityEngine.Experimental.IntegratedSubsystemDescriptor";
    let get_id = vm.find_method(xr, integrated, "get_id", 0)?;
    let name = vm.invoke(get_id, &rows[..1])?.unwrap();
    assert_eq!(text(&vm, &name)?, VR_TEST.name);
    let get_vr = vm.find_method(xr, integrated, "get_disablesLegacyVr", 0)?;
    assert_eq!(vm.invoke(get_vr, &rows[..1])?, boolean(false));
    let get_input = vm.find_method(xr, api.descriptor, "get_disablesLegacyInput", 0)?;
    assert_eq!(vm.invoke(get_input, &rows[..1])?, boolean(false));
    let ptr = vm.get_field(rows[0].as_object()?, "m_Ptr")?;
    vm.invoke_static(xr, api.descriptors, "Internal_ClearManagedDescriptors", &[])?;
    assert_eq!(enumerate(&mut vm)?, vec![Value::Object(descriptor)]);
    let err = vm
        .invoke_static(xr, api.descriptors, "GetDisablesLegacyVR", &[ptr])
        .unwrap_err();
    assert!(err.to_string().contains("descriptor was cleared"));
    Ok(())
}

#[test]
#[ignore = "requires original VRTestMock, XRInputSubsystem and split SubsystemsModule registry"]
fn managed_input_subsystem_lifecycle_and_origin() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::path::PathBuf;
    const MOCK: &str = "UnityEngine.Internal.VR.VRTestMock";
    const XR_DEVICE: &str = "UnityEngine.XR.XRDevice";
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let mut load = |name: &str| -> anyhow::Result<usize> {
        Ok(vm.load_assembly(&std::fs::read(
            dir.join(format!("UnityEngine.{name}Module.dll")),
        )?)?)
    };
    load("Core")?;
    let registry = load("Subsystems")?;
    let xr = load("XR")?;
    let vr = load("VR")?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [640, 480]);
    bind::install(&mut vm, &e);
    let api = INTEGRATED;
    vm.invoke_static(
        registry,
        api.manager,
        "StaticConstructScriptingClassMap",
        &[],
    )?;
    assert!(e.input()?.tracking.registry.descriptor.is_none());
    assert_eq!(
        vm.invoke_static(vr, XR_DEVICE, "SetTrackingSpaceType", &[Value::I32(0)])?,
        boolean(false)
    );
    vm.invoke_static(vr, MOCK, "AddTrackedDevice", &[Value::I32(3)])?;
    let descriptor = e.input()?.tracking.registry.descriptor.unwrap();
    let ptr = vm
        .invoke_static(
            registry,
            api.descriptors,
            "Create",
            &[Value::NativeInt(descriptor)],
        )?
        .unwrap();
    let instance = vm
        .invoke_static(
            registry,
            api.instances,
            "Internal_GetInstanceByPtr",
            std::slice::from_ref(&ptr),
        )?
        .unwrap();
    let _root = vm.root(instance.as_object()?)?;
    let call = |vm: &mut Runtime, owner: &str, name: &str, args: &[Value]| {
        let method = vm.find_method(
            if owner == api.base { registry } else { xr },
            owner,
            name,
            args.len(),
        )?;
        let mut params = vec![instance.clone()];
        params.extend_from_slice(args);
        vm.invoke(method, &params)
    };
    let mut list_ty = vm.builtin("System.Collections.Generic.List`1");
    list_ty.generic_args = vec![e.managed_type(&vm, "UnityEngine.Vector3")?].into();
    let sentinel = e.layouts.new_vec3(&mut vm, Vec3::Y)?;
    let points = vm.new_list(&list_ty, vec![sentinel.clone()])?;
    let _points = vm.root(points)?;
    let boundary = |vm: &mut Runtime| {
        call(
            vm,
            api.input,
            "TryGetBoundaryPoints",
            &[Value::Object(points)],
        )
    };
    list_ty.generic_args = vec![e.managed_type(&vm, "UnityEngine.XR.InputDevice")?].into();
    let devices = vm.new_list(&list_ty, vec![])?;
    let _devices = vm.root(devices)?;
    let get_devices = |vm: &mut Runtime| {
        call(
            vm,
            api.input,
            "TryGetInputDevices",
            &[Value::Object(devices)],
        )
    };
    assert_eq!(call(&mut vm, api.base, "get_running", &[])?, boolean(false));
    assert_eq!(get_devices(&mut vm)?, boolean(true));
    assert!(vm.list_values(devices)?.is_empty());
    call(&mut vm, api.base, "Start", &[])?;
    assert_eq!(call(&mut vm, api.base, "get_running", &[])?, boolean(true));
    assert_eq!(boundary(&mut vm)?, boolean(false));
    assert_eq!(vm.list_values(points)?, vec![sentinel]);
    e.input()?.tracking.boundary.tracked.geometry = Some(std::sync::Arc::from([]));
    assert_eq!(boundary(&mut vm)?, boolean(true));
    assert!(vm.list_values(points)?.is_empty());
    assert_eq!(
        call(&mut vm, api.input, "TryRecenter", &[])?,
        boolean(false)
    );
    let p = e.layouts.new_vec3(&mut vm, Vec3::X)?;
    let q = e.layouts.new_quat(&mut vm, Quat::IDENTITY)?;
    vm.invoke_static(vr, MOCK, "UpdateHead", &[p, q])?;
    assert_eq!(call(&mut vm, api.input, "TryRecenter", &[])?, boolean(true));
    assert_eq!(e.input()?.tracking.pose(3).0, Vec3::ZERO);
    e.input()?.tracking.boundary.tracked.geometry =
        Some(std::sync::Arc::from([Vec3::X, Vec3::X + Vec3::Z, Vec3::Z]));
    assert_eq!(boundary(&mut vm)?, boolean(true));
    let local = vm.list_values(points)?;
    assert_eq!(local.len(), 3);
    assert_eq!(e.layouts.vec3(&mut vm, &local[0])?, Vec3::ZERO);
    assert_eq!(e.layouts.vec3(&mut vm, &local[2])?, Vec3::Z - Vec3::X);
    assert_eq!(
        vm.invoke_static(vr, XR_DEVICE, "SetTrackingSpaceType", &[Value::I32(0)])?,
        boolean(true)
    );
    assert_eq!(
        vm.invoke_static(vr, XR_DEVICE, "SetTrackingSpaceType", &[Value::I32(1)])?,
        boolean(false)
    );
    for mode in [0, 1, 2, 3, 4] {
        assert_eq!(
            call(
                &mut vm,
                api.input,
                "TrySetTrackingOriginMode",
                &[Value::I32(mode)]
            )?,
            boolean(mode == 1)
        );
    }
    assert_eq!(
        call(&mut vm, api.input, "GetSupportedTrackingOriginModes", &[])?,
        Some(Value::I32(1))
    );
    assert_eq!(
        call(&mut vm, api.input, "GetTrackingOriginMode", &[])?,
        Some(Value::I32(1))
    );
    let old = e.input()?.tracking.devices().next().unwrap().1;
    for _ in 0..2 {
        assert_eq!(get_devices(&mut vm)?, boolean(true));
        let rows = vm.list_values(devices)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            bind::physics::member(&vm, &rows[0], "m_DeviceId")?,
            Value::I64(old)
        );
    }
    assert_eq!(
        call(&mut vm, api.input, "GetIndex", &[])?,
        Some(Value::I32((old >> 32) as i32))
    );
    call(&mut vm, api.base, "Stop", &[])?;
    assert_eq!(boundary(&mut vm)?, boolean(false));
    assert_eq!(vm.list_values(points)?, local);
    assert_eq!(get_devices(&mut vm)?, boolean(true));
    assert!(vm.list_values(devices)?.is_empty());
    assert_eq!(
        call(&mut vm, api.input, "GetTrackingOriginMode", &[])?,
        Some(Value::I32(0))
    );
    assert_eq!(
        call(&mut vm, api.input, "TryRecenter", &[])?,
        boolean(false)
    );
    let p = e.layouts.new_vec3(&mut vm, Vec3::Y)?;
    let q = e.layouts.new_quat(&mut vm, Quat::IDENTITY)?;
    vm.invoke_static(vr, MOCK, "UpdateHead", &[p, q])?;
    call(&mut vm, api.base, "Start", &[])?;
    assert_eq!(e.input()?.tracking.device_node(old), None);
    assert_eq!(e.input()?.tracking.tracking_flags(3), 0);
    assert_eq!(
        call(&mut vm, api.input, "TryRecenter", &[])?,
        boolean(false)
    );
    call(&mut vm, api.base, "Destroy", &[])?;
    assert_eq!(e.input()?.tracking.local_point(Vec3::X), Vec3::X);
    assert!(
        e.input()?
            .tracking
            .registry
            .validate(ptr.as_native_int()?)
            .is_err()
    );
    Ok(())
}
