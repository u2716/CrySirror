// SPDX-License-Identifier: MPL-2.0
//! InputDevice and InputTracking share one live sample per registered
//! VRTestMock node. A joystick name alone supplies neither a pose nor an
//! output device. Historical values come exclusively from observed updates.
use super::super::physics::named;
use super::*;
use crate::native::{
    math::{byref, put},
    text,
};

const INPUT: &str = "UnityEngine.XR.InputDevices";
const TRACKING: &str = "UnityEngine.XR.InputTracking";
const DEVICE: &str = "UnityEngine.XR.InputDevice";
const USAGE: &str = "UnityEngine.XR.InputFeatureUsage";
pub(super) const DEVICE_ID: &str = "System.UInt64";

// Runtime::write_byref relies on the caller to supply the declared type.
// For address forms with exposed metadata, reject a mismatched destination
// before overwriting its contents (even Boolean and UInt32 share Value::I32).
pub(super) fn check_output(e: &Engine, vm: &mut Runtime, out: &Value, name: &str) -> R<()> {
    use crysirror_dotnet::clr::value::{ManagedByRef, ObjectData};
    let address = byref(out)?;
    let actual = match address {
        ManagedByRef::Boxed(obj) => match vm.heap.get(*obj)? {
            ObjectData::Boxed { ty, .. } => ty.clone(),
            _ => return Err(host("XR output requires a boxed value")),
        },
        ManagedByRef::ArrayElement { array, .. } => match vm.heap.get(*array)? {
            ObjectData::Array { element_type, .. } => element_type.clone(),
            _ => return Err(host("XR output requires an array element")),
        },
        ManagedByRef::Native { element, .. } => element.as_ref().clone(),
        ManagedByRef::MemoryView(view) => view.target_element.clone(),
        ManagedByRef::Reinterpreted(view) => view.target_element.clone(),
        ManagedByRef::StringElement { .. } => return Err(host("XR output cannot write a string")),
        ManagedByRef::Field { field, .. }
        | ManagedByRef::StructField { field, .. }
        | ManagedByRef::ThreadStatic { field, .. }
        | ManagedByRef::Static(field)
            if !field.owner.is_builtin() =>
        {
            vm.field_type(field)?
        }
        // Frame-local types belong to the CLR. Never infer their declaration
        // from the previous contents of an uninitialized out parameter.
        _ => return Ok(()),
    };
    let expected = if name.starts_with("System.") {
        vm.builtin(name)
    } else {
        e.managed_type(vm, name)?
    };
    if actual != expected {
        return Err(host(format!(
            "XR output expects {name}, got {}",
            vm.type_name(&actual)?
        )));
    }
    Ok(())
}

// Some legacy entry points accept System.Object rather than List<T>.
// Runtime::list_assign resizes before writing its first element. Verify both
// the destination and all rows first so even a failed or empty query cannot
// truncate another list, including an equally wide List<long>.
pub(super) fn write_list(
    e: &Engine,
    vm: &mut Runtime,
    dst: &Value,
    element: &str,
    values: Vec<Value>,
) -> R<()> {
    use crysirror_dotnet::clr::value::ObjectData;
    let ty = if element == DEVICE_ID {
        vm.builtin(DEVICE_ID)
    } else {
        e.managed_type(vm, element)?
    };
    let list = dst.as_object()?;
    let (backing, _) = vm.list_backing(list)?;
    let valid = matches!(vm.heap.get(backing)?,
        ObjectData::Array {element_type, lengths, lower_bounds, elements}
            if element_type == &ty && lengths.as_slice() == [elements.len()] && lower_bounds.as_slice() == [0]
    );
    if !valid
        || !values.iter().all(|row| match row {
            Value::I64(_) => element == DEVICE_ID,
            Value::Struct(s) => s.ty == ty,
            _ => false,
        })
    {
        return Err(host(format!("XR output requires List<{element}>")));
    }
    vm.list_assign(list, values)
}

const TRACKED: i32 = 0x20;
const HEAD: i32 = TRACKED | 1;
const LEFT_HAND: i32 = TRACKED | 4 | 0x100;
const RIGHT_HAND: i32 = TRACKED | 4 | 0x200;
const CONTROLLER: i32 = 0x40;
const REFERENCE: i32 = TRACKED | 0x80;

