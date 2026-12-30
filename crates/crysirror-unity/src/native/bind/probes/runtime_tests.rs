// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    managed::{Fields, Value as Field},
    native::{bind, session},
};

#[test]
fn texture_uses_the_active_mode_without_searching_other_slots() -> anyhow::Result<()> {
    let mut f = Fields::default();
    for (name, path_id) in [
        ("m_BakedTexture", 44),
        ("m_CustomBakedTexture", 71),
        ("m_RealtimeTexture", 32),
    ] {
        props::set_field(
            &mut f,
            name,
            Field::PPtr(crate::PPtr {
                file_id: 0,
                path_id,
            }),
        );
    }
    for (mode, expected) in [(0, 44), (1, 32), (2, 71)] {
        assert_eq!(f.pptr(texture_slot(mode)?).unwrap().path_id, expected);
    }
    props::set_field(
        &mut f,
        "m_RealtimeTexture",
        Field::PPtr(crate::PPtr::default()),
    );
    assert!(f.pptr(texture_slot(1)?).unwrap().is_null());
    assert!(texture_slot(-1).is_err());
    Ok(())
}

#[test]
#[ignore = "requires a CoreModule with BuiltinRuntimeReflectionSystem"]
fn installed_builtin_update_schedules_only_enabled_every_frame_probes() -> anyhow::Result<()> {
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
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Probe", "Probe.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Probe", false)?;
    let ty = vm.find_type(asm, OWNER)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let probe = e.world()?.wrapper(id)?;
    let cube = vm.find_type(asm, "UnityEngine.Cubemap")?;
    let tex = vm.new_object(&cube)?;
    bind::material::new_asset(&e, &mut vm, tex, 89, "Cube", Fields::default())?;
    props::set_object(&e, id, "m_CustomBakedTexture", &Value::Object(tex))?;
    let get = vm.find_method(asm, OWNER, "get_texture", 0)?;
    let update = vm.find_method(asm, SYSTEM, "BuiltinUpdate", 0)?;
    let done = vm.find_method(asm, OWNER, "IsFinishedRendering", 1)?;
    for (mode, refresh, enabled, expected) in [
        (2, 1, true, false),
        (1, 2, true, false),
        (1, 1, false, false),
        (1, 1, true, true),
    ] {
        props::update_fields(&e, id, |f| {
            props::set_field(f, "m_Mode", Field::Int(mode));
            props::set_field(f, "m_RefreshMode", Field::Int(refresh));
        })?;
        if let Kind::Component(c) = &mut e.world()?.obj_mut(id)?.kind {
            c.enabled = enabled;
        }
        assert_eq!(
            vm.invoke(get.clone(), std::slice::from_ref(&probe))?,
            Some(if mode == 2 {
                Value::Object(tex)
            } else {
                Value::Null
            })
        );
        assert_eq!(
            vm.invoke(update.clone(), &[])?,
            Some(Value::I32(i32::from(expected)))
        );
        assert_eq!(
            e.probes.lock().unwrap().requests.contains_key(&id),
            expected
        );
    }
    let ticket = vm
        .invoke(
            vm.find_method(asm, OWNER, "RenderProbe", 0)?,
            std::slice::from_ref(&probe),
        )?
        .unwrap();
    assert_eq!(ticket.as_i32()?, e.probes.lock().unwrap().requests[&id]);
    assert_eq!(vm.invoke(done, &[probe, ticket])?, Some(Value::I32(0)));
    Ok(())
}

#[test]
#[ignore = "requires an original CoreModule with ReflectionProbe"]
fn automatic_publication_tracks_activations_and_keeps_explicit_tickets() -> anyhow::Result<()> {
    use crysirror_core::{
        Error, Result as HostResult, path::VfsPath, service::FileSystem, state::Command,
    };
    #[derive(Default)]
    struct Events(Vec<serde_json::Value>);
    impl FileSystem for Events {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> HostResult<Vec<u8>> {
            Err(Error::NotFound)
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> HostResult<()> {
            Err(Error::ReadOnly)
        }
    }
    impl HostServices for Events {
        fn now_ms(&self) -> u64 {
            0
        }
        fn submit(&mut self, _: ClientId, _: &[Command]) -> HostResult<()> {
            unreachable!()
        }
        fn submit_engine(&mut self, _: ClientId, schema: u32, data: &[u8]) -> HostResult<()> {
            assert_eq!(schema, 1);
            let batch: serde_json::Value = serde_json::from_slice(data).unwrap();
            self.0
                .extend(batch["world"].as_array().unwrap().iter().cloned());
            Ok(())
        }
    }
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Probe", "", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Probe", false)?;
    let ty = vm.find_type(asm, OWNER)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let probe = e.world()?.wrapper(id)?;
    props::update_fields(&e, id, |f| {
        props::set_field(f, "m_Mode", Field::Int(1));
        props::set_field(f, "m_RefreshMode", Field::Int(0));
        props::set_field(f, "m_BoxOffset", Field::Floats(vec![2., -3., 1.]));
        props::set_field(f, "m_BoxSize", Field::Floats(vec![4., 8., 16.]));
        props::set_field(f, "m_IntensityMultiplier", Field::Float(3.5));
    })?;
    let mut events = Events::default();
    let client = ClientId(1);
    present(&e, &mut events, client)?;
    present(&e, &mut events, client)?;
    assert_eq!(events.0.len(), 1);
    let entity = &events.0[0]["entity"];
    assert_eq!(entity["transform"]["translation"], json!([-2., -3., 1.]));
    assert_eq!(entity["reflection_probe"]["extent"], json!([2., 4., 8.]));
    assert_eq!(entity["reflection_probe"]["intensity"], 3.5);
    let set_enabled = |enabled| -> anyhow::Result<()> {
        if let Kind::Component(c) = &mut e.world()?.obj_mut(id)?.kind {
            c.enabled = enabled;
        }
        Ok(())
    };
    set_enabled(false)?;
    present(&e, &mut events, client)?;
    assert_eq!(events.0[1]["op"], "despawn");
    set_enabled(true)?;
    present(&e, &mut events, client)?;
    assert_eq!(events.0[2]["op"], "spawn");
    let revision = events.0[2]["entity"]["reflection_probe"]["revision"]
        .as_i64()
        .unwrap();
    assert!(
        revision
            > events.0[0]["entity"]["reflection_probe"]["revision"]
                .as_i64()
                .unwrap()
    );
    props::update_fields(&e, id, |f| props::set_field(f, "m_Mode", Field::Int(0)))?;
    let method = vm.find_method(asm, OWNER, "RenderProbe", 0)?;
    let ticket = vm.invoke(method, std::slice::from_ref(&probe))?.unwrap();
    present(&e, &mut events, client)?;
    let done = vm.find_method(asm, OWNER, "IsFinishedRendering", 1)?;
    assert_eq!(vm.invoke(done, &[probe, ticket])?, Some(Value::I32(1)));
    Ok(())
}
