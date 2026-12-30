// SPDX-License-Identifier: MPL-2.0
//! `HumanTrait` over the native humanoid tables (`crate::humanoid`).
//!
//! Internal_* calls (2018.2+) take native bone indices; the managed
//! wrappers convert with GetBoneIndexFromMono/ToMono. The 2017.4 player
//! binds MuscleFromBone, BoneFromMuscle, RequiredBone and GetParentBone
//! directly; they take `HumanBodyBones` values and convert the same way.
//! `HasCollider(Avatar, bone)` (2017.4) uses the serialized human
//! collider table, not the live scene physics colliders.
use super::*;
use crate::humanoid as h;
use crate::native::math::boolean;

const HT: &str = "UnityEngine.HumanTrait";

fn mono(v: &Value) -> R<Option<usize>> {
    Ok(h::from_mono(v.as_i32()?))
}

fn native(v: &Value) -> R<Option<usize>> {
    let i = v.as_i32()?;
    Ok((0..h::BONES as i32).contains(&i).then_some(i as usize))
}

fn index(v: Option<usize>) -> Option<Value> {
    Some(Value::I32(v.map_or(-1, |v| v as i32)))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    // Where the managed wrapper already maps HumanBodyBones, the internal
    // call takes a native index. Never translate UpperChest twice.
    let declares = |name, arity| vm.assemblies().any(|(id, asm)| {
        asm.name == "UnityEngine.AnimationModule" && vm.find_method(id, HT, name, arity).is_ok()
    });
    let internal_collider = declares("Internal_HasCollider", 2);
    let internal_map = declares("Internal_GetBoneIndexFromMono", 1);
    if internal_collider || e.unity_version == "2017.4.24f1" || e.unity_version.starts_with("4.") || e.unity_version.starts_with("5.") {
        // Retail 805960 maps Mono bone numbers through 7C4AE0 before
        // 7C6900: non-body bones and absent/empty human skeletons are
        // false. m_ColliderIndex then uses -1 as its no-collider sentinel.
        let name = if internal_collider { "Internal_HasCollider" } else { "HasCollider" };
        on(vm, e, HT, &[name], 2, true, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let (fields, _) = props::component_fields(e, id)?;
            let bone = if internal_collider { native(&a[1])? } else { mono(&a[1])? };
            let Some(bone) = bone.filter(|&b| b < 25) else {
                return Ok(boolean(false));
            };
            use crate::managed::Value as Data;
            let nodes = props::field(&fields, "m_Avatar.m_Human.data.m_Skeleton.data.m_Node");
            if !matches!(nodes, Some(Data::Array(items)) if !items.is_empty()) {
                return Ok(boolean(false));
            }
            let Some(Data::Array(indices)) =
                props::field(&fields, "m_Avatar.m_Human.data.m_ColliderIndex")
            else {
                return Err(host("Avatar human collider index table missing"));
            };
            match indices.get(bone) {
                Some(Data::Int(index)) => Ok(boolean(*index != -1)),
                _ => Err(host("Avatar human collider index invalid")),
            }
        });
    }
    on(vm, e, HT, &["get_MuscleCount"], 0, true, |_, _, _| Ok(Some(Value::I32(h::MUSCLES as i32))));
    on(vm, e, HT, &["get_BoneCount"], 0, true, |_, _, _| Ok(Some(Value::I32(h::BONES as i32))));
    on(vm, e, HT, &["get_RequiredBoneCount"], 0, true, |_, _, _| Ok(Some(Value::I32(h::REQUIRED_BONES as i32))));
    on(vm, e, HT, &["get_MuscleName"], 0, true, |_, vm, _| {
        let names: Vec<String> = (0..h::MUSCLES).filter_map(h::muscle_name).collect();
        Ok(Some(crate::player_bindings::string_array(vm, names.into_iter())?))
    });
    // Bone names in HumanBodyBones order.
    on(vm, e, HT, &["get_BoneName"], 0, true, |_, vm, _| {
        let names: Vec<String> = (0..h::BONES as i32).filter_map(|m| h::from_mono(m).and_then(h::bone_name)).collect();
        Ok(Some(crate::player_bindings::string_array(vm, names.into_iter())?))
    });
    // Leave the newer managed range check and its exception intact.
    let map_name = if internal_map { "Internal_GetBoneIndexFromMono" } else { "GetBoneIndexFromMono" };
    on(vm, e, HT, &[map_name], 1, true, |_, _, a| Ok(index(mono(&a[0])?)));
    on(vm, e, HT, &["GetBoneIndexToMono"], 1, true, |_, _, a| Ok(Some(Value::I32(native(&a[0])?.and_then(h::to_mono).unwrap_or(-1)))));
    on(vm, e, HT, &["Internal_MuscleFromBone"], 2, true, |_, _, a| {
        let dof = usize::try_from(a[1].as_i32()?).ok();
        Ok(index(native(&a[0])?.zip(dof).and_then(|(b, d)| h::muscle_from_bone(b, d))))
    });
    on(vm, e, HT, &["MuscleFromBone"], 2, true, |_, _, a| {
        let dof = usize::try_from(a[1].as_i32()?).ok();
        Ok(index(mono(&a[0])?.zip(dof).and_then(|(b, d)| h::muscle_from_bone(b, d))))
    });
    on(vm, e, HT, &["Internal_BoneFromMuscle"], 1, true, |_, _, a| {
        Ok(index(usize::try_from(a[0].as_i32()?).ok().and_then(h::bone_from_muscle)))
    });
    on(vm, e, HT, &["BoneFromMuscle"], 1, true, |_, _, a| {
        let bone = usize::try_from(a[0].as_i32()?).ok().and_then(h::bone_from_muscle);
        Ok(Some(Value::I32(bone.and_then(h::to_mono).unwrap_or(-1))))
    });
    on(vm, e, HT, &["Internal_RequiredBone"], 1, true, |_, _, a| Ok(boolean(native(&a[0])?.is_some_and(h::required))));
    on(vm, e, HT, &["RequiredBone"], 1, true, |_, _, a| Ok(boolean(mono(&a[0])?.is_some_and(h::required))));
    on(vm, e, HT, &["Internal_GetParent"], 1, true, |_, _, a| Ok(index(native(&a[0])?.and_then(h::parent))));
    on(vm, e, HT, &["GetParentBone"], 1, true, |_, _, a| {
        Ok(Some(Value::I32(mono(&a[0])?.and_then(h::parent).and_then(h::to_mono).unwrap_or(-1))))
    });
    on(vm, e, HT, &["Internal_GetBoneHierarchyMass"], 1, true, |_, _, a| {
        Ok(Some(Value::F32(native(&a[0])?.map_or(0.0, h::hierarchy_mass))))
    });
    for (name, max) in [("GetMuscleDefaultMin", false), ("GetMuscleDefaultMax", true)] {
        on(vm, e, HT, &[name], 1, true, move |_, _, a| {
            let (lo, hi) = usize::try_from(a[0].as_i32()?).map_or((0.0, 0.0), h::muscle_limits);
            Ok(Some(Value::F32(if max { hi } else { lo })))
        });
    }
}


