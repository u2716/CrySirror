// SPDX-License-Identifier: MPL-2.0
use super::super::{LP, SH, auto, parse, props, query};
use super::{Field, Row, TypeHandle};
use crate::{
    managed::Fields,
    native::{bind, session::empty_engine_for_target},
};
use anyhow::Context;
use crysirror_dotnet::clr::{Runtime, Value, value::ManagedByRef};
use glam::Vec3;

// Two disjoint unit tetrahedra. A walk from cell zero cannot reach the
// second, so querying the latter exercises the input as well as the output
// cell index. Encode a complete class 258 asset, including staticvectors.
fn baked(version: &str) -> anyhow::Result<Fields> {
    let (_, tree) = crate::layouts::for_classes(version, |id| id == 258)
        .into_iter()
        .next()
        .context("LightProbes layout")?;
    let mut bytes = Vec::new();
    let ints = |b: &mut Vec<u8>, a: &[i32]| b.extend(a.iter().flat_map(|i| i.to_le_bytes()));
    let floats = |b: &mut Vec<u8>, a: &[f32]| b.extend(a.iter().flat_map(|v| v.to_le_bytes()));
    ints(&mut bytes, &[0, 2]); // empty name, two cells
    for i in [0, 4] {
        ints(&mut bytes, &[i, i + 1, i + 2, i + 3, -1, -1, -1, -1]);
        floats(
            &mut bytes,
            &[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.],
        );
    }
    ints(&mut bytes, &[0, 0, 8]); // no hull rays or sets, eight positions
    for x in [0., 10.] {
        for p in [Vec3::X, Vec3::Y, Vec3::Z, Vec3::ZERO] {
            floats(&mut bytes, &(Vec3::X * x + p).to_array());
        }
    }
    ints(&mut bytes, &[0, 8]); // empty set index map, eight SH rows
    for i in 0..8 {
        floats(&mut bytes, &[i as f32; 27]);
    }
    ints(&mut bytes, &[8]);
    for i in 0..8 {
        ints(&mut bytes, &[4, 17, 9, -1, -1, 4]);
        floats(
            &mut bytes,
            &[(i % 4) as f32 * 0.25, (i / 4) as f32 * 0.5, 1., 1.],
        );
        ints(&mut bytes, &[4]);
        bytes.extend([2, 0, 255, 255]);
    }
    tree.decode(&bytes)
}

#[test]
fn compact_baked_occlusion_survives_native_and_script_rows() -> anyhow::Result<()> {
    for version in ["2017.4.24f1", "2018.2.21f1", "2018.3.10f1", "2019.4.9f1"] {
        let mut fields = baked(version)?;
        let probes = parse(&fields);
        assert_eq!(
            probes.occlusion[5],
            [(0.25, 2), (0.5, 0), (1., -1), (1., -1)]
        );
        let rows = fields.array("m_BakedLightOcclusion").unwrap();
        let mut script = Vec::new();
        for row in rows {
            let native = Row::Occlusion.encode(row, 36)?;
            assert_eq!(&native[32..], &[2, 0, 255, 255]);
            assert_eq!(&native[0..4], &17_i32.to_ne_bytes());
            let expanded = Row::Occlusion.decode(&native);
            assert_eq!(Row::Occlusion.encode(&expanded, 36)?, native);
            script.push(expanded);
        }
        let Field::Struct(mut short) = rows[0].clone() else {
            unreachable!()
        };
        props::set_field(&mut short, "m_OcclusionMaskChannel", Field::Bytes(vec![2]));
        assert!(Row::Occlusion.encode(&Field::Struct(short), 36).is_err());
        props::set_field(&mut fields, "m_BakedLightOcclusion", Field::Array(script));
        assert_eq!(parse(&fields).occlusion, probes.occlusion, "{version}");
    }
    Ok(())
}

#[test]
fn query_samples_the_located_cell_and_preserves_unused_channels() -> anyhow::Result<()> {
    let e = empty_engine_for_target("2019.4.9f1", [64, 64], Some(19));
    let pr = parse(&baked("2019.4.9f1")?);
    let p = Vec3::new(10.25, 0.25, 0.25);
    assert_eq!(
        query(&e, &pr, p, 1)?,
        (1, ([5.5; 27], [0.5, 1., 0.375, 1.]))
    );
    assert_eq!(query(&e, &pr, p, 0)?, (-1, ([0.; 27], [1.; 4])));
    for hint in [-1, i32::MAX] {
        assert_eq!(
            query(&e, &pr, Vec3::Y, hint)?,
            (0, ([1.; 27], [0., 1., 0.25, 1.]))
        );
    }
    Ok(())
}

