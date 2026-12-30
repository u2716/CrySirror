// SPDX-License-Identifier: MPL-2.0
//! Several CoreModules move just the two name/index operations behind
//! SceneManagerAPIInternal. Keep the public override dispatch in managed IL.
use super::{Engine, Operation, R, Runtime, Shared, Value, host};
use crate::native::bind::{extras::get_field, generated_wrappers, matches_static_icall};
use crysirror_dotnet::clr::{metadata::TypeSig, runtime::MethodKey};

const MANAGER: &str = "UnityEngine.SceneManagement.SceneManager";
const API: &str = "UnityEngine.SceneManagement.SceneManagerAPIInternal";
const LOAD: &str = "LoadSceneAsyncNameIndexInternal_Injected";
const UNLOAD: &str = "UnloadSceneNameIndexInternal";
const PARAMETERS: &str = "UnityEngine.SceneManagement.LoadSceneParameters";
const OPTIONS: &str = "UnityEngine.SceneManagement.UnloadSceneOptions";

// The managed ABI returns the wrapper directly. Retain its identity after
// completion so the engine can drop its GC root once InvokeCompletionEvent
// returns and the original Finalize can then call InternalDestroy.
pub(super) fn schedule(
    e: &Engine,
    vm: &mut Runtime,
    scene_load: bool,
    start: impl FnOnce(&mut Runtime, isize) -> R<()>,
) -> R<Option<Value>> {
    let (wrapper, id) = e.new_operation(
        vm,
        "UnityEngine.AsyncOperation",
        Operation {
            scene_load,
            ..Operation::default()
        },
    )?;
    e.with_op(id, |op| op.native_owner = Some(wrapper))?;
    if let Err(err) = start(vm, id) {
        super::discard_failed_operation(e, id)?;
        return Err(err);
    }
    Ok(Some(Value::Object(wrapper)))
}

// The direct InternalCall receives T&, while a generated public wrapper
// supplies T by value. Check the resolved type before reading either layout.
pub(super) fn parameters(e: &Engine, vm: &Runtime, expected: &str, parameters: &Value) -> R<Value> {
    let value = match parameters {
        Value::ByRef(r) => vm.read_byref(r)?,
        v => v.clone(),
    };
    let ty = e.managed_type(vm, expected)?;
    if !matches!(&value, Value::Struct(s) if s.ty == ty) {
        return Err(host(format!("expected {expected}")));
    }
    let asm = vm.assembly(ty.assembly)?;
    let fields = &asm.type_def(ty.token)?.fields;
    let field_is = |token, name: &str, enum_type: &str| {
        asm.field(token).is_ok_and(|f| f.name == name
            && f.flags & 0x10 == 0
            && matches!(f.ty, TypeSig::ValueType(t) if asm.type_name(t).is_ok_and(|n| n == enum_type)))
    };
    let physics = match fields.as_slice() {
        [mode, physics]
            if expected == PARAMETERS
                && field_is(
                    *mode,
                    "m_LoadSceneMode",
                    "UnityEngine.SceneManagement.LoadSceneMode",
                ) =>
        {
            *physics
        }
        [physics] if expected == "UnityEngine.SceneManagement.CreateSceneParameters" => *physics,
        _ => return Err(host(format!("unsupported {expected} layout"))),
    };
    if !field_is(
        physics,
        "m_LocalPhysicsMode",
        "UnityEngine.SceneManagement.LocalPhysicsMode",
    ) {
        return Err(host("unexpected local physics mode field"));
    }
    let physics = get_field(vm, &value, "m_LocalPhysicsMode")?.as_i32()?;
    if physics != 0 {
        return Err(host("scene-local physics worlds are unsupported"));
    }
    Ok(value)
}

pub(super) fn additive(e: &Engine, vm: &Runtime, arg: &Value) -> R<bool> {
    let value = parameters(e, vm, PARAMETERS, arg)?;
    let mode = get_field(vm, &value, "m_LoadSceneMode")?.as_i32()?;
    match mode {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(host("invalid LoadSceneMode")),
    }
}

pub(super) fn check_unload_options(options: &Value) -> R<()> {
    if options.as_i32()? != 0 {
        return Err(host(
            "only UnloadSceneOptions.None is supported by this path",
        ));
    }
    Ok(())
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Some(a) = vm
        .assemblies()
        .find(|(_, asm)| asm.name == "UnityEngine.CoreModule")
        .map(|(a, _)| a)
    else {
        return;
    };
    let Ok(operation) = vm.find_type(a, "UnityEngine.AsyncOperation") else {
        return;
    };
    let Ok(asm) = vm.assembly(a) else { return };
    if operation.assembly != a
        || !asm.type_def(operation.token).is_ok_and(|def| {
            def.fields
                .iter()
                .filter_map(|&t| asm.field(t).ok())
                .any(|f| f.name == "m_Ptr" && f.flags & 0x10 == 0 && f.ty == TypeSig::I)
        })
    {
        return;
    }
    let bind = |vm: &mut Runtime, name: &str, args: &[(TypeSig, &str)]| {
        let Ok(method) = vm.find_method(a, API, name, args.len()) else {
            return;
        };
        let Ok(code) = vm.assembly(a).and_then(|asm| asm.method(method.token)) else {
            return;
        };
        let params = args.iter().map(|(ty, _)| ty.clone()).collect::<Vec<_>>();
        if !matches_static_icall(code, &params, &TypeSig::Class(operation.token)) {
            return;
        }
        let Some(call) = generated_wrappers::shared(vm, e, MANAGER, name, args.len(), true) else {
            return;
        };
        let names = args.iter().map(|(_, name)| *name).collect::<Vec<_>>();
        let key = MethodKey::new(API, name, &names, true);
        let load = name == LOAD;
        vm.bind(key, move |vm, args| {
            if load && !matches!(args.get(2), Some(Value::ByRef(_))) {
                return Err(host("injected load requires LoadSceneParameters&"));
            }
            call(vm, args)
        });
    };
    if let Ok(parameters) = vm.find_type(a, PARAMETERS) {
        bind(
            vm,
            LOAD,
            &[
                (TypeSig::String, "System.String"),
                (TypeSig::I4, "System.Int32"),
                (
                    TypeSig::ByRef(Box::new(TypeSig::ValueType(parameters.token))),
                    "UnityEngine.SceneManagement.LoadSceneParameters&",
                ),
                (TypeSig::Bool, "System.Boolean"),
            ],
        );
    }
    if let Ok(options) = vm.find_type(a, OPTIONS) {
        bind(
            vm,
            UNLOAD,
            &[
                (TypeSig::String, "System.String"),
                (TypeSig::I4, "System.Int32"),
                (TypeSig::Bool, "System.Boolean"),
                (TypeSig::ValueType(options.token), OPTIONS),
                (TypeSig::ByRef(Box::new(TypeSig::Bool)), "System.Boolean&"),
            ],
        );
    }
}

#[cfg(test)]
#[path = "managed_operations_tests.rs"]
mod tests;
