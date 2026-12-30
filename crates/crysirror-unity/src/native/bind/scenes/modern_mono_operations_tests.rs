// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind::core::create_game_object, session};

const AO: &str = "UnityEngine.AsyncOperation";
const SC: &str = "UnityEngine.SceneManagement.Scene";
const SM: &str = "UnityEngine.SceneManagement.SceneManager";

#[test]
#[ignore = "requires Mono 2023.2+ CoreModule with AsyncOperation.BindingsMarshaller"]
fn original_async_operation_ownership_and_completion() -> anyhow::Result<()> {
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let target = crate::native::bind::x64_framework_target()?;
    let e = session::empty_engine_for_target(&version, [320, 180], Some(target));
    let setup = || -> anyhow::Result<(Runtime, usize)> {
        let mut vm = Runtime::with_game_config(Default::default());
        for name in ["mscorlib", "netstandard", "UnityEngine.SharedInternalsModule", "Unity.Scripting"] {
            let path = dir.join(format!("{name}.dll"));
            if path.is_file() {
                vm.load_assembly(&fs::read(path)?)?;
            }
        }
        let core = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        crate::native::bind::install(&mut vm, &e);
        Ok((vm, core))
    };
    let (mut vm, core) = setup()?;
    let id = modern_mono_operations::allocate_operation(&e, &vm, false, |id| e.defer_op(id))?;
    let wrap = |vm: &mut Runtime, asm| vm.invoke_static(
        asm, "UnityEngine.AsyncOperation+BindingsMarshaller", "ConvertToManaged", &[Value::NativeInt(id)],
    );
    let (mut foreign, other) = setup()?;
    assert!(wrap(&mut foreign, other).is_err());
    assert!(e.with_op(id, |op| op.native_pending && op.wrapper.is_none())?);
    let obj = wrap(&mut vm, core)?.unwrap();
    let root = vm.root(obj.as_object()?)?;
    assert_eq!(vm.get_field(root.object(), "m_Ptr")?, Value::NativeInt(id));
    assert!(wrap(&mut vm, core).is_err());
    assert_eq!(e.with_op(id, |op| op.native_owner)?, Some(root.object()));
    let call = |vm: &mut Runtime, name, args: &[Value]| {
        let method = vm.find_method(core, AO, name, args.len())?;
        let mut all = vec![obj.clone()];
        all.extend_from_slice(args);
        vm.invoke(method, &all)
    };
    assert_eq!(call(&mut vm, "get_isDone", &[])?, Some(Value::I32(0)));
    call(&mut vm, "set_priority", &[Value::I32(-11)])?;
    assert_eq!(call(&mut vm, "get_priority", &[])?, Some(Value::I32(-11)));
    let destroy = |vm: &mut Runtime| vm.invoke_static(core, AO, "InternalDestroy", &[Value::NativeInt(id)]);
    assert!(destroy(&mut vm).is_err());
    e.complete_deferred(&mut vm)?;
    assert_eq!(call(&mut vm, "get_isDone", &[])?, Some(Value::I32(1)));
    assert_eq!(call(&mut vm, "get_progress", &[])?, Some(Value::F32(1.0)));
    assert!(e.with_op(id, |op| op.wrapper.is_none())?);
    destroy(&mut vm)?;
    assert!(call(&mut vm, "get_priority", &[]).is_err());
    Ok(())
}

