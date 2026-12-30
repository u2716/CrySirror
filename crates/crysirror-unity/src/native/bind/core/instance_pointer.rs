// SPDX-License-Identifier: MPL-2.0
//! The marshalled-object slow path. Linux 6000.7.0f1 UnityPlayer.so
//! 02d42360 clears the flag, looks up the complete id, checks the native
//! class range and sets the flag only for a successful script-object lookup.
//! A published instance id can designate a different live generation after
//! a resource reload. Return the native receiver used by m_CachedPtr, not
//! a rooted GC handle (which is for object return marshalling).
use super::*;
use crate::native::{
    bind::{entity_ids, matches_static_icall, props::mono6},
    math::{deref, put},
};
use crysirror_dotnet::clr::{metadata::TypeSig, runtime::MethodKey};

const OWNER: &str = "UnityEngine.Object";
const GET: &str = "GetPtrFromInstanceID";
const INJECTED: &str = "GetPtrFromInstanceID_Injected";

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Some((module, asm)) = vm
        .assemblies()
        .find(|(_, a)| a.name == "UnityEngine.CoreModule")
    else {
        return;
    };
    let Ok(owner) = vm.find_type(module, OWNER) else {
        return;
    };
    // The desktop Int32 overload returns the same native-int receiver that
    // Object.GetCachedPtr loads from the instance field. The EntityId overload
    // below has a separate by-reference ABI.
    let desktop_pointer = matches!(e.build_target, Some(19 | 24))
        && !mono6::conflicting_core_target(vm, e)
        && asm.type_def(owner.token).is_ok_and(|o| {
            o.fields
                .iter()
                .filter_map(|&t| asm.field(t).ok())
                .any(|f| f.name == "m_CachedPtr" && f.flags & 0x10 == 0 && f.ty == TypeSig::I)
        });
    let id_ty = vm.find_type(module, "UnityEngine.EntityId").ok();
    let call = [GET, INJECTED].into_iter().find(|&name| {
        let Ok(m) = vm
            .find_method(module, OWNER, name, 3)
            .and_then(|h| asm.method(h.token))
        else {
            return false;
        };
        let [_, TypeSig::Class(t), _] = m.signature.params.as_slice() else {
            return false;
        };
        if m.owner != owner.token || !asm.type_name(*t).is_ok_and(|n| n == "System.Type") {
            return false;
        }
        let id = if name == INJECTED {
            if !mono6::verified_linux_core(e, asm.module_version_id) {
                return false;
            }
            let Some(t) = &id_ty else { return false };
            TypeSig::ByRef(Box::new(TypeSig::ValueType(t.token)))
        } else {
            if !desktop_pointer
                || !asm
                    .params
                    .iter()
                    .any(|p| p.method == m.token && p.sequence == 3 && p.flags & 0x02 != 0)
            {
                return false;
            }
            TypeSig::I4
        };
        matches_static_icall(
            m,
            &[
                id,
                TypeSig::Class(*t),
                TypeSig::ByRef(Box::new(TypeSig::Bool)),
            ],
            &TypeSig::I,
        )
    });
    let Some(name) = call else { return };
    let id_type = if name == INJECTED {
        "UnityEngine.EntityId&"
    } else {
        "System.Int32"
    };
    let engine = e.clone();
    vm.bind(
        MethodKey::new(
            OWNER,
            name,
            &[id_type, "System.Type", "System.Boolean&"],
            true,
        ),
        move |vm, args| {
            let key = deref(vm, &args[0])?;
            put(vm, &args[2], Value::I32(0))?;
            // The adapter writes a zero high word. Never alias a stale 64-bit
            // EntityId with a currently live low word.
            let instance = if let Value::Struct(s) = &key {
                let data = vm.native_value_image(&s.ty, &key)?;
                if data.len() == 8 && data[4..] != [0; 4] {
                    return Ok(Some(Value::NativeInt(0)));
                }
                i32::from_le_bytes(
                    data.get(..4)
                        .and_then(|b| b.try_into().ok())
                        .ok_or_else(|| host("invalid entity id"))?,
                )
            } else {
                entity_ids::decode(vm, &key)?
            };
            let (id, ty, script) = {
                let world = engine.world()?;
                let Some(id) = world.generation_from_instance_id(instance) else {
                    return Ok(Some(Value::NativeInt(0)));
                };
                let o = world.obj(id)?;
                (id, o.ty.clone(), o.class == world::CLASS_MONO_BEHAVIOUR)
            };
            let expected = type_arg(vm, &args[1])?;
            if !vm.type_assignable(&expected, &owner)? || !vm.type_assignable(&ty, &expected)? {
                return Ok(Some(Value::NativeInt(0)));
            }
            put(vm, &args[2], Value::I32(i32::from(script)))?;
            Ok(Some(Value::NativeInt(id as isize)))
        },
    );
}

