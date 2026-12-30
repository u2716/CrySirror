// SPDX-License-Identifier: MPL-2.0
//! Application load overloads before the SceneManager façade.
use super::{
    Engine, R, Runtime, Shared, Value, bool_arg, host, queue_load, request, scene_source, text,
};
use crate::native::bind::matches_static_icall;
use crysirror_dotnet::clr::{
    metadata::{Assembly, MethodDef, TypeSig},
    runtime::MethodKey,
};

const APP: &str = "UnityEngine.Application";
const MANAGER: &str = "UnityEngine.SceneManagement.SceneManager";
const LOAD: &str = "LoadSceneAsyncNameIndexInternal";

#[derive(Clone, Copy)]
enum Call {
    Index(bool),
    Name(bool),
    NameAndMode,
    Operation,
    OperationAndCompletion,
}

impl Call {
    fn detect(asm: &Assembly, method: &MethodDef) -> Option<Self> {
        use TypeSig::{Bool, I4, String};
        let params = method.signature.params.as_slice();
        if matches_static_icall(method, params, &TypeSig::Void) {
            return match (method.name.as_str(), params) {
                ("LoadLevel" | "Internal_LoadLevelCustom", [I4]) => Some(Self::Index(false)),
                ("LoadLevelAdditive", [I4]) => Some(Self::Index(true)),
                ("LoadLevel" | "LoadLevelName" | "Internal_LoadLevelName", [String]) => {
                    Some(Self::Name(false))
                }
                ("LoadLevelAdditive", [String]) => Some(Self::Name(true)),
                ("LoadLevelName", [String, Bool]) => Some(Self::NameAndMode),
                _ => None,
            };
        }
        if method.name != "LoadLevelAsync" {
            return None;
        }
        let operation = TypeSig::Class(asm.type_def_by_name("UnityEngine.AsyncOperation")?);
        if !matches_static_icall(method, params, &operation) {
            return None;
        }
        match params {
            [String, I4, Bool] => Some(Self::Operation),
            [String, I4, Bool, Bool] => Some(Self::OperationAndCompletion),
            _ => None,
        }
    }

    fn signature(self) -> &'static [&'static str] {
        match self {
            Self::Index(_) => &["System.Int32"],
            Self::Name(_) => &["System.String"],
            Self::NameAndMode => &["System.String", "System.Boolean"],
            Self::Operation => &["System.String", "System.Int32", "System.Boolean"],
            Self::OperationAndCompletion => &[
                "System.String",
                "System.Int32",
                "System.Boolean",
                "System.Boolean",
            ],
        }
    }

    fn invoke(self, e: &Engine, vm: &mut Runtime, args: &[Value]) -> R<Option<Value>> {
        let (name, index, additive) = match (self, args) {
            (Self::Index(add), [index]) => (None, index.as_i32()?, add),
            (Self::Name(add), [name]) => (Some(text(vm, name)?), -1, add),
            (Self::NameAndMode, [name, add]) => (Some(text(vm, name)?), -1, bool_arg(add)?),
            (Self::Operation, [name, index, add]) => {
                return request(e, vm, name, index.as_i32()?, bool_arg(add)?, false);
            }
            (Self::OperationAndCompletion, [name, index, add, force]) => {
                return request(
                    e,
                    vm,
                    name,
                    index.as_i32()?,
                    bool_arg(add)?,
                    bool_arg(force)?,
                );
            }
            _ => {
                return Err(host(
                    "Application level load arguments do not match the declaration",
                ));
            }
        };
        // Native void calls expose no AsyncOperation. A managed void wrapper
        // that calls an operation-returning method performs its own IL pop.
        if let Some(source) = scene_source(e, name.as_deref(), index)? {
            queue_load(e, source, additive, true, None)?;
        }
        Ok(None)
    }
}

fn entries(asm: &Assembly) -> impl Iterator<Item = (MethodKey, Call)> + '_ {
    asm.type_def_by_name(APP)
        .and_then(|t| asm.type_def(t).ok())
        .into_iter()
        .flat_map(|def| def.methods.iter())
        .filter_map(move |&token| {
            let method = asm.method(token).ok()?;
            let call = Call::detect(asm, method)?;
            Some((
                MethodKey::new(APP, method.name.as_str(), call.signature(), true),
                call,
            ))
        })
}

pub(super) fn declared(asm: &Assembly) -> bool {
    entries(asm).next().is_some()
}

pub(super) fn install(vm: &mut Runtime, e: &Shared, module: usize) {
    let Ok(asm) = vm.assembly(module) else { return };
    let calls = entries(asm).collect::<Vec<_>>();
    for (key, call) in calls {
        let engine = e.clone();
        vm.bind(key, move |vm, args| call.invoke(&engine, vm, args));
    }
}

// The original SceneManager reused Application's four-operand native
// convention. Later methods with this name have IL and LoadSceneParameters;
// let that IL reach its distinct injected method.
pub(super) fn install_manager(vm: &mut Runtime, e: &Shared) {
    let present = vm.assemblies().any(|(module, asm)| {
        if !matches!(asm.name.as_str(), "UnityEngine" | "UnityEngine.CoreModule") {
            return false;
        }
        let Some(operation) = asm.type_def_by_name("UnityEngine.AsyncOperation") else {
            return false;
        };
        vm.find_method(module, MANAGER, LOAD, 4)
            .and_then(|method| asm.method(method.token))
            .is_ok_and(|method| {
                matches_static_icall(
                    method,
                    &[TypeSig::String, TypeSig::I4, TypeSig::Bool, TypeSig::Bool],
                    &TypeSig::Class(operation),
                )
            })
    });
    if present {
        let engine = e.clone();
        let call = Call::OperationAndCompletion;
        vm.bind(
            MethodKey::new(MANAGER, LOAD, call.signature(), true),
            move |vm, args| call.invoke(&engine, vm, args),
        );
    }
}

#[cfg(test)]
#[path = "legacy_loads_tests.rs"]
mod tests;