fn characteristics(node: i32) -> R<i32> {
    Ok(match node {
        0..=3 => HEAD,
        4 => LEFT_HAND,
        5 => RIGHT_HAND,
        6 => TRACKED | CONTROLLER,
        7 => REFERENCE,
        8 => TRACKED,
        _ => return Err(host("unrecognized XR device node")),
    })
}

// Earlier modules query the role natively. Match the mask order in the
// managed InputDevices.GetDeviceRole, including mixed controller flags.
fn legacy_role(flags: i32) -> i32 {
    for (mask, role) in [
        (HEAD, 1),
        (LEFT_HAND, 2),
        (RIGHT_HAND, 3),
        (CONTROLLER, 4),
        (REFERENCE, 5),
        (TRACKED, 6),
    ] {
        if flags & mask == mask {
            return role;
        }
    }
    0 // InputDeviceRole.Unknown
}

fn input_device(e: &Engine, vm: &mut Runtime, id: i64) -> R<Value> {
    let mut fields = vec![("m_DeviceId", Value::I64(id))];
    let layout = e.layouts.get(vm, DEVICE)?;
    for f in &layout.fields {
        match vm.assembly(f.assembly)?.field(f.token)?.name.as_str() {
            "m_DeviceId" => {}
            "m_Initialized" => fields.push(("m_Initialized", Value::I32(1))),
            _ => return Err(host("unknown XR InputDevice layout")),
        }
    }
    named(e, vm, DEVICE, &fields)
}

// Names come from XRModule.CommonUsages::.cctor, types from InputFeatureType.
// DiscreteStates is the unsigned bitmask form of InputTrackingState.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Feature {
    Tracked = 1,
    State = 2,
    Position = 5,
    Rotation = 6,
}

impl Feature {
    fn name(self) -> &'static str {
        match self {
            Self::Tracked => "IsTracked",
            Self::State => "TrackingState",
            Self::Position => "DevicePosition",
            Self::Rotation => "DeviceRotation",
        }
    }

    // CommonUsages also names each eye pose. Only expose it on the
    // corresponding eye node, without deriving any missing eye from Head.
    fn eye_name(self, node: i32) -> Option<&'static str> {
        Some(match (self, node) {
            (Self::Position, 0) => "LeftEyePosition",
            (Self::Position, 1) => "RightEyePosition",
            (Self::Position, 2) => "CenterEyePosition",
            (Self::Rotation, 0) => "LeftEyeRotation",
            (Self::Rotation, 1) => "RightEyeRotation",
            (Self::Rotation, 2) => "CenterEyeRotation",
            _ => return None,
        })
    }

    fn available(self, flags: i32) -> bool {
        match self {
            Self::Tracked | Self::State => true,
            Self::Position => flags & 1 != 0,
            Self::Rotation => flags & 2 != 0,
        }
    }

    fn names(self, node: i32, flags: i32) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.name())
            .chain(self.eye_name(node))
            .filter(move |_| self.available(flags))
    }
}

fn features(vm: &mut Runtime, e: &Engine, id: i64, list: &Value) -> R<bool> {
    let (node, flags) = {
        let input = e.input()?;
        let t = &input.tracking;
        let Some(node) = t.device_node(id) else {
            return Ok(false);
        };
        (node, t.tracking_flags(node))
    };
    let mut usages = vec![];
    // Until list_assign succeeds the names in these structs are reachable
    // only from Rust, including during allocation of subsequent entries.
    let mut roots = Vec::new();
    for feature in [
        Feature::Tracked,
        Feature::State,
        Feature::Position,
        Feature::Rotation,
    ] {
        for name in feature.names(node, flags) {
            let name = vm.string(name)?;
            roots.push(vm.root(name)?);
            usages.push(named(
                e,
                vm,
                USAGE,
                &[
                    ("m_Name", Value::Object(name)),
                    ("m_InternalType", Value::I32(feature as i32)),
                ],
            )?);
        }
    }
    write_list(e, vm, list, USAGE, usages)?;
    Ok(true)
}