#[cfg(test)]
#[test]
#[ignore = "Requires retail UNITY_MODULES_2017 and UNITY_LEGACY_HUMANOID_ORACLE output"]
fn ec2017_human_trait_has_collider_matches_retail() -> anyhow::Result<()> {
    use crate::{
        managed::{Fields, Value as Data},
        native::{bind, session},
    };
    use anyhow::Context;
    use std::{collections::HashMap, env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var_os("UNITY_MODULES_2017").context("UNITY_MODULES_2017")?);
    let oracle = fs::read_to_string(
        env::var_os("UNITY_LEGACY_HUMANOID_ORACLE").context("UNITY_LEGACY_HUMANOID_ORACLE")?,
    )?;
    let mut vm = Runtime::with_game_config(Default::default());
    let module = vm.load_assembly(&fs::read(dir.join("UnityEngine.AnimationModule.dll"))?)?;
    vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine("2017.4.24f1", [640, 480]);
    bind::install(&mut vm, &e);
    let avatar = vm.find_type(module, "UnityEngine.Avatar")?;
    let mut assets = HashMap::new();
    let mut cases = 0;
    for line in oracle.lines() {
        let row: Vec<i32> = line
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()?;
        let &[has_human, has_skeleton, has_nodes, x, y, z, bone, expected] = row.as_slice() else {
            anyhow::bail!("invalid original collider test row {line}");
        };
        let key = (has_human, has_skeleton, has_nodes, x, y, z);
        let object = if let Some(&object) = assets.get(&key) {
            object
        } else {
            let mut f = Fields::default();
            if has_human != 0 {
                let mut indices = vec![Data::Int(-1); 25];
                for (index, field) in [x, y, z].into_iter().enumerate() {
                    if let Ok(field) = usize::try_from(field) {
                        indices[field] = Data::Int(index as i64);
                    }
                }
                if has_skeleton != 0 {
                    let nodes = if has_nodes != 0 {
                        vec![Data::Struct(Fields::default()); 3]
                    } else {
                        vec![]
                    };
                    props::set_field(
                        &mut f,
                        "m_Avatar.m_Human.data.m_Skeleton.data.m_Node",
                        Data::Array(nodes),
                    );
                }
                // Collider count is not read by the original condition.
                props::set_field(
                    &mut f,
                    "m_Avatar.m_Human.data.m_ColliderArray",
                    Data::Array(Vec::new()),
                );
                props::set_field(
                    &mut f,
                    "m_Avatar.m_Human.data.m_ColliderIndex",
                    Data::Array(indices),
                );
            }
            let object = vm.new_object(&avatar)?;
            crate::native::bind::material::new_asset(
                &e,
                &mut vm,
                object,
                90,
                "Collider fixture",
                f,
            )?;
            assets.insert(key, object);
            object
        };
        let actual = vm.invoke_static(
            module,
            HT,
            "HasCollider",
            &[Value::Object(object), Value::I32(bone)],
        )?;
        assert_eq!(actual, Some(Value::I32(expected)), "{line}");
        cases += 1;
    }
    assert_eq!(cases, 880);
    Ok(())
}

