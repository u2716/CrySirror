// SPDX-License-Identifier: MPL-2.0
//! Before the move to RemoteConfigSettingsHelper the static map accessors
//! lived on RemoteConfigSettings. The offline host issues no server maps.
//! Only a null map can legitimately reach the absent-key path.
use super::{R, Runtime, Shared, Value, host, on, text};
use crate::native::{Engine, bind::matches_static_icall};
use crysirror_dotnet::clr::metadata::TypeSig;

const OWNER: &str = "UnityEngine.RemoteConfigSettings";

pub(super) fn null_map(a: &Value) -> R<()> {
    match a.as_native_int()? {
        0 => Ok(()),
        ptr => Err(host(format!("remote config map {ptr:#x} was never issued"))),
    }
}

pub(super) fn string_value(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    null_map(&a[0])?;
    // The native default crosses the same UTF-8 C string boundary as
    // RemoteConfigSettingsHelper.GetSafeStringValue.
    let value = if a[2].is_null() { String::new() } else { text(vm, &a[2])? };
    e.string(vm, value.split('\0').next().unwrap_or_default())
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    use TypeSig::{Bool, I, I4, I8, R4, String};
    let Some(module) = vm.assemblies()
        .find_map(|(i, m)| (m.name == "UnityEngine.UnityAnalyticsModule").then_some(i))
    else { return };
    let Ok(owner) = vm.find_type(module, OWNER) else { return };
    // 2018.3/4 MethodDefs 139–143 use one signed Int64 GetSafeNumber.
    // 2019.1 MethodDefs 140–145 split the int32 and int64 paths.
    for (name, ty) in [
        ("GetSafeMap", I), ("GetSafeNumber", I8), ("GetSafeInt", I4),
        ("GetSafeLong", I8), ("GetSafeFloat", R4), ("GetSafeBool", Bool),
        ("GetSafeStringValue", String),
    ] {
        let mut params = vec![I, String];
        if ty != I { params.push(ty.clone()); }
        if !vm.find_method(module, OWNER, name, params.len())
            .and_then(|h| vm.assembly(module)?.method(h.token))
            .is_ok_and(|m| m.owner == owner.token && matches_static_icall(m, &params, &ty))
        {
            continue;
        }
        on(vm, e, OWNER, &[name], params.len(), true, move |e, vm, a| {
            null_map(&a[0])?;
            if !a[1].is_null() { text(vm, &a[1])?; }
            if ty == I { return Ok(Some(Value::NativeInt(0))); }
            match (&ty, &a[2]) {
                (String, _) => string_value(e, vm, a),
                (I4 | Bool, Value::I32(_)) | (I8, Value::I64(_)) | (R4, Value::F32(_)) => {
                    Ok(Some(a[2].clone()))
                }
                _ => Err(host("unexpected remote config default type")),
            }
        });
    }
}

#[test]
#[ignore = "original 2018.3/4 or 2019.1 analytics module"]
fn original_remote_config_absent_map_and_typed_defaults() -> anyhow::Result<()> {
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.UnityAnalyticsModule.dll"))?)?;
    let e = crate::native::session::empty_engine_for_target(&version, [64, 64], Some(19));
    super::install(&mut vm, &e);
    let obj = vm.new_object(&vm.find_type(asm, OWNER)?)?;
    let _root = vm.root(obj)?;
    let this = Value::Object(obj);
    let key = Value::Object(vm.string("missing-名前")?);
    vm.invoke(vm.find_method(asm, OWNER, ".ctor", 1)?, &[this.clone(), key.clone()])?;
    let call = |vm: &mut Runtime, name| {
        vm.invoke(vm.find_method(asm, OWNER, name, 0)?, std::slice::from_ref(&this))
    };
    call(&mut vm, "UseSafeLock")?;
    let top = call(&mut vm, "GetSafeTopMap")?.unwrap();
    assert_eq!(top, Value::NativeInt(0));
    let nested = vm.invoke_static(asm, OWNER, "GetSafeMap", &[top, key.clone()])?.unwrap();
    assert_eq!(nested, Value::NativeInt(0));
    let read = |vm: &mut Runtime, name, default| {
        vm.invoke_static(asm, OWNER, name, &[nested.clone(), key.clone(), default])
    };
    let long = Value::I64(-0x1_2345_6789);
    if e.since(2019, 1) {
        assert_eq!(read(&mut vm, "GetSafeInt", Value::I32(-17))?, Some(Value::I32(-17)));
        assert_eq!(read(&mut vm, "GetSafeLong", long.clone())?, Some(long));
        assert!(!vm.has_named_binding(OWNER, "GetSafeNumber", 3, true));
    } else {
        assert_eq!(read(&mut vm, "GetSafeNumber", long.clone())?, Some(long));
        assert!(!vm.has_named_binding(OWNER, "GetSafeInt", 3, true));
    }
    assert_eq!(read(&mut vm, "GetSafeBool", Value::I32(1))?, Some(Value::I32(1)));
    let Some(Value::F32(f)) = read(&mut vm, "GetSafeFloat", Value::F32(-0.0))? else { panic!() };
    assert_eq!(f.to_bits(), (-0.0f32).to_bits());
    let s = Value::Object(vm.string("値\0tail")?);
    for (value, expected) in [(s, "値"), (Value::Null, "")] {
        let result = read(&mut vm, "GetSafeStringValue", value)?.unwrap();
        assert_eq!(text(&vm, &result)?, expected);
    }
    assert!(vm.invoke_static(asm, OWNER, "GetSafeMap", &[Value::NativeInt(1), key]).is_err());
    call(&mut vm, "ReleaseSafeLock")?;
    call(&mut vm, "Destroy")?;
    assert_eq!(vm.get_field(obj, "m_Ptr")?, Value::NativeInt(0));
    Ok(())
}
