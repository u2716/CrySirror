// SPDX-License-Identifier: MPL-2.0
//! Unity 2018.1 moved AssetBundle into AssetBundleModule but still exposed
//! the old public Load overloads as native calls (MethodDefs 44–46).
//! Later managed wrappers, including their argument checks, run as IL.
use super::{Runtime, Shared, Value, host, on, patch};
use crate::native::bind::{matches_static_icall, native_entry};
use crysirror_dotnet::clr::metadata::TypeSig;

const AB: &str = "UnityEngine.AssetBundle";
const CREATE: &str = "UnityEngine.AssetBundleCreateRequest";
const UTILITY: &str = "UnityEngine.AssetBundleUtility";

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if !e.since(2018, 1) || e.since(2019, 1) {
        return;
    }
    let Some(module) = vm.assemblies().find_map(|(id, a)|
        (a.name == "UnityEngine.AssetBundleModule").then_some(id)) else { return };
    let Ok(bundle) = vm.find_type(module, AB) else { return };
    // Compare both declarations, including the exact System.Type and
    // Object/Object[]/AssetBundleRequest tokens from this assembly.
    for (name, arity, target) in [
        ("Load", 2, "LoadAsset_Internal"),
        ("LoadAsync", 2, "LoadAssetAsync_Internal"),
        ("LoadAll", 1, "LoadAssetWithSubAssets_Internal"),
    ] {
        let Some(old) = native_entry(vm, module, AB, name, arity) else { continue };
        let Some(new) = native_entry(vm, module, AB, target, 2) else { continue };
        if !old.has_this || !new.has_this || new.params[0] != TypeSig::String
            || old.params != new.params[2 - arity..] || old.return_type != new.return_type
        {
            continue;
        }
        let Some(load) = vm.named_callback(AB, target, 2, false) else { continue };
        on(vm, e, AB, &[name], arity, false, move |e, vm, args| {
            if arity == 1 {
                // Empty name is the native all-assets query. Keep the
                // supplied type filter and the original bundle receiver.
                let empty = e.string(vm, "")?.ok_or_else(|| host("empty asset query"))?;
                load(vm, &[args[0].clone(), empty, args[1].clone()])
            } else {
                load(vm, args)
            }
        });
    }
    if native_entry(vm, module, CREATE, "DisableCompatibilityChecks", 0)
        .is_some_and(|s| s.has_this && s.return_type == TypeSig::Void)
    {
        // This older setter has only the "disable" direction. It affects
        // the current request, never file access, CRC or archive decoding.
        on(vm, e, CREATE, &["DisableCompatibilityChecks"], 0, false, |e, vm, args| {
            let wrapper = args[0].as_object()?;
            let id = vm.get_field(wrapper, "m_Ptr")?.as_native_int()?;
            e.with_op(id, |op| {
                if op.owner_heap != vm.heap.id()
                    || op.wrapper.as_ref().is_none_or(|r| r.object() != wrapper)
                {
                    return Err(host("AssetBundleCreateRequest owner mismatch"));
                }
                op.skip_bundle_checks = true;
                Ok(None)
            })?
        });
    }
    let params = [
        TypeSig::SzArray(Box::new(TypeSig::Class(bundle.token))),
        TypeSig::SzArray(Box::new(TypeSig::String)),
    ];
    if vm.find_method(module, UTILITY, "PatchAssetBundles", 2)
        .and_then(|h| vm.assembly(module)?.method(h.token))
        .is_ok_and(|m| matches_static_icall(m, &params, &TypeSig::Void))
    {
        on(vm, e, UTILITY, &["PatchAssetBundles"], 2, true, patch::replace);
    }
}

