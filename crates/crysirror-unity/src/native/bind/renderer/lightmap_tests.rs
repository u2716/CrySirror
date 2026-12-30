// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use anyhow::Context;

#[test]
fn static_batch_uvs_are_not_transformed_twice() {
    let e = session::empty_engine("2018.1.9f2", [64, 64]);
    let vm = Runtime::with_game_config(Default::default());
    let atlas = [0.25, 0.125, 0.375, 0.75];
    let dynamic = [0.5, 0.25, 0.125, 0.625];
    let mut f = Fields(vec![
        (SLOTS[0].1.into(), Field::Floats(atlas.to_vec())),
        (SLOTS[1].1.into(), Field::Floats(dynamic.to_vec())),
    ]);
    assert_eq!(baked_atlas_st(&e, &vm, &f), atlas);
    for (field, value) in [
        (
            "m_SubsetIndices",
            Field::Array(vec![Field::Int(2), Field::Int(3)]),
        ),
        (
            "m_StaticBatchInfo",
            Field::Struct(Fields(vec![
                ("firstSubMesh".into(), Field::Int(5)),
                ("subMeshCount".into(), Field::Int(1)),
            ])),
        ),
    ] {
        props::set_field(&mut f, field, value);
        assert_eq!(baked_atlas_st(&e, &vm, &f), IDENTITY_ST);
        assert_eq!(st_field(&f, slot(&Value::I32(0)).unwrap().1), atlas);
        assert_eq!(st_field(&f, slot(&Value::I32(1)).unwrap().1), dynamic);
    }
    props::set_field(&mut f, "m_StaticBatchInfo.subMeshCount", Field::Int(0));
    assert_eq!(baked_atlas_st(&e, &vm, &f), atlas);
    assert!(slot(&Value::I32(-1)).is_err());
    assert!(slot(&Value::I32(2)).is_err());
}

#[test]
#[ignore = "requires original UnityEngine or CoreModule with baked and realtime lightmaps"]
fn original_renderer_lightmap_properties_use_distinct_serialized_slots() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "mscorlib.dll",
        "netstandard.dll",
        "UnityEngine.ScriptingModule.dll",
    ] {
        if dir.join(name).is_file() {
            vm.load_assembly(&std::fs::read(dir.join(name))?)?;
        }
    }
    let module = ["UnityEngine.CoreModule.dll", "UnityEngine.dll"]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|p| p.is_file())
        .context("Unity framework")?;
    let asm = vm.load_assembly(&std::fs::read(module)?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Atlas", "Atlas.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Receiver", false)?;
    let ty = vm.find_type(asm, "UnityEngine.MeshRenderer")?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let receiver = e.world()?.wrapper(id)?;
    let call = |vm: &mut Runtime, name: &str, args: &[Value]| -> anyhow::Result<Option<Value>> {
        let method = vm.find_method(asm, OWNER, name, args.len())?;
        let mut argv = vec![receiver.clone()];
        argv.extend_from_slice(args);
        Ok(vm.invoke(method, &argv)?)
    };
    let dynamic = vm
        .find_method(asm, OWNER, "set_realtimeLightmapIndex", 1)
        .is_ok();
    if dynamic {
        call(&mut vm, "set_realtimeLightmapIndex", &[Value::I32(17)])?;
    } else {
        props::update_fields(&e, id, |f| props::set_field(f, SLOTS[1].0, Field::Int(17)))?;
    }
    for (written, read, raw) in [
        (3, 3, 3),
        (65534, 65534, 65534),
        (-1, -1, 65535),
        (65536, -1, 65535),
    ] {
        call(&mut vm, "set_lightmapIndex", &[Value::I32(written)])?;
        assert_eq!(
            call(&mut vm, "get_lightmapIndex", &[])?,
            Some(Value::I32(read))
        );
        assert_eq!(
            props::with_fields(&e, id, |f, _| f.int(SLOTS[0].0))?,
            Some(raw)
        );
        assert_eq!(
            call(&mut vm, "get_realtimeLightmapIndex", &[])?,
            Some(Value::I32(17))
        );
    }
    let rows = [
        ("lightmapScaleOffset", [0.25, 0.5, 0.125, 0.25]),
        ("realtimeLightmapScaleOffset", [0.75, 0.125, 0.25, 0.375]),
    ];
    for (name, st) in rows {
        let v = e.layouts.make(&mut vm, VECTOR, &st)?;
        call(&mut vm, &format!("set_{name}"), &[v])?;
    }
    for (i, (name, st)) in rows.into_iter().enumerate() {
        let v = call(&mut vm, &format!("get_{name}"), &[])?.context("Vector4")?;
        assert_eq!(e.layouts.vec4(&mut vm, &v)?.to_array(), st);
        assert_eq!(
            props::with_fields(&e, id, |f, _| st_field(f, SLOTS[i].1))?,
            st
        );
    }
    Ok(())
}