fn read_feature(e: &Engine, vm: &mut Runtime, a: &[Value], feature: Feature) -> R<Option<Value>> {
    let (time, out) = match &a[2..] {
        [out] => (None, out),
        [time, out] => (Some(time.as_i64()?), out),
        _ => return Err(host("unexpected XR feature query arguments")),
    };
    if a[1].is_null() {
        return Ok(boolean(false));
    }
    let usage = text(vm, &a[1])?;
    let sample = {
        let input = e.input()?;
        let t = &input.tracking;
        let Some(n) = t.device_node(a[0].as_i64()?) else {
            return Ok(boolean(false));
        };
        t.features(n, time)
            .filter(|s| feature.names(n, s.flags).any(|name| name == usage))
    };
    let Some(sample) = sample else {
        return Ok(boolean(false));
    };
    check_output(
        e,
        vm,
        out,
        match feature {
            Feature::Tracked => "System.Boolean",
            Feature::State => "System.UInt32",
            Feature::Position => "UnityEngine.Vector3",
            Feature::Rotation => "UnityEngine.Quaternion",
        },
    )?;
    match feature {
        Feature::Tracked => put(vm, out, Value::I32(i32::from(sample.flags != 0)))?,
        Feature::State => put(vm, out, Value::I32(sample.flags))?,
        Feature::Position => e.layouts.put_vec3(vm, out, sample.position)?,
        Feature::Rotation => e.layouts.put_quat(vm, out, sample.rotation)?,
    }
    Ok(boolean(true))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        INPUT,
        &["GetDevices_Internal"],
        1,
        true,
        |e, vm, a| {
            let ids = e
                .input()?
                .tracking
                .devices()
                .map(|(_, id)| id)
                .collect::<Vec<_>>();
            let devices = ids
                .into_iter()
                .map(|id| input_device(e, vm, id))
                .collect::<R<Vec<_>>>()?;
            write_list(e, vm, &a[0], DEVICE, devices)?;
            Ok(None)
        },
    );
    on(vm, e, INPUT, &["GetDeviceName"], 1, true, |e, vm, a| {
        let node = e.input()?.tracking.device_node(a[0].as_i64()?);
        match node {
            Some(node) => e.string(vm, tracking::NAMES[node as usize]),
            None => Ok(Some(Value::Null)),
        }
    });
    for (method, flags) in [("GetDeviceRole", false), ("GetDeviceCharacteristics", true)] {
        // Some XRModules implement GetDeviceRole in IL over the flag query.
        if !vm.assemblies().any(|(module, asm)| {
            asm.name.starts_with("UnityEngine")
                && !super::super::native_entries(vm, module, INPUT, method, 1).is_empty()
        }) {
            continue;
        }
        on(vm, e, INPUT, &[method], 1, true, move |e, _, a| {
            let node = e.input()?.tracking.device_node(a[0].as_i64()?);
            let bits = node.map(characteristics).transpose()?.unwrap_or(0);
            Ok(Some(Value::I32(if flags {
                bits
            } else {
                legacy_role(bits)
            })))
        });
    }
    on(
        vm,
        e,
        INPUT,
        &["TryGetFeatureUsages"],
        2,
        true,
        |e, vm, a| Ok(boolean(features(vm, e, a[0].as_i64()?, &a[1])?)),
    );
    // Both InputTrackingState overloads convert through a UInt32 local in
    // the original IL, including resetting the enum on a failed query.
    for (suffix, feature) in [
        ("bool", Feature::Tracked),
        ("UInt32", Feature::State),
        ("Vector3f", Feature::Position),
        ("Quaternionf", Feature::Rotation),
    ] {
        for (operation, arity) in [("TryGetFeatureValue", 3), ("TryGetFeatureValueAtTime", 4)] {
            on(
                vm,
                e,
                INPUT,
                &[&format!("{operation}_{suffix}")],
                arity,
                true,
                move |e, vm, a| read_feature(e, vm, a, feature),
            );
        }
    }

    // In the first InputDevice ABI these delegates are on InputTracking.
    for owner in [TRACKING, INPUT] {
        on(vm, e, owner, &["IsDeviceValid"], 1, true, |e, _, a| {
            Ok(boolean(
                e.input()?.tracking.device_node(a[0].as_i64()?).is_some(),
            ))
        });
        output::haptics(vm, e, owner);
    }
}