#[test]
#[ignore = "requires original 2018.1 Mono CoreModule and AssetBundleModule"]
fn original_asset_bundle_legacy_module() -> anyhow::Result<()> {
    use super::{Entry, LiveBundle, Operation, PPtr, Source};
    use crate::native::{bind, session};
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let core = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let ab = vm.load_assembly(&fs::read(dir.join("UnityEngine.AssetBundleModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version, [320, 180], Some(19));
    bind::install(&mut vm, &e);
    // In-memory live container, with two already instantiated local PPtrs.
    let mut entries = Vec::new();
    let mut objects = Vec::new();
    for (path_id, name) in [(1, "first"), (2, "second")] {
        let id = bind::core::create_game_object(&e, &mut vm, None, name, false)?;
        e.loaded.lock().unwrap().insert(Source { file: 0, path_id }, id);
        objects.push(e.world()?.wrapper(id)?);
        entries.push(Entry {
            name: format!("assets/{name}.prefab"),
            preload: (0, 0),
            asset: PPtr { file_id: 0, path_id },
        });
    }
    let ty = vm.find_type(ab, AB)?;
    let obj = vm.new_object(&ty)?;
    e.bundles()?.live.insert(obj, LiveBundle {
        index: 0, file: 0, wrapper: vm.root(obj)?, entries, preload: Vec::new(),
        main: PPtr::default(), scenes: Vec::new(), name: "fixture".into(),
    });
    let arg = |vm: &mut Runtime, name| -> anyhow::Result<Value> {
        let ty = vm.find_type(core, name)?;
        Ok(Value::Object(vm.type_object(&ty)?))
    };
    let go = arg(&mut vm, "UnityEngine.GameObject")?;
    let _go = vm.root(go.as_object()?)?;
    let tr = arg(&mut vm, "UnityEngine.Transform")?;
    let key = Value::Object(vm.string("SECOND")?);
    let _key = vm.root(key.as_object()?)?;
    let call = |vm: &mut Runtime, method, args: &[Value]| {
        let h = vm.find_method(ab, AB, method, args.len())?;
        let mut values = vec![Value::Object(obj)];
        values.extend_from_slice(args);
        vm.invoke(h, &values)
    };
    assert_eq!(call(&mut vm, "Load", &[key.clone(), tr])?, Some(Value::Null));
    assert_eq!(call(&mut vm, "Load", &[key.clone(), go.clone()])?, Some(objects[1].clone()));
    let all = call(&mut vm, "LoadAll", std::slice::from_ref(&go))?.unwrap();
    assert_eq!(vm.array_values(&all)?, objects);
    let req = call(&mut vm, "LoadAsync", &[key, go])?.unwrap();
    let done = vm.find_method(core, "UnityEngine.AsyncOperation", "get_isDone", 0)?;
    assert_eq!(vm.invoke(done.clone(), std::slice::from_ref(&req))?, Some(Value::I32(0)));
    e.complete_deferred(&mut vm)?;
    assert_eq!(vm.invoke(done, std::slice::from_ref(&req))?, Some(Value::I32(1)));
    let asset = vm.find_method(ab, "UnityEngine.AssetBundleRequest", "get_asset", 0)?;
    assert_eq!(vm.invoke(asset, &[req])?, Some(objects[1].clone()));

    let (a, a_id) = e.new_operation(&mut vm, CREATE, Operation::default())?;
    let (_, b_id) = e.new_operation(&mut vm, CREATE, Operation::default())?;
    let disable = vm.find_method(ab, CREATE, "DisableCompatibilityChecks", 0)?;
    vm.invoke(disable.clone(), &[Value::Object(a)])?;
    assert!(e.with_op(a_id, |op| op.skip_bundle_checks)?);
    assert!(!e.with_op(b_id, |op| op.skip_bundle_checks)?);
    vm.set_field(a, "m_Ptr", Value::NativeInt(b_id))?;
    assert!(vm.invoke(disable, &[Value::Object(a)]).is_err());
    assert!(!e.with_op(b_id, |op| op.skip_bundle_checks)?);

    let live = Value::Object(vm.new_array(ty, vec![Value::Object(obj)])?);
    let strings = vm.builtin("System.String");
    let names = Value::Object(vm.new_array(strings, vec![])?);
    let err = vm.invoke_static(ab, UTILITY, "PatchAssetBundles", &[live, names]).unwrap_err();
    assert!(format!("{err:?}").contains("one file per bundle"));
    assert_eq!(e.bundles()?.live[&obj].entries.len(), 2);
    Ok(())
}
