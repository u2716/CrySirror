// SPDX-License-Identifier: MPL-2.0
//! LocalKeyword.m_Index belongs to the ComputeShader, not to a kernel or
//! to the subset currently enabled. Keep the selected platform's declaration
//! order across kernels. The same keyword may be used by multiple kernels.
use super::*;
use crate::managed::{Fields, Value as Field};
use crate::native::bind::{compute::kernel, props};

#[derive(Default)]
struct Declarations {
    names: Vec<String>,
    global: std::collections::HashSet<String>,
    dynamic: std::collections::HashSet<String>,
}

fn declarations(asset: &Fields) -> Declarations {
    let mut result = Declarations::default();
    let Some(platform) = kernel::platform(asset) else {
        return result;
    };
    let kernels = platform
        .array("kernels")
        .or_else(|| platform.array("m_Kernels"));
    let mut seen = std::collections::HashSet::new();
    for entry in kernels.unwrap_or_default() {
        let Field::Struct(f) = entry else { continue };
        for key in [
            "validKeywords",
            "globalKeywords",
            "localKeywords",
            "dynamicKeywords",
        ] {
            for value in f.array(key).unwrap_or_default() {
                let Field::String(name) = value else { continue };
                if name.is_empty() {
                    continue;
                }
                if seen.insert(name.as_str()) {
                    result.names.push(name.clone());
                }
                match key {
                    "globalKeywords" | "validKeywords" => {
                        result.global.insert(name.clone());
                    }
                    "dynamicKeywords" => {
                        result.dynamic.insert(name.clone());
                    }
                    _ => {}
                }
            }
        }
    }
    result
}

pub(super) fn declared(e: &Engine, shader: i32) -> R<Vec<String>> {
    props::with_fields(e, shader, |asset, _| declarations(asset).names)
}

pub(super) fn flag(
    e: &Engine,
    vm: &mut Runtime,
    keyword: &Value,
    dynamic: bool,
) -> R<Option<bool>> {
    let v = deref(vm, keyword)?;
    let space = member(vm, &v, "m_SpaceInfo")?;
    let id = space_id(vm, &space)?;
    if id == 0 || e.world()?.obj(id)?.class != 72 {
        return Ok(None);
    }
    let index = member(vm, &v, "m_Index")?.as_i32()? as usize;
    props::with_fields(e, id, |asset, _| {
        let d = declarations(asset);
        let allowed = if dynamic { &d.dynamic } else { &d.global };
        Some(
            d.names
                .get(index)
                .is_some_and(|name| allowed.contains(name)),
        )
    })
}

pub(in crate::native::bind) fn resolve(
    e: &Engine,
    vm: &mut Runtime,
    shader: i32,
    keyword: &Value,
) -> R<Option<String>> {
    resolve_in(vm, shader, &declared(e, shader)?, keyword)
}

pub(super) fn resolve_in(
    vm: &mut Runtime,
    shader: i32,
    all: &[String],
    keyword: &Value,
) -> R<Option<String>> {
    let v = deref(vm, keyword)?;
    let space = member(vm, &v, "m_SpaceInfo")?;
    if space_id(vm, &space)? != shader {
        return Ok(None);
    }
    let index = member(vm, &v, "m_Index")?.as_i32()? as usize;
    let name = member(vm, &v, "m_Name")?;
    if name.is_null() {
        return Ok(None);
    }
    let name = text(vm, &name)?;
    Ok((all.get(index) == Some(&name)).then_some(name))
}

#[test]
fn spaces_union_kernel_declarations_without_merging_platforms() {
    let make = |pairs: Vec<(&str, &[&str])>| {
        Field::Struct(Fields(
            pairs
                .into_iter()
                .map(|(k, values)| {
                    (
                        k.to_owned(),
                        Field::Array(values.iter().map(|s| Field::String((*s).into())).collect()),
                    )
                })
                .collect(),
        ))
    };
    let platform = |target, kernels| {
        Field::Struct(Fields(vec![
            ("targetRenderer".into(), Field::Int(target)),
            ("kernels".into(), Field::Array(kernels)),
        ]))
    };
    let f = Fields(vec![(
        "variants".into(),
        Field::Array(vec![
            platform(11, vec![make(vec![("localKeywords", &["OTHER"])])]),
            platform(
                2,
                vec![
                    make(vec![
                        ("globalKeywords", &["A"]),
                        ("localKeywords", &["B", "C"]),
                    ]),
                    make(vec![
                        ("localKeywords", &["C", "D"]),
                        ("dynamicKeywords", &["C"]),
                    ]),
                ],
            ),
        ]),
    )]);
    let d = declarations(&f);
    assert_eq!(d.names, ["A", "B", "C", "D"]);
    assert!(d.global.contains("A") && !d.global.contains("B"));
    assert!(d.dynamic.contains("C") && !d.dynamic.contains("D"));
}

