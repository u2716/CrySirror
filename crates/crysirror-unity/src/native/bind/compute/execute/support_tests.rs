// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};

fn code(body: &[u32]) -> M {
    let size = body.len() as u32 * 4;
    let code = [
        u32::from_le_bytes(*b"DXBC"),
        0,
        0,
        0,
        0,
        1,
        44 + size,
        1,
        36,
        u32::from_le_bytes(*b"SHEX"),
        size,
    ]
    .into_iter()
    .chain(body.iter().copied())
    .flat_map(u32::to_le_bytes)
    .collect();
    M::Bytes(code)
}

fn variant(key: &str, width: u32) -> M {
    // cs_5_0 with a declared group and RET. Oversized groups are well
    // formed DXBC but exceed SM5. No dispatch dimensions or bindings needed.
    let body = [0x50050, 7, 4 << 24 | 155, width, 1, 1, 1 << 24 | 62];
    M::Struct(Fields(vec![
        ("first".into(), M::String(key.into())),
        (
            "second".into(),
            M::Struct(Fields(vec![
                ("code".into(), code(&body)),
                (
                    "threadGroupSize".into(),
                    M::Array(vec![M::Int(width.into()), M::Int(1), M::Int(1)]),
                ),
            ])),
        ),
    ]))
}

#[test]
fn kernel_support_distinguishes_ms_plane_from_ms_array_before_binding() {
    // SamplePos on t3, no sampler. A declaration's sample count is independent
    // of the Unity TextureDimension and does not supply a runtime binding.
    for (dim, unity) in [(4u32, 2i64), (9, 5)] {
        for count in [0u32, 1, 4] {
            #[rustfmt::skip]
            let mut body = [
                0x50050, 0,
                4 << 24 | count << 16 | dim << 11 | 88, 0x107002, 3, 0x5555,
                2 << 24 | 104, 1,
                4 << 24 | 155, 1, 1, 1,
                7 << 24 | 110, 0x1000f2, 0, 0x107e46, 3, 0x4001, 0,
                1 << 24 | 62,
            ];
            body[1] = body.len() as u32;
            for dimension in [2, 5] {
                let input = M::Struct(Fields(vec![
                    ("name".into(), M::String("Source".into())),
                    ("bindPoint".into(), M::Int(3)),
                    ("texDimension".into(), M::Int(dimension)),
                ]));
                let kernel = M::Struct(Fields(vec![
                    ("code".into(), code(&body)),
                    ("textures".into(), M::Array(vec![input])),
                ]));
                let fields = Fields(vec![("kernels".into(), M::Array(vec![kernel]))]);
                let result = load(&fields, 0, &[], &[]);
                assert_eq!(result.is_ok(), dimension == unity, "{dim} {count} {dimension}");
                if let Ok(k) = result {
                    cs::validate_kernel(&k.program).unwrap();
                }
            }
        }
    }
}

#[test]
#[ignore = "requires original Managed CoreModule"]
fn installed_compute_support_tracks_active_variant_before_binding() -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version, [32, 32], Some(24));
    bind::install(&mut vm, &e);
    let ty = vm.find_type(asm, CS)?;
    let obj = vm.new_object(&ty)?;
    let keywords = |name: &str| M::Array(vec![M::String(name.into())]);
    let kernel = M::Struct(Fields(vec![
        ("name".into(), M::String("Test".into())),
        ("localKeywords".into(), keywords("WIDE")),
        ("globalKeywords".into(), keywords("OTHER")),
        (
            "variantMap".into(),
            M::Array(vec![
                variant("", 8),
                variant("WIDE", 1025),
                variant("OTHER", 64),
            ]),
        ),
    ]));
    let id = bind::material::new_asset(
        &e,
        &mut vm,
        obj,
        72,
        "variant probe",
        Fields(vec![("kernels".into(), M::Array(vec![kernel]))]),
    )?;
    let check = vm.find_method(asm, CS, "IsSupported", 1)?;
    let query = |vm: &mut Runtime, index| -> anyhow::Result<bool> {
        match vm.invoke(check.clone(), &[Value::Object(obj), Value::I32(index)])? {
            Some(Value::I32(x)) => Ok(x != 0),
            value => anyhow::bail!("unexpected kernel result {value:?}"),
        }
    };
    assert!(query(&mut vm, 0)?);
    assert!(!query(&mut vm, 1)?);
    assert!(!query(&mut vm, -1)?);
    bind::shader_keywords::set_compute(&e, id, "WIDE".into(), true)?;
    assert!(!query(&mut vm, 0)?);
    e.gfx()?.global_keywords.push("OTHER".into());
    assert!(!query(&mut vm, 0)?);
    bind::shader_keywords::set_compute(&e, id, "WIDE".into(), false)?;
    assert!(query(&mut vm, 0)?);
    e.gfx()?.global_keywords.clear();
    assert!(query(&mut vm, 0)?);
    for (n, (fields, expected)) in super::comparison_tests::support_cases().into_iter().enumerate() {
        let shader = vm.new_object(&ty)?;
        bind::material::new_asset(&e, &mut vm, shader, 72, "binding probe", fields)?;
        let result = vm.invoke(check.clone(), &[Value::Object(shader), Value::I32(0)])?;
        assert!(matches!(result, Some(Value::I32(x)) if (x != 0) == expected), "resource table {n}");
    }
    Ok(())
}
