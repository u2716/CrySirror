// SPDX-License-Identifier: MPL-2.0
//! Named SDKs are a BuildSettings property, independent of a display being
//! loaded or an input-only VRTestMock node being registered.
use super::super::{auto, native_entries};
use super::*;
use crate::managed::{Fields, Value as Field};
use crate::native::text;
use crysirror_dotnet::clr::metadata::Constant;

const SETTINGS: &str = "UnityEngine.XR.XRSettings";
const LEGACY: &str = "UnityEngine.VR.VRSettings";

fn configured(build: &Fields) -> R<Vec<String>> {
    // Class 141 has a vector<string> enabledVRDevices in the named SDK
    // layout. Older layouts have no named SDK vector.
    let Some(field) = build.get("enabledVRDevices") else {
        return Ok(Vec::new());
    };
    let Field::Array(entries) = field else {
        return Err(host("BuildSettings.enabledVRDevices is not an array"));
    };
    entries
        .iter()
        .map(|entry| match entry {
            Field::String(name) => Ok(name.clone()),
            _ => Err(host(
                "BuildSettings.enabledVRDevices has a non-string element",
            )),
        })
        .collect()
}

fn supported(e: &Engine) -> R<Vec<String>> {
    let (build, _) = auto::static_fields(e, auto::BUILD_SETTINGS)?;
    configured(&build)
}

fn requested(vm: &Runtime, value: &Value) -> R<Vec<String>> {
    use crysirror_dotnet::clr::value::ObjectData;
    // The managed single-name overload calls the string[] icall. A named
    // binding can also receive the single string directly.
    if let Ok(units) = vm.string_value(value) {
        return Ok(vec![String::from_utf16_lossy(&units)]);
    }
    let ObjectData::Array {
        element_type,
        lengths,
        lower_bounds,
        elements,
    } = vm.heap.get(value.as_object()?)?
    else {
        return Err(host("XR device load expects a string or string[]"));
    };
    if vm.type_name(element_type)? != "System.String"
        || lengths.as_slice() != [elements.len()]
        || lower_bounds.as_slice() != [0]
    {
        return Err(host("XR device priorities require a zero-based string[]"));
    }
    let mut names = Vec::new();
    for entry in elements.iter() {
        let name = text(vm, &entry)?;
        let stop = name.is_empty();
        names.push(name);
        if stop {
            break;
        }
    }
    Ok(names)
}

fn device_enum(vm: &Runtime, module: usize, name: &str) -> R<i32> {
    let ty = vm.find_type(module, "UnityEngine.VR.VRDeviceType")?;
    let asm = vm.assembly(module)?;
    for &token in &asm.type_def(ty.token)?.fields {
        let field = asm.field(token)?;
        if field.name == name
            && let Some(Constant::I4(value)) = field.constant.as_ref()
        {
            return Ok(*value);
        }
    }
    Err(host(format!("missing VRDeviceType.{name}")))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        SETTINGS,
        &["get_supportedDevices"],
        0,
        true,
        |e, vm, _| {
            Ok(Some(crate::player_bindings::string_array(
                vm,
                supported(e)?.into_iter(),
            )?))
        },
    );
    on(
        vm,
        e,
        SETTINGS,
        &["LoadDeviceByName"],
        1,
        true,
        |e, vm, a| {
            let names = requested(vm, &a[0])?;
            let configured = supported(e)?;
            for name in names {
                if name.is_empty() {
                    break;
                }
                if configured.iter().any(|sdk| sdk.eq_ignore_ascii_case(&name)) {
                    e.warn(format!(
                        "XR display provider {name} unavailable on this host"
                    ));
                } else {
                    e.warn(format!(
                        "XR display provider {name} not enabled in this build"
                    ));
                }
            }
            Ok(None)
        },
    );

    // Some frameworks implement these legacy members in IL, including
    // throwing compatibility shims. Only intercept true internal calls.
    let Some(module) = vm.assemblies().find_map(|(id, asm)| {
        (asm.name.starts_with("UnityEngine") && vm.find_type(id, LEGACY).is_ok()).then_some(id)
    }) else {
        return;
    };
    if !native_entries(vm, module, LEGACY, "get_loadedDevice", 0).is_empty() {
        let named = vm
            .find_method(module, LEGACY, "get_loadedDeviceName", 0)
            .is_ok();
        on(
            vm,
            e,
            LEGACY,
            &["get_loadedDevice"],
            0,
            true,
            move |_, vm, _| {
                let key = if named { "Unknown" } else { "None" };
                Ok(Some(Value::I32(device_enum(vm, module, key)?)))
            },
        );
    }
    if !native_entries(vm, module, LEGACY, "set_loadedDevice", 1).is_empty() {
        on(
            vm,
            e,
            LEGACY,
            &["set_loadedDevice"],
            1,
            true,
            move |e, vm, a| {
                let device = a[0].as_i32()?;
                if device != device_enum(vm, module, "None")? {
                    e.warn(format!("VR device {device} unavailable on this host"));
                }
                Ok(None)
            },
        );
    }
}

#[test]
fn build_device_priorities_and_load_overloads() -> anyhow::Result<()> {
    let devices = |entries| Fields(vec![("enabledVRDevices".into(), Field::Array(entries))]);
    let names = ["second", "first", "second"];
    let build = devices(
        names
            .iter()
            .map(|name| Field::String((*name).to_owned()))
            .collect(),
    );
    assert_eq!(configured(&build)?, names);
    assert!(configured(&devices(vec![Field::Int(7)])).is_err());
    let mut vm = Runtime::with_game_config(Default::default());
    let array = crate::player_bindings::string_array(&mut vm, configured(&build)?.into_iter())?;
    assert_eq!(requested(&vm, &array)?, names);
    let one = Value::Object(vm.string("first")?);
    assert_eq!(requested(&vm, &one)?, ["first"]);
    let _one = vm.root(one.as_object()?)?;
    let wrong = vm.builtin("System.Object");
    let mixed = Value::Object(vm.new_array(wrong, vec![one.clone()])?);
    assert!(requested(&vm, &mixed).is_err());
    let strings = vm.builtin("System.String");
    let empty = Value::Object(vm.string("")?);
    let _empty = vm.root(empty.as_object()?)?;
    let grid = Value::Object(vm.new_md_array(strings.clone(), &[1, 1], vec![one.clone()])?);
    assert!(requested(&vm, &grid).is_err());
    let priorities = Value::Object(vm.new_array(strings, vec![one, empty, Value::Null])?);
    assert_eq!(requested(&vm, &priorities)?, ["first", ""]);
    Ok(())
}
