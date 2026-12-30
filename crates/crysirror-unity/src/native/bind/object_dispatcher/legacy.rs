// SPDX-License-Identifier: MPL-2.0
//! ObjectDispatcher's original Int32-ID callback ABI. The Win64 and
//! Linux CoreModules have different method rows, even for identical calls.
use super::OWNER;
use crysirror_dotnet::clr::metadata::{Assembly, Constant, TypeSig};

pub(super) fn compatible(a: &Assembly) -> bool {
    layout(a).is_some()
}

fn layout(a: &Assembly) -> Option<()> {
    use TypeSig::{Bool, Class, GenericInst, I, I4, SzArray, ValueType, Void};
    let owner = a.type_def(a.type_def_by_name(OWNER)?).ok()?;
    let system = |name: &str| {
        a.type_refs
            .iter()
            .find(|r| r.namespace == "System" && r.name == name)
            .map(|r| r.token)
    };
    let array = |name: &str| Some(SzArray(Box::new(Class(a.type_def_by_name(name)?))));
    let action = |args: Vec<TypeSig>| {
        Some(GenericInst {
            is_value_type: false,
            base: system(&format!("Action`{}", args.len()))?,
            args,
        })
    };
    let ty = Class(system("Type")?);
    let mode = a.type_def_by_name("UnityEngine.ObjectDispatcher+TransformTrackingType")?;
    let flags = a.type_def_by_name("UnityEngine.ObjectDispatcher+TypeTrackingFlags")?;
    for (token, name, n) in [
        (mode, "GlobalTRS", 0),
        (mode, "LocalTRS", 1),
        (mode, "Hierarchy", 2),
        (flags, "SceneObjects", 1),
        (flags, "Assets", 2),
    ] {
        let field = a
            .type_def(token)
            .ok()?
            .fields
            .iter()
            .filter_map(|&i| a.field(i).ok())
            .find(|f| f.name == name)?;
        if !matches!(field.constant.as_ref(), Some(Constant::I4(value)) if *value == n) {
            return None;
        }
    }
    let data = a.type_def_by_name("UnityEngine.TypeDispatchData")?;
    let transforms = a.type_def_by_name("UnityEngine.TransformDispatchData")?;
    let native_array = a.type_def_by_name("Unity.Collections.NativeArray`1")?;
    // Each pointer passed to a managed dispatch callback is an array of
    // exactly these elements. In particular a newer EntityId must not be
    // written to an int slot.
    for (token, name, elem) in [
        (data, "changedID", I4),
        (data, "destroyedID", I4),
        (transforms, "transformedID", I4),
        (transforms, "parentID", I4),
        (
            transforms,
            "localToWorldMatrices",
            ValueType(a.type_def_by_name("UnityEngine.Matrix4x4")?),
        ),
        (
            transforms,
            "positions",
            ValueType(a.type_def_by_name("UnityEngine.Vector3")?),
        ),
        (
            transforms,
            "rotations",
            ValueType(a.type_def_by_name("UnityEngine.Quaternion")?),
        ),
        (
            transforms,
            "scales",
            ValueType(a.type_def_by_name("UnityEngine.Vector3")?),
        ),
    ] {
        let expected = GenericInst {
            is_value_type: true,
            base: native_array,
            args: vec![elem],
        };
        a.type_def(token)
            .ok()?
            .fields
            .iter()
            .filter_map(|&i| a.field(i).ok())
            .find(|f| f.name == name && f.ty == expected)?;
    }
    let type_result = action(vec![ValueType(data)])?;
    let transform_result = action(vec![ValueType(transforms)])?;
    let type_callback = action(vec![
        array("UnityEngine.Object")?,
        I,
        I,
        I4,
        I4,
        type_result.clone(),
    ])?;
    let transform_callback = action(vec![I, I, I, I, I, I, I4, transform_result.clone()])?;
    let components = action(vec![array("UnityEngine.Component")?])?;
    for (name, params, ret) in [
        ("CreateDispatchSystemHandle", vec![], I),
        ("DestroyDispatchSystemHandle", vec![I], Void),
        ("GetMaxDispatchHistoryFramesCount", vec![I], I4),
        ("SetMaxDispatchHistoryFramesCount", vec![I, I4], Void),
        (
            "EnableTypeTracking",
            vec![I, ty.clone(), ValueType(flags)],
            Void,
        ),
        ("DisableTypeTracking", vec![I, ty.clone()], Void),
        (
            "EnableTransformTracking",
            vec![I, ty.clone(), ValueType(mode)],
            Void,
        ),
        (
            "DisableTransformTracking",
            vec![I, ty.clone(), ValueType(mode)],
            Void,
        ),
        (
            "DispatchTypeChangesAndClear",
            vec![I, ty.clone(), type_callback, Bool, Bool, type_result],
            Void,
        ),
        (
            "DispatchTransformDataChangesAndClear",
            vec![
                I,
                ty.clone(),
                ValueType(mode),
                transform_callback,
                transform_result,
            ],
            Void,
        ),
        (
            "DispatchTransformChangesAndClear",
            vec![I, ty, ValueType(mode), components, Bool],
            Void,
        ),
    ] {
        owner
            .methods
            .iter()
            .filter_map(|&i| a.method(i).ok())
            .find(|m| m.name == name && super::super::matches_static_icall(m, &params, &ret))?;
    }
    Some(())
}