#[test]
#[ignore = "UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION with LightProbesQuery"]
fn installed_probe_query_single_and_batch_use_the_supplied_cell() -> anyhow::Result<()> {
    const QUERY: &str = "UnityEngine.LightProbesQuery";
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = empty_engine_for_target(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64], Some(24));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Query", "Query.unity", 0);
    e.world()?.active_scene = scene;
    // The fixture is decoded using a known serialized layout. This test
    // exercises the newer managed signatures against those asset fields.
    let obj = vm.new_object(&vm.find_type(asm, LP)?)?;
    let id = bind::material::new_asset(&e, &mut vm, obj, 258, "Cells", baked("2019.4.9f1")?)?;
    auto::store(
        &e,
        "UnityEngine.LightmapSettings",
        None,
        "m_LightProbes",
        Field::PPtr(crate::PPtr {
            file_id: props::INSTANCE_FILE,
            path_id: i64::from(id),
        }),
    )?;
    let single = vm.find_method(
        asm,
        QUERY,
        "CalculateInterpolatedLightAndOcclusionProbe_Injected",
        5,
    )?;
    let wrapper = vm.find_method(asm, QUERY, "CalculateInterpolatedLightAndOcclusionProbe", 5)?;
    // MethodDef row numbers vary by module. Verify the wrapper and the
    // distinct extern body, then compare their actual writes below.
    assert_ne!(wrapper.token, single.token);
    assert!(vm.assembly(asm)?.method(single.token)?.body.is_none());
    assert!(vm.assembly(asm)?.method(wrapper.token)?.body.is_some());
    let batch = vm.find_method(
        asm,
        QUERY,
        "CalculateInterpolatedLightAndOcclusionProbes",
        6,
    )?;
    let create = vm.find_method(asm, QUERY, "Create", 0)?;
    let ctx = vm.invoke(create, &[])?.context("probe query context")?;
    let byref = |vm: &mut Runtime, ty: TypeHandle, value: Value| -> anyhow::Result<Value> {
        let array = vm.new_array(ty, vec![value])?;
        Ok(Value::ByRef(ManagedByRef::ArrayElement { array, index: 0 }))
    };
    let cell = byref(&mut vm, TypeHandle::builtin(8), Value::I32(1))?;
    let mut vector = |ty: &str, row: &[f32]| -> anyhow::Result<Value> {
        let value = e.layouts.make(&mut vm, ty, row)?;
        let ty = vm.find_type(asm, ty)?;
        byref(&mut vm, ty, value)
    };
    let p = vector("UnityEngine.Vector3", &[10.25, 0.25, 0.25])?;
    let sh = vector(SH, &[-1.; 27])?;
    let mask = vector("UnityEngine.Vector4", &[-1.; 4])?;
    vm.invoke(
        single,
        &[ctx.clone(), p, cell.clone(), sh.clone(), mask.clone()],
    )?;
    assert_eq!(crate::native::math::deref(&mut vm, &cell)?, Value::I32(1));
    assert_eq!(e.layouts.read(&mut vm, SH, &sh)?, [5.5; 27]);
    assert_eq!(
        e.layouts.read(&mut vm, "UnityEngine.Vector4", &mask)?,
        [0.5, 1., 0.375, 1.]
    );

    // The managed wrapper takes its position by value. Reuse the same
    // output locations at another point to rule out stale icall results.
    let point = e
        .layouts
        .make(&mut vm, "UnityEngine.Vector3", &[11., 0., 0.])?;
    vm.invoke(
        wrapper,
        &[ctx.clone(), point, cell.clone(), sh.clone(), mask.clone()],
    )?;
    assert_eq!(crate::native::math::deref(&vm, &cell)?, Value::I32(1));
    assert_eq!(e.layouts.read(&mut vm, SH, &sh)?, [4.; 27]);
    assert_eq!(
        e.layouts.read(&mut vm, "UnityEngine.Vector4", &mask)?,
        [0.5, 1., 0., 1.]
    );

    let base = vm.allocate_domain_storage(280, 8)?;
    let ptr = |offset: usize| Value::NativeInt((base + offset) as isize);
    let bytes = |a: &[f32]| a.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
    vm.write_native(base, &bytes(&[10.25, 0.25, 0.25, 0., 1., 0.]))?;
    vm.write_native(
        base + 24,
        &[1_i32.to_le_bytes(), (-1_i32).to_le_bytes()].concat(),
    )?;
    vm.invoke(
        batch,
        &[
            ctx.clone(),
            ptr(0),
            ptr(24),
            ptr(32),
            ptr(248),
            Value::I32(2),
        ],
    )?;
    assert_eq!(
        vm.read_native(base + 24, 8)?,
        [1_i32.to_le_bytes(), 0_i32.to_le_bytes()].concat()
    );
    assert_eq!(vm.read_native(base + 32, 108)?, bytes(&[5.5; 27]));
    assert_eq!(vm.read_native(base + 140, 108)?, bytes(&[1.; 27]));
    assert_eq!(
        vm.read_native(base + 248, 32)?,
        bytes(&[0.5, 1., 0.375, 1., 0., 1., 0.25, 1.])
    );
    vm.release_domain_storage(base)?;
    let destroy = vm.find_method(asm, QUERY, "Destroy", 1)?;
    vm.invoke(destroy, &[ctx])?;
    Ok(())
}