#[test]
#[ignore = "requires the original Linux Mono support DLLs and authored AsyncCompletionProbe.dll"]
fn unity6_public_scene_unload_completes_original_async_operation() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let core = std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?;
    let extras = ["Unity.Scripting.dll"]
        .into_iter()
        .filter_map(|name| {
            let p = std::env::var_os("UNITY_SUPPORT_DIR")
                .map(std::path::PathBuf::from)
                .map(|p| p.join(name))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| dir.join(name));
            p.is_file().then(|| std::fs::read(p))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let make_vm = || -> anyhow::Result<(Runtime, usize)> {
        let mut vm = Runtime::with_game_config(Default::default());
        for dep in &extras {
            vm.load_assembly(dep)?;
        }
        let a = vm.load_assembly(&core)?;
        Ok((vm, a))
    };
    let (mut vm, a) = make_vm()?;
    let probe = vm.load_assembly(&std::fs::read(
        std::env::var_os("UNITY_ASYNC_FIXTURE_DLL").unwrap(),
    )?)?;
    let e = session::empty_engine(&version, [1280, 720]);
    crate::native::bind::install(&mut vm, &e);
    let (first, next) = {
        let mut w = e.world()?;
        let a = w.new_scene("A", "A.unity", 2);
        let b = w.new_scene("B", "B.unity", 3);
        w.scene_mut(a).unwrap().loaded = true;
        w.scene_mut(b).unwrap().loaded = true;
        w.active_scene = a;
        (a, b)
    };
    let survivor = create_game_object(&e, &mut vm, None, "Keep A", false)?;
    e.world()?.active_scene = next;
    let removed = create_game_object(&e, &mut vm, None, "Remove B", false)?;

    let unload = |vm: &mut Runtime, handle| -> anyhow::Result<Value> {
        let scene = scene_value(&e, vm, handle)?;
        let m = vm.find_method_by_signature(
            &vm.find_type(a, SM)?,
            "UnloadSceneAsync",
            &[vm.find_type(a, SC)?],
        )?;
        assert!(vm.assembly(a)?.method(m.token)?.body.is_some());
        Ok(vm.invoke(m, &[scene])?.unwrap())
    };
    let unsupported = vm.find_method_by_signature(
        &vm.find_type(a, SM)?,
        "UnloadSceneAsync",
        &[
            vm.find_type(a, SC)?,
            vm.find_type(a, "UnityEngine.SceneManagement.UnloadSceneOptions")?,
        ],
    )?;
    let to_keep = scene_value(&e, &mut vm, next)?;
    let failure = vm
        .invoke(unsupported, &[to_keep, Value::I32(1)])
        .unwrap_err()
        .to_string();
    assert!(failure.contains("UnloadSceneOptions.None"), "{failure}");
    assert!(e.scene_requests.lock().unwrap().is_empty());
    assert!(e.world()?.obj(removed).is_ok());
    let op = unload(&mut vm, next)?;
    let op_root = vm.root(op.as_object()?)?;
    let h = op_id(&e, &mut vm, &op)?;
    assert!(h > 0);
    let call = |vm: &mut Runtime, name, extra: &[Value]| -> anyhow::Result<Option<Value>> {
        let m = vm.find_method(a, AO, name, extra.len())?;
        assert!(vm.assembly(a)?.method(m.token)?.body.is_some());
        let mut args = vec![op.clone()];
        args.extend_from_slice(extra);
        Ok(vm.invoke(m, &args)?)
    };
    assert_eq!(call(&mut vm, "get_isDone", &[])?, Some(Value::I32(0)));
    assert_eq!(call(&mut vm, "get_progress", &[])?, Some(Value::F32(0.)));
    let initial_priority = call(&mut vm, "get_priority", &[])?.unwrap();
    assert_eq!(initial_priority, Value::I32(0));
    assert_eq!(call(&mut vm, "set_priority", &[Value::I32(9)])?, None);
    assert_eq!(call(&mut vm, "get_priority", &[])?, Some(Value::I32(9)));
    assert_eq!(
        call(&mut vm, "get_allowSceneActivation", &[])?,
        Some(Value::I32(1))
    );
    assert_eq!(
        call(&mut vm, "set_allowSceneActivation", &[Value::I32(0)])?,
        None
    );
    assert_eq!(
        call(&mut vm, "get_allowSceneActivation", &[])?,
        Some(Value::I32(0))
    );
    assert_eq!(
        call(&mut vm, "set_allowSceneActivation", &[Value::I32(1)])?,
        None
    );

    let (mut foreign, fa) = make_vm()?;
    crate::native::bind::install(&mut foreign, &e);
    let foreign_modern = foreign.find_method(fa, AO, "get_isDone_Injected", 1)?;
    assert!(
        foreign
            .invoke(foreign_modern, &[Value::NativeInt(h)])
            .is_err()
    );
    let foreign_drop = foreign.find_method(fa, AO, "InternalDestroy", 1)?;
    assert!(
        foreign
            .invoke(foreign_drop, &[Value::NativeInt(h)])
            .is_err()
    );
    let attach = vm.find_method(a, AO, "InternalSetManagedObject", 2)?;
    let ty = vm.find_type(a, AO)?;
    let impostor = vm.new_object(&ty)?;
    let _impostor = vm.root(impostor)?;
    assert!(
        vm.invoke(attach, &[Value::NativeInt(h), Value::Object(impostor)])
            .is_err()
    );
    assert_eq!(
        e.with_op(h, |r| r.wrapper.as_ref().map(|w| w.object()))?,
        Some(op_root.object())
    );

    let destroy = vm.find_method(a, AO, "InternalDestroy", 1)?;
    assert!(vm.invoke(destroy.clone(), &[Value::NativeInt(h)]).is_err());
    let monitor = vm.find_method(probe, "AsyncCompletionProbe", "Attach", 1)?;
    let evidence = vm.find_method(probe, "AsyncCompletionProbe", "Evidence", 0)?;
    vm.invoke(monitor, std::slice::from_ref(&op))?;
    assert_eq!(vm.invoke(evidence.clone(), &[])?, Some(Value::I32(0)));
    assert!(unload(&mut vm, next)?.is_null());
    assert!(unload(&mut vm, 0)?.is_null());
    assert!(unload(&mut vm, first)?.is_null()); // the only other loaded scene is already queued to unload
    process_requests(&e, &mut vm)?;
    assert_eq!(vm.invoke(evidence.clone(), &[])?, Some(Value::I32(101)));
    process_requests(&e, &mut vm)?;
    assert_eq!(vm.invoke(evidence, &[])?, Some(Value::I32(101)));
    assert_eq!(call(&mut vm, "get_isDone", &[])?, Some(Value::I32(1)));
    assert_eq!(e.world()?.active_scene, first);
    assert!(e.world()?.obj(survivor).is_ok());
    assert!(e.world()?.obj(removed).is_err());
    let (root_retained, guest) = e.with_op(h, |o| (o.wrapper.is_some(), o.native_owner))?;
    assert!(
        !root_retained,
        "completed native operation must release its strong adapter root"
    );
    assert_eq!(guest, Some(op_root.object()));
    vm.invoke(destroy, &[Value::NativeInt(h)])?;
    assert!(call(&mut vm, "get_isDone", &[]).is_err());
    println!(
        "public-unload\t{version}\toriginal AsyncOperation wrapper, same-domain lifecycle, exactly once managed completion"
    );
    Ok(())
}
