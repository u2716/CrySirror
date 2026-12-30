// SPDX-License-Identifier: MPL-2.0
//! Desktop Mono ABI with managed node records and ManagedSpanWrapper setters.
//! The two standalone players share the same AssistiveSupport.CheckPlatformSupported
//! IL. Only RuntimePlatform 8 and 11 (or the editor) may activate a hierarchy.
use super::{ACTION, DATA, MANAGER, MODULE, Runtime, SERVICE, Shared, managed_utf16};
use crate::native::bind::{matches_static_icall, props::mono6::conflicting_core_target};
use crysirror_dotnet::clr::metadata::TypeSig::{self, *};

pub(super) fn compatible(vm: &Runtime, engine: &Shared) -> Option<()> {
    if !matches!(engine.build_target, Some(19 | 24)) || conflicting_core_target(vm, engine) {
        return None;
    }
    let (_, asm) = vm.assemblies().find(|(_, a)| a.name == MODULE)?;
    let core = vm
        .assemblies()
        .find(|(_, a)| a.name == "UnityEngine.CoreModule")?
        .1;
    let core_ref = asm.references.iter().find(|r| r.name == core.name)?.token;
    let external = |name: &str| {
        core.type_def_by_name(name)?;
        asm.type_refs
            .iter()
            .find(|r| r.scope == core_ref && asm.type_name(r.token).is_ok_and(|n| n == name))
            .map(|r| ValueType(r.token))
    };
    let local = |name: &str| asm.type_def_by_name(name).map(ValueType);
    let action = Class(asm.type_def_by_name(ACTION)?);
    let role = local("UnityEngine.Accessibility.AccessibilityRole")?;
    let state = local("UnityEngine.Accessibility.AccessibilityState")?;
    let context = "UnityEngine.Accessibility.AccessibilityNotificationContext";
    let span = ByRef(Box::new(external(managed_utf16::SPAN)?));
    let rect = external("UnityEngine.Rect")?;
    let language = external("UnityEngine.SystemLanguage")?;
    let data = ByRef(Box::new(local(DATA)?));
    let check = |owner: &str, name: &str, params: &[TypeSig], ret: TypeSig| {
        let owner = asm.type_def(asm.type_def_by_name(owner)?).ok()?;
        let mut candidates = owner
            .methods
            .iter()
            .filter_map(|&t| asm.method(t).ok())
            .filter(|m| m.name == name && m.signature.params.len() == params.len());
        let first = candidates.next()?;
        (candidates.next().is_none() && matches_static_icall(first, params, &ret)).then_some(())
    };
    // Marshal by field identity rather than copying the managed record. Validate
    // every reference we read, including the weak action's native handle.
    for (owner, name, ty) in [
        (ACTION, "m_Ptr", I),
        (DATA, "<label>k__BackingField", String),
        (DATA, "<value>k__BackingField", String),
        (DATA, "<hint>k__BackingField", String),
        (DATA, "<childIds>k__BackingField", SzArray(Box::new(I4))),
        (context, "<announcement>k__BackingField", String),
    ] {
        let record = asm.type_def(asm.type_def_by_name(owner)?).ok()?;
        record
            .fields
            .iter()
            .filter_map(|&t| asm.field(t).ok())
            .find(|f| f.flags & 0x10 == 0 && f.name == name && f.ty == ty)?;
    }
    check(ACTION, "Internal_Create", std::slice::from_ref(&action), I)?;
    check(ACTION, "Internal_Destroy", &[I], Void)?;
    check(ACTION, "get_id_Injected", &[I], I4)?;
    check(ACTION, "set_id_Injected", &[I, I4], Void)?;
    for name in ["get_label_Injected", "set_label_Injected"] {
        check(ACTION, name, &[I, span.clone()], Void)?;
    }
    check(SERVICE, "IsScreenReaderEnabled", &[], Bool)?;
    check(SERVICE, "Lock", &[], Void)?;
    check(SERVICE, "Unlock", &[], Void)?;
    check(
        SERVICE,
        "SendAccessibilityNotification",
        &[ByRef(Box::new(local(context)?))],
        Void,
    )?;
    check(
        SERVICE,
        "GetApplicationAccessibilityLanguage_Injected",
        std::slice::from_ref(&span),
        Void,
    )?;
    check(
        SERVICE,
        "SetApplicationAccessibilityLanguage",
        std::slice::from_ref(&language),
        Void,
    )?;
    check(MANAGER, "CreateNativeNode", &[I4], Bool)?;
    check(
        MANAGER,
        "CreateNativeNodeWithData_Injected",
        std::slice::from_ref(&data),
        Bool,
    )?;
    check(MANAGER, "GetIsFocused", &[I4], Bool)?;
    check(MANAGER, "SetParent", &[I4, I4, I4], Void)?;
    for (name, ty) in [
        ("DestroyNativeNode", I4),
        ("SetIsActive", Bool),
        ("SetRole", role),
        ("SetAllowsDirectInteraction", Bool),
        ("SetState", state),
        ("SetActions", SzArray(Box::new(action))),
        ("SetLanguage", language),
        ("SetFrame_Injected", ByRef(Box::new(rect))),
        ("SetNodeData_Injected", data),
        ("SetChildren_Injected", span.clone()),
        ("SetLabel_Injected", span.clone()),
        ("SetValue_Injected", span.clone()),
        ("SetHint_Injected", span),
    ] {
        check(MANAGER, name, &[I4, ty], Void)?;
    }
    Some(())
}