#[test]
#[ignore = "requires a CoreModule with LocalKeyword and CommandBuffer.SetComputeKeyword"]
fn original_keyword_commands_replay_the_same_variant_as_direct_setters() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use Value::{I32, Object};
    const LIST: &str = "UnityEngine.Rendering.CommandBuffer";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let core = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
    bind::install(&mut vm, &e);
    let variant = |name: &str, width| {
        Field::Struct(Fields(vec![
            ("first".into(), Field::String(name.into())),
            (
                "second".into(),
                Field::Struct(Fields(vec![(
                    "threadGroupSize".into(),
                    Field::Array(vec![Field::Int(width), Field::Int(1), Field::Int(1)]),
                )])),
            ),
        ]))
    };
    let kernel = Field::Struct(Fields(vec![
        (
            "localKeywords".into(),
            Field::Array(vec![Field::String("FAST".into())]),
        ),
        (
            "variantMap".into(),
            Field::Array(vec![variant("", 1), variant("FAST", 8)]),
        ),
    ]));
    let shader = vm.new_object(&vm.find_type(core, COMPUTE)?)?;
    let asset = Fields(vec![("kernels".into(), Field::Array(vec![kernel]))]);
    let id = material::new_asset(&e, &mut vm, shader, 72, "keywords", asset.clone())?;
    let other = vm.new_object(&vm.find_type(core, COMPUTE)?)?;
    let other_id = material::new_asset(&e, &mut vm, other, 72, "other", asset)?;
    let list = vm.new_object(&vm.find_type(core, LIST)?)?;
    let _list = vm.root(list)?;
    let ctor = vm.find_method(core, LIST, ".ctor", 0)?;
    vm.invoke(ctor, &[Object(list)])?;
    let fast = local(&e, &mut vm, id, "FAST", Some(0))?;
    let _name = vm.root(member(&vm, &fast, "m_Name")?.as_object()?)?;
    assert!(resolve(&e, &mut vm, other_id, &fast)?.is_none());
    assert_eq!(declared(&e, id)?, ["FAST"]);
    let get = vm.find_method(core, COMPUTE, "GetEnabledKeywords", 0)?;
    let enabled = |vm: &mut Runtime| -> anyhow::Result<_> {
        let array = vm.invoke(get.clone(), &[Object(shader)])?.unwrap();
        Ok(vm.array_values(&array)?)
    };
    let group_size = vm.find_method(core, COMPUTE, "GetKernelThreadGroupSizes", 4)?;
    let uint = vm.builtin("System.UInt32");
    let array = vm.new_array(uint, vec![I32(-1); 3])?;
    let _sizes = vm.root(array)?;
    let width = |vm: &mut Runtime| -> anyhow::Result<i32> {
        let output = |index| {
            Value::ByRef(crysirror_dotnet::clr::value::ManagedByRef::ArrayElement { array, index })
        };
        vm.invoke(
            group_size.clone(),
            &[Object(shader), I32(0), output(0), output(1), output(2)],
        )?;
        Ok(vm.array_values(&Object(array))?[0].as_i32()?)
    };
    let direct = vm.find_method(core, COMPUTE, "SetLocalKeyword", 2)?;
    let clear = vm.find_method(core, LIST, "Clear", 0)?;
    for (method, on) in [
        ("EnableComputeKeyword", true),
        ("DisableComputeKeyword", false),
        ("SetComputeKeyword", true),
        ("SetComputeKeyword", false),
    ] {
        vm.invoke(clear.clone(), &[Object(list)])?;
        let mut args = vec![Object(list), Object(shader), fast.clone()];
        if method == "SetComputeKeyword" {
            args.push(I32(i32::from(on)));
        }
        let record = vm.find_method(core, LIST, method, args.len() - 1)?;
        vm.invoke(record, &args)?;
        assert_eq!(enabled(&mut vm)?.is_empty(), on);
        for _ in 0..2 {
            bind::commandbuffer::execute(&e, &mut vm, &Object(list))?;
            assert_eq!(enabled(&mut vm)?.len(), usize::from(on));
            assert_eq!(width(&mut vm)?, if on { 8 } else { 1 });
            vm.invoke(
                direct.clone(),
                &[Object(shader), fast.clone(), I32(i32::from(!on))],
            )?;
            assert_eq!(width(&mut vm)?, if on { 1 } else { 8 });
        }
        vm.invoke(
            direct.clone(),
            &[Object(shader), fast.clone(), I32(i32::from(on))],
        )?;
        assert_eq!(declared(&e, id)?, ["FAST"]);
    }
    Ok(())
}
