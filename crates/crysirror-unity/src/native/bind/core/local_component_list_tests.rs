// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use anyhow::Context;
use crysirror_dotnet::clr::MethodHandle;
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "requires original Mono UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION"]
fn original_component_list_reads_live_owner_order_and_reuses_destination() -> anyhow::Result<()> {
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["mscorlib.dll", "netstandard.dll", "UnityEngine.SharedInternalsModule.dll",
        "Unity.Scripting.dll", "UnityEngine.ManagedKernelModule.dll", "UnityEngine.ScriptingModule.dll"] {
        if dir.join(name).is_file() {
            vm.load_assembly(&fs::read(dir.join(name))?)?;
        }
    }
    let core = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let component = vm.find_type(core, "UnityEngine.Component")?;
    let behaviour = vm.find_type(core, "UnityEngine.Behaviour")?;
    let camera = vm.find_type(core, "UnityEngine.Camera")?;
    let light = vm.find_type(core, "UnityEngine.Light")?;
    let method = vm.find_method(core, "UnityEngine.Component", "GetComponents", 2)?;
    let module = vm.assembly(core)?;
    let def = module.method(method.token)?;
    assert!(def.body.is_some() && def.signature.return_type.is_void() && def.signature.generic_arity == 0);
    let token = module.type_def(component.token)?.methods.iter().copied().find(|&t| {
        module.method(t).is_ok_and(|d| d.name == "GetComponents" && d.body.is_some()
            && d.signature.generic_arity == 1 && d.signature.params.len() == 1 && d.signature.return_type.is_void())
    }).context("original Component.GetComponents<T>(List<T>)")?;
    let mut generic = MethodHandle::new(core, token);
    generic.method_args = vec![component.clone()].into();

    let e = session::empty_engine(&version, [640, 480]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Local", "Local.unity", 0);
    e.world()?.active_scene = scene;
    let owner = create_game_object(&e, &mut vm, None, "Owner", false)?;
    let child = create_game_object(&e, &mut vm, None, "Child", false)?;
    let cam = add_component(&e, &mut vm, owner, &camera)?;
    let lamp = add_component(&e, &mut vm, owner, &light)?;
    let other = add_component(&e, &mut vm, child, &camera)?;
    let (transform, lens, source, unrelated) = {
        let mut w = e.world()?;
        let parent = w.transform_of(owner)?;
        let nested = w.transform_of(child)?;
        w.set_parent(nested, Some(parent), false)?;
        w.go_mut(owner)?.active_self = false;
        (w.wrapper(parent)?, w.wrapper(cam)?, w.wrapper(lamp)?, w.wrapper(other)?)
    };
    let _lens = vm.root(lens.as_object()?)?;
    let mut ty = vm.builtin("System.Collections.Generic.List`1");
    ty.generic_args = vec![component.clone()].into();
    let list = vm.new_list(&ty, vec![unrelated])?;
    let _keep = vm.root(list)?;
    let query = |vm: &mut Runtime, receiver: &Value, filter: &TypeHandle| -> anyhow::Result<()> {
        let arg = vm.type_object(filter)?;
        let _root = vm.root(arg)?;
        assert_eq!(vm.invoke(method.clone(), &[receiver.clone(), Value::Object(arg), Value::Object(list)])?, None);
        Ok(())
    };
    let check = |vm: &mut Runtime, expected: &[Value]| -> anyhow::Result<()> {
        let (backing, count) = vm.list_backing(list)?;
        assert_eq!(count, expected.len());
        let data = vm.array_values(&Value::Object(backing))?;
        assert_eq!(&data[..count], expected);
        assert!(data[count..].iter().all(Value::is_null), "removed wrappers retained in List");
        Ok(())
    };

    // Both original wrappers must overwrite the same list, even on an
    // inactive owner. Child components are not local and must never leak in.
    vm.collect_garbage_minor()?;
    assert_eq!(vm.invoke(generic, &[source.clone(), Value::Object(list)])?, None);
    vm.collect_garbage_minor()?;
    check(&mut vm, &[transform, lens.clone(), source.clone()])?;
    query(&mut vm, &source, &behaviour)?;
    check(&mut vm, &[lens.clone(), source.clone()])?;
    let bad = vm.invoke(method.clone(), &[source.clone(), Value::Null, Value::Object(list)]).unwrap_err();
    assert!(bad.to_string().contains("expected a System.Type"), "{bad}");
    check(&mut vm, &[lens.clone(), source.clone()])?;

    lifecycle::destroy_now(&e, &mut vm, cam)?;
    let stale = query(&mut vm, &lens, &component).unwrap_err();
    assert!(stale.to_string().contains("MissingReferenceException"), "{stale}");
    check(&mut vm, &[lens, source.clone()])?;
    query(&mut vm, &source, &camera)?;
    check(&mut vm, &[])?;
    let replacement = add_component(&e, &mut vm, owner, &camera)?;
    query(&mut vm, &source, &behaviour)?;
    vm.collect_garbage()?;
    check(&mut vm, &[source, e.world()?.wrapper(replacement)?])?;
    Ok(())
}