#[test]
fn discrete_output_rejects_boolean_storage_without_overwriting() -> anyhow::Result<()> {
    use crate::native::session;
    use crysirror_dotnet::clr::value::ManagedByRef;
    let e = session::empty_engine("", [320, 180]);
    let mut vm = Runtime::with_game_config(Default::default());
    let id = {
        let mut input = e.input()?;
        let t = &mut input.tracking;
        let id = t.register(4)?.id;
        t.record(4, Vec3::X, Quat::IDENTITY, Some(1));
        id
    };
    let boolean_ty = vm.builtin("System.Boolean");
    let obj = vm.box_value(Value::I32(1), &boolean_ty)?.as_object()?;
    let _root = vm.root(obj)?;
    let out = ManagedByRef::Boxed(obj);
    let args = [
        Value::I64(id),
        Value::Object(vm.string("TrackingState")?),
        Value::ByRef(out.clone()),
    ];
    assert!(read_feature(&e, &mut vm, &args, Feature::State).is_err());
    assert_eq!(vm.read_byref(&out)?, Value::I32(1));
    Ok(())
}

#[test]
#[ignore = "requires original XRModule with InputDevice and timed tracking state overloads"]
fn managed_enum_uses_discrete_state_and_clears_only_its_own_failed_output() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::{MethodHandle, metadata::TypeSig, value::ManagedByRef};
    use std::path::PathBuf;
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let xr = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.XRModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [640, 480]);
    bind::install(&mut vm, &e);
    let id = {
        let mut input = e.input()?;
        let t = &mut input.tracking;
        let id = t.register(3)?.id;
        t.record(3, Vec3::X, Quat::IDENTITY, Some(101));
        id
    };
    let device = input_device(&e, &mut vm, id)?;
    let device_ty = vm.find_type(xr, DEVICE)?;
    let device = vm.box_value(device, &device_ty)?.as_object()?;
    let _device = vm.root(device)?;
    let state = vm.find_type(xr, "UnityEngine.XR.InputTrackingState")?;
    let mut usage = vm.find_type(xr, "UnityEngine.XR.InputFeatureUsage`1")?;
    usage.generic_args = vec![state.clone()].into();
    let string = vm.builtin("System.String");
    let ctor = vm.find_method_by_signature(&usage, ".ctor", &[string])?;
    let empty = vm.default_value(&usage)?;
    let usage = vm.box_value(empty, &usage)?.as_object()?;
    let _usage = vm.root(usage)?;
    let name = Value::Object(vm.string("TrackingState")?);
    vm.invoke(ctor, &[Value::ByRef(ManagedByRef::Boxed(usage)), name])?;
    let slot = vm.box_value(Value::I32(0), &state)?.as_object()?;
    let _slot = vm.root(slot)?;
    let out = ManagedByRef::Boxed(slot);
    let overload = |vm: &Runtime, arity: usize| -> R<MethodHandle> {
        let asm = vm.assembly(xr)?;
        for &token in &asm.type_def(device_ty.token)?.methods {
            let m = asm.method(token)?;
            if m.name == "TryGetFeatureValue"
                && m.signature.params.len() == arity
                && let Some(TypeSig::ByRef(target)) = m.signature.params.last()
                && target.as_ref() == &TypeSig::ValueType(state.token)
            {
                return Ok(MethodHandle::new(xr, token));
            }
        }
        Err(host("missing tracking state overload"))
    };
    vm.invoke_static(
        xr,
        TRACKING,
        "set_disablePositionalTracking",
        &[Value::I32(1)],
    )?;
    for (millis, expected) in [(None, Some(2)), (Some(101), Some(3)), (Some(102), None)] {
        let mut args = vec![
            Value::ByRef(ManagedByRef::Boxed(device)),
            vm.read_byref(&ManagedByRef::Boxed(usage))?,
        ];
        if let Some(time) = millis {
            let date = vm
                .invoke_static(
                    xr,
                    "UnityEngine.XR.TimeConverter",
                    "UnixTimeMillisecondsToLocalDateTime",
                    &[Value::I64(time)],
                )?
                .unwrap();
            args.push(date);
        }
        let method = overload(&vm, args.len())?;
        args.push(Value::ByRef(out.clone()));
        vm.write_byref(&out, Value::I32(63))?;
        assert_eq!(vm.invoke(method, &args)?, boolean(expected.is_some()));
        assert_eq!(vm.read_byref(&out)?, Value::I32(expected.unwrap_or(0)));
    }
    Ok(())
}