#[test]
#[ignore = "installed Mono UnityEngine.AnimationModule and dependencies"]
fn installed_humanoid_index_and_handle_layout() -> anyhow::Result<()> {
    use crate::{managed::{Fields, Value as Data}, native::{bind, session}};
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["mscorlib", "netstandard", "UnityEngine.SharedInternalsModule",
                 "UnityEngine.ManagedKernelModule", "UnityEngine.ScriptingModule", "UnityEngine.CoreModule"] {
        let dll = dir.join(format!("{name}.dll"));
        if dll.is_file() {
            vm.load_assembly(&fs::read(dll)?)?;
        }
    }
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.AnimationModule.dll"))?)?;
    let target = match env::var("UNITY_FRAMEWORK_TARGET")?.as_str() {
        "win64" => 19,
        "linux64" => 24,
        other => anyhow::bail!("unexpected target {other}"),
    };
    let e = session::empty_engine_for_target(&env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64], Some(target));
    bind::install(&mut vm, &e);
    let has_internal = vm.find_method(asm, HT, "Internal_GetBoneIndexFromMono", 1).is_ok();
    for (external, native) in [(8, 8), (54, 9), (9, 10), (53, 54)] {
        assert_eq!(vm.invoke_static(asm, HT, "GetBoneIndexFromMono", &[Value::I32(external)])?, Some(Value::I32(native)));
    }
    if has_internal {
        for invalid in [-1, 55] {
            let err = vm.invoke_static(asm, HT, "GetBoneIndexFromMono", &[Value::I32(invalid)]).unwrap_err();
            assert!(err.to_string().contains("ArgumentOutOfRangeException"), "{err}");
        }
    }
    if vm.find_method(asm, HT, "Internal_HasCollider", 2).is_ok() {
        let ty = vm.find_type(asm, "UnityEngine.Avatar")?;
        let avatar = vm.new_object(&ty)?;
        let mut fields = Fields::default();
        props::set_field(&mut fields, "m_Avatar.m_Human.data.m_Skeleton.data.m_Node",
                         Data::Array(vec![Data::Struct(Fields::default())]));
        let mut indices = vec![Data::Int(-1); 25];
        indices[9] = Data::Int(0);
        props::set_field(&mut fields, "m_Avatar.m_Human.data.m_ColliderIndex", Data::Array(indices));
        bind::material::new_asset(&e, &mut vm, avatar, 90, "Avatar", fields)?;
        for (bone, expected) in [(54, 1), (9, 0), (24, 0)] {
            let result = vm.invoke_static(asm, HT, "HasCollider", &[Value::Object(avatar), Value::I32(bone)])?;
            assert_eq!(result, Some(Value::I32(expected)));
        }
        return Ok(());
    }
    let name = ["UnityEngine.Experimental.Animations.MuscleHandle", "UnityEngine.Animations.MuscleHandle"]
        .into_iter().find(|name| vm.find_method(asm, name, "get_muscleHandleCount", 0).is_ok()).unwrap();
    let ty = vm.find_type(asm, name)?;
    let count = vm.invoke_static(asm, name, "get_muscleHandleCount", &[])?.unwrap().as_i32()?;
    assert_eq!(count, 95);
    assert_eq!(vm.invoke_static(asm, HT, "get_MuscleCount", &[])?, Some(Value::I32(count)));
    let zero = vm.default_value(&ty)?;
    let array = Value::Object(vm.new_array(ty, vec![zero; count as usize])?);
    vm.invoke_static(asm, name, "GetMuscleHandles", std::slice::from_ref(&array))?;
    let mut handles = vm.array_values(&array)?.into_iter();
    for (part, size) in [9, 12, 8, 8, 9, 9, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4].into_iter().enumerate() {
        for dof in 0..size {
            let handle = handles.next().unwrap();
            let get = |field| bind::extras::get_field(&vm, &handle, field)?.as_i32();
            assert_eq!(get("<humanPartDof>k__BackingField")?, part as i32);
            assert_eq!(get("<dof>k__BackingField")?, dof);
        }
    }
    assert!(handles.next().is_none());
    Ok(())
}
