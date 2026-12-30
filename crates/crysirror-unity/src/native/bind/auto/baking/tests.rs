// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::managed::Value as Field;
use crate::native::bind::props;

fn light(ty: i64, mixed: i64, channel: i64, baked: bool) -> Fields {
    Fields(vec![
        ("m_Lightmapping".into(), Field::Int(1)),
        ("m_BakingOutput".into(), Field::Struct(Fields(vec![
            ("probeOcclusionLightIndex".into(), Field::Int(7)),
            ("occlusionMaskChannel".into(), Field::Int(channel)),
            ("lightmapBakeMode".into(), Field::Struct(Fields(vec![
                ("lightmapBakeType".into(), Field::Int(ty)),
                ("mixedLightingMode".into(), Field::Int(mixed)),
                ("extra".into(), Field::Int(99)),
            ]))),
            ("isBaked".into(), Field::Bool(baked)),
        ]))),
    ])
}

#[test]
fn light_baking_output_distinguishes_indirect_gi_mask_and_full_bake() {
    for channel in [-1, 0, 1, 2, 3, 4, 256] {
        let f = light(1, 2, channel, true);
        assert!(!fully_baked(&f));
        assert_eq!(shadowmask_channel(&f), match channel {
            0..=3 => Some(channel as usize),
            _ => None,
        });
    }
    for (ty, mixed, baked, full) in [
        (1, 0, true, false), (1, 1, true, false), (4, 2, false, false),
        (2, 2, false, false), (2, 2, true, true), (0, 2, true, false),
    ] {
        let f = light(ty, mixed, 3, baked);
        assert_eq!(fully_baked(&f), full);
        assert_eq!(shadowmask_channel(&f), None);
    }
    // The HDRP mask selector checks mode and channel, independently of
    // whether this instance has an isBaked contribution in a lightmap.
    assert_eq!(shadowmask_channel(&light(1, 2, 0, false)), Some(0));
}

#[test]
fn light_baking_output_older_masks_are_not_modern_bake_types() {
    let mut f = Fields::default();
    assert!(!fully_baked(&f));
    props::set_field(&mut f, "m_BakingOutput.lightmappingMask", Field::Int(2));
    props::set_field(&mut f, "m_BakingOutput.shadowMaskChannel", Field::Int(0));
    assert!(!fully_baked(&f));
    assert_eq!(shadowmask_channel(&f), None);
    props::set_field(&mut f, "m_Lightmapping", Field::Int(2));
    assert!(fully_baked(&f));
    assert_eq!(shadowmask_channel(&f), None);
}

#[test]
#[ignore = "requires UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION with Light.bakingOutput"]
fn installed_light_baking_output_nested_managed_roundtrip() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::{Runtime, Value};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    // An explicit Windows target would reject these Linux CoreModule
    // identities in generated_wrappers::bind. Older standalone reference
    // assemblies can exercise the instance wrappers without a target.
    let identity = (version.as_str(), vm.assembly(asm)?.module_version_id);
    let target = props::mono6::VERIFIED_LINUX_CORE_MVIDS.contains(&identity).then_some(24);
    let e = session::empty_engine_for_target(&version, [64, 64], target);
    bind::install(&mut vm, &e);
    if target == Some(24) {
        use crysirror_dotnet::clr::runtime::MethodKey;
        assert!(vm.has_exact_binding(&MethodKey::new(
            "UnityEngine.Light", "get_bakingOutput", &[], false,
        )));
        assert!(vm.has_exact_binding(&MethodKey::new(
            "UnityEngine.Light", "set_bakingOutput", &["UnityEngine.LightBakingOutput"], false,
        )));
    }
    let scene = e.world()?.new_scene("Lighting", "Lighting.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Key", false)?;
    let ty = vm.find_type(asm, "UnityEngine.Light")?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let wrapper = e.world()?.wrapper(id)?;
    let getter = vm.find_method(asm, "UnityEngine.Light", "get_bakingOutput", 0)?;
    let setter = vm.find_method(asm, "UnityEngine.Light", "set_bakingOutput", 1)?;
    props::update_fields(&e, id, |f| {
        for (key, value) in light(1, 2, 3, true).0 {
            props::set_field(f, &key, value);
        }
    })?;
    let read = |vm: &mut Runtime| -> anyhow::Result<_> {
        let Some(Value::Struct(s)) = vm.invoke(getter.clone(), std::slice::from_ref(&wrapper))?
        else { anyhow::bail!("Light.bakingOutput did not return a struct") };
        Ok(s)
    };
    let mut value = read(&mut vm)?;
    let fields = [
        ("probeOcclusionLightIndex", 7, -1),
        ("occlusionMaskChannel", 3, -1),
        ("lightmapBakeType", 1, 2),
        ("mixedLightingMode", 2, 0),
        ("isBaked", 1, 0),
    ];
    for (key, from, to) in fields {
        let v = value.fields.iter_mut().find_map(|(handle, v)| {
            (vm.assembly(handle.assembly).ok()?.field(handle.token).ok()?.name == key).then_some(v)
        }).unwrap_or_else(|| panic!("missing managed field {key}"));
        assert_eq!(v.as_i32()?, from, "{key}");
        *v = Value::I32(to);
    }
    vm.invoke(setter.clone(), &[wrapper.clone(), Value::Struct(value)])?;
    let stored = props::component_fields(&e, id)?.0;
    let mut expected = light(2, 0, -1, false);
    assert!(expected.set("m_BakingOutput.probeOcclusionLightIndex", Field::Int(-1)));
    assert_eq!(stored.fields("m_BakingOutput"), expected.fields("m_BakingOutput"));
    assert_eq!(stored.int("m_Lightmapping"), Some(1));
    assert!(!fully_baked(&stored));
    let value = read(&mut vm)?;
    for (key, _, to) in fields {
        let v = value.fields.iter().find_map(|(handle, v)| {
            (vm.assembly(handle.assembly).ok()?.field(handle.token).ok()?.name == key).then_some(v)
        }).unwrap_or_else(|| panic!("missing managed field {key}"));
        assert_eq!(v.as_i32()?, to, "{key}");
    }
    // A script-created light may have no serialized baking result yet.
    props::update_fields(&e, id, |f| f.0.retain(|(n, _)| n != "m_BakingOutput"))?;
    vm.invoke(setter, &[wrapper.clone(), Value::Struct(value)])?;
    let stored = props::component_fields(&e, id)?.0;
    let output = stored.fields("m_BakingOutput").unwrap();
    assert_eq!(output.int("occlusionMaskChannel"), Some(-1));
    assert_eq!(output.bool("isBaked"), Some(false));
    assert_eq!(output.fields("lightmapBakeMode").unwrap().int("lightmapBakeType"), Some(2));
    assert!(output.get("lightmapbaketype").is_none());
    Ok(())
}