#[test]
fn id_list_validation_precedes_resize_and_write() -> anyhow::Result<()> {
    use crate::native::session;
    let e = session::empty_engine("", [320, 180]);
    let mut vm = Runtime::with_game_config(Default::default());
    let mut list_ty = vm.builtin("System.Collections.Generic.List`1");
    let initial = vec![Value::I64(11), Value::I64(12)];
    list_ty.generic_args = vec![vm.builtin("System.Int64")].into();
    let wrong = vm.new_list(&list_ty, initial.clone())?;
    let _wrong = vm.root(wrong)?;
    assert!(write_list(&e, &mut vm, &Value::Object(wrong), DEVICE_ID, vec![]).is_err());
    assert_eq!(vm.list_values(wrong)?, initial);
    list_ty.generic_args = vec![vm.builtin(DEVICE_ID)].into();
    let ids = vm.new_list(&list_ty, initial.clone())?;
    let _ids = vm.root(ids)?;
    let dst = Value::Object(ids);
    let backing = vm.list_backing(ids)?.0;
    assert!(
        write_list(
            &e,
            &mut vm,
            &dst,
            DEVICE_ID,
            vec![Value::I64(3), Value::I32(4)]
        )
        .is_err()
    );
    assert_eq!(vm.list_values(ids)?, initial);
    write_list(&e, &mut vm, &dst, DEVICE_ID, vec![Value::I64(7)])?;
    assert_eq!(vm.list_backing(ids)?, (backing, 1));
    assert_eq!(vm.list_values(ids)?, vec![Value::I64(7)]);
    write_list(&e, &mut vm, &dst, DEVICE_ID, vec![])?;
    assert!(vm.list_values(ids)?.is_empty());
    Ok(())
}

#[test]
fn tracking_bits_control_feature_availability() {
    assert_eq!(Feature::Position.eye_name(0), Some("LeftEyePosition"));
    assert_eq!(Feature::Rotation.eye_name(1), Some("RightEyeRotation"));
    assert_eq!(Feature::Rotation.eye_name(3), None);
    assert_eq!(Feature::State.eye_name(0), None);
    assert!(!Feature::Position.available(2));
    assert!(Feature::Rotation.available(2));
    assert!(Feature::Tracked.available(2));
    assert!(Feature::State.available(3));
    assert!(Feature::Position.available(3));
    assert_eq!(Feature::Position.names(0, 2).count(), 0);
    assert_eq!(
        Feature::Rotation.names(1, 2).collect::<Vec<_>>(),
        ["DeviceRotation", "RightEyeRotation"]
    );
    assert_eq!(Feature::Tracked.names(3, 0).next(), Some("IsTracked"));
}

#[test]
fn roles_follow_managed_mask_order() {
    for (node, bits, role) in [
        (0, 33, 1),
        (3, 33, 1),
        (4, 292, 2),
        (5, 548, 3),
        (6, 96, 4),
        (7, 160, 5),
        (8, 32, 6),
    ] {
        assert_eq!(characteristics(node).unwrap(), bits);
        assert_eq!(legacy_role(bits), role);
    }
    assert_eq!(legacy_role(LEFT_HAND | CONTROLLER), 2);
    assert_eq!(legacy_role(HEAD | RIGHT_HAND), 1);
    assert_eq!(legacy_role(REFERENCE | CONTROLLER), 4);
    assert_eq!(legacy_role(0x100 | 4), 0);
    assert!(characteristics(9).is_err());
}