#[test]
#[ignore = "requires original desktop Mono CoreModule with Object.GetPtrFromInstanceID"]
fn original_instance_pointer_and_script_flag() -> anyhow::Result<()> {
    use crate::native::{assets::Source, bind, session};
    use crysirror_dotnet::clr::value::ManagedByRef;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for file in [
        "mscorlib.dll",
        "netstandard.dll",
        "UnityEngine.ScriptingModule.dll",
        "UnityEngine.ManagedKernelModule.dll",
    ] {
        let path = dir.join(file);
        if path.is_file() {
            vm.load_assembly(&std::fs::read(path)?)?;
        }
    }
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e =
        session::empty_engine_for_target(&version, [64, 64], Some(bind::x64_framework_target()?));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Object", "Object.unity", 0);
    e.world()?.active_scene = scene;
    let method = vm.find_method(asm, OWNER, GET, 3)?;
    let first = vm.assembly(asm)?.method(method.token)?.signature.params[0].clone();
    let go = create_game_object(&e, &mut vm, None, "Actor", false)?;
    let tr = e.world()?.transform_of(go)?;
    let mono = vm.find_type(asm, "UnityEngine.MonoBehaviour")?;
    let script = add_component(&e, &mut vm, go, &mono)?;
    let so = "UnityEngine.ScriptableObject";
    let asset_type = vm.find_type(asm, so)?;
    let asset = vm.new_object(&asset_type)?;
    let _asset_root = vm.root(asset)?;
    let ctor = vm.find_method(asm, so, ".ctor", 0)?;
    vm.invoke(ctor, &[Value::Object(asset)])?;
    let asset_id = e.world()?.id(&Value::Object(asset))?;
    let probe = |vm: &mut Runtime,
                 instance: i32,
                 name: &str,
                 pointer: i32,
                 script: bool,
                 stale: bool|
     -> anyhow::Result<()> {
        let requested = vm.find_type(asm, name)?;
        let ty = Value::Object(vm.type_object(&requested)?);
        let bool_type = vm.builtin("System.Boolean");
        let flag = vm.new_array(bool_type, vec![Value::I32(i32::from(!script))])?;
        let _root = vm.root(flag)?;
        let out = Value::ByRef(ManagedByRef::ArrayElement {
            array: flag,
            index: 0,
        });
        let mut value = entity_ids::typed(vm, asm, &first, Value::I32(instance))?;
        if stale {
            let Value::Struct(ref s) = value else {
                unreachable!()
            };
            let mut bytes = vm.native_value_image(&s.ty, &value)?;
            bytes[7] = 1;
            value = vm.native_value_from_image(&s.ty, &bytes)?;
        }
        let ptr = vm.invoke(method.clone(), &[value, ty, out])?;
        assert_eq!(
            ptr,
            Some(Value::NativeInt(pointer as isize)),
            "{name} {instance}"
        );
        assert_eq!(
            vm.array_values(&Value::Object(flag))?,
            vec![Value::I32(i32::from(script))]
        );
        Ok(())
    };
    probe(&mut vm, go, OWNER, go, false, false)?;
    probe(&mut vm, tr, "UnityEngine.Component", tr, false, false)?;
    probe(&mut vm, tr, "UnityEngine.Camera", 0, false, false)?;
    probe(
        &mut vm,
        script,
        "UnityEngine.Behaviour",
        script,
        true,
        false,
    )?;
    probe(&mut vm, script, "UnityEngine.GameObject", 0, false, false)?;
    probe(&mut vm, asset_id, so, asset_id, true, false)?;
    probe(&mut vm, asset_id, "UnityEngine.Component", 0, false, false)?;
    probe(&mut vm, script, so, 0, false, false)?;
    probe(&mut vm, 0, OWNER, 0, false, false)?;
    if let TypeSig::ValueType(_) = first {
        let ty = vm.find_type(asm, "UnityEngine.EntityId")?;
        if vm.unmanaged_size(&ty)? == Some(8) {
            probe(&mut vm, go, OWNER, 0, false, true)?;
        }
    }
    lifecycle::destroy_now(&e, &mut vm, go)?;
    probe(&mut vm, script, OWNER, 0, false, false)?;
    probe(&mut vm, go, OWNER, 0, false, false)?;
    let replacement = create_game_object(&e, &mut vm, None, "Reload", false)?;
    let source = Source {
        file: 7,
        path_id: 99,
    };
    e.world()?.retain_resource_instance_id(source, go);
    e.world()?.publish_resource_instance_id(source, replacement);
    let wrapper = e.world()?.wrapper(replacement)?.as_object()?;
    assert_eq!(
        vm.get_field(wrapper, "m_CachedPtr")?,
        Value::NativeInt(replacement as isize)
    );
    probe(&mut vm, go, OWNER, replacement, false, false)?;
    probe(&mut vm, replacement, OWNER, 0, false, false)?;
    Ok(())
}
