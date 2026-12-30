// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    PPtr, managed,
    native::{
        assets::Source,
        bind::{
            self,
            animation::{read_motion, update},
            core::{add_component, create_game_object},
        },
        lifecycle, session,
        world::Kind as ObjectKind,
    },
};
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    service::{HostServices, InputFrame},
    state::ClientId,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
fn fixture() -> Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os("UNITY_MONO_ANIMATOR_PARAM_FIXTURE")
            .context("exact Animator fixture root")?,
    ))
}
struct State(PathBuf);
impl State {
    fn new() -> Result<Self> {
        let p = std::env::temp_dir().canonicalize()?.join(format!(
            "crys-animator-test-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ));
        std::fs::create_dir(&p)?;
        Ok(Self(p))
    }
}
impl Drop for State {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires official Unity Mono original Animation/Core and an authored real controller"]
fn unity_mono_animator_param_public_player() -> Result<()> {
    let root = fixture()?;
    let state = State::new()?;
    let project = serde_json::from_value(serde_json::json!({
        "schema":2,"name":"unity-owned-animator","content_revision":"1","assets":"game","canvas":[640,480],
        "clients":[{"name":"game","adapter":"unity","game":"animator-parameters-fixture",
                    "config":{"data_dir":"Smoke_Data","backend":"mono","canvas":[640,480]}}]
    }))?;
    let mut reg = crysirror_runtime::AdapterRegistry::default();
    crate::player::register(&mut reg)?;
    let mut rt = crysirror_runtime::runtime::Runtime::with_asset_root(
        project,
        &root.join("1"),
        &state.0,
        reg,
    )?;
    rt.host.window_focused = Some(true);
    let until = Instant::now() + Duration::from_secs(15);
    while rt.poll_vm_preparations()? {
        ensure!(Instant::now() < until, "Animator Player bootstrap timeout");
        std::thread::sleep(Duration::from_millis(2));
    }
    for i in 0..15 {
        rt.tick_control(16, InputFrame::default())
            .with_context(|| format!("{root:?}, frame {i}"))?;
    }
    let text = rt
        .host
        .log_snapshot(ClientId(1))?
        .records
        .into_iter()
        .map(|r| r.message)
        .collect::<Vec<_>>()
        .join("\n");
    let markers = text
        .lines()
        .filter_map(|s| s.strip_prefix("CRYS-ANIMATOR:"))
        .collect::<Vec<_>>();
    assert_eq!(
        markers,
        [
            "awake",
            "mixed-typed-parameters-isolated",
            "enable",
            "start-reset-by-id",
            "reset-by-name",
            "condition-held-trigger",
            "first-clip-pose",
            "trigger-consumed",
            "final-clip-pose-control-unchanged",
        ],
        "{text}"
    );
    ensure!(!text.contains("Animator mismatch:"), "{text}");
    println!("{root:?}: {}", markers.join(" -> "));
    Ok(())
}

fn id_param(name: &str) -> Value {
    Value::I32(crc32(name) as i32)
}
fn ptr(id: i32) -> Value {
    Value::NativeInt(id as isize)
}

#[test]
#[ignore = "requires real mounted AnimatorController asset, clips, and exact ordinary MethodDefs"]
fn unity_mono_animator_param_ownership_and_real_pose() -> Result<()> {
    let root = fixture()?;
    let version = root
        .file_name()
        .and_then(|p| p.to_str())
        .context("release key")?;
    let dir = root.join("1/Smoke_Data/Managed");
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["SharedInternals", "ManagedKernel", "Scripting", "Core"] {
        let p = dir.join(format!("UnityEngine.{name}Module.dll"));
        if p.is_file() {
            vm.load_assembly(&std::fs::read(p)?)?;
        }
    }
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.AnimationModule.dll"))?)?;
    let e = session::empty_engine_for_target(version, [640, 480], Some(24));
    session::mount_test_assets(&e, &dir, "animator-parameters-fixture")?;
    assert!(verified(&vm, &e).is_none());
    let manager = e.files()?.player_file("globalgamemanagers")?;
    let level = e.files()?.player_file("level0")?;
    e.bundles()?.resource_file = Some(manager);
    Arc::get_mut(&mut e.files()?.files[manager].file)
        .context("owned manager")?
        .platform = 19;
    bind::install(&mut vm, &e);
    assert!(!vm.has_any_binding(OWNER, "GetFloatID_Injected", 2, true));
    Arc::get_mut(&mut e.files()?.files[manager].file)
        .context("owned manager")?
        .platform = 24;
    assert_eq!(verified(&vm, &e), Some(asm));
    bind::install(&mut vm, &e);
    let scene = e
        .world()?
        .new_scene("Animator", "TestOnly/Animator.unity", 0);
    e.world()?.scene_mut(scene).unwrap().loaded = true;
    e.world()?.active_scene = scene;
    let ty = vm.find_type(asm, OWNER)?;
    let mut objects = Vec::new();
    for with_controller in [true, true, false] {
        let go = create_game_object(&e, &mut vm, None, "Compared Animator", false)?;
        let id = add_component(&e, &mut vm, go, &ty)?;
        if with_controller {
            let mut world = e.world()?;
            let ObjectKind::Component(c) = &mut world.obj_mut(id)?.kind else {
                unreachable!()
            };
            c.file = Some(level);
            c.fields.0.push((
                "m_Controller".into(),
                managed::Value::PPtr(PPtr {
                    file_id: 0,
                    path_id: 800,
                }),
            ));
        }
        objects.push((id, e.world()?.transform_of(go)?));
    }
    let [(a, a_pose), (b, b_pose), (absent, _)] = [objects[0], objects[1], objects[2]];
    let src = Source {
        file: level,
        path_id: 800,
    };
    let motion = read_motion(&e, src, &HashMap::new())?;
    assert_eq!(motion.controller.layers[0].states.len(), 3);
    assert_eq!(
        motion
            .clips
            .iter()
            .map(|c| c.as_ref().unwrap().name.as_str())
            .collect::<Vec<_>>(),
        ["Idle", "Armed", "Complete"]
    );
    for leaf in [
        "GetFloatID_Injected",
        "GetFloatString_Injected",
        "ResetTriggerID_Injected",
        "ResetTriggerString_Injected",
    ] {
        assert!(vm.has_any_binding(OWNER, leaf, 2, true), "{leaf}");
    }
    for (leaf, count) in [
        ("SetFloatIDDamp_Injected", 5),
        ("SetFloatStringDamp_Injected", 5),
        ("IsParameterControlledByCurveID_Injected", 2),
        ("IsParameterControlledByCurveString_Injected", 2),
    ] {
        assert!(vm.has_any_binding(OWNER, leaf, count, true), "{leaf}");
    }
    assert!(!vm.has_any_binding(OWNER, "GetParameterInternal_Injected", 2, true));
    let get = vm.find_method(asm, OWNER, "GetFloatID_Injected", 2)?;
    let get_name = vm.find_method(asm, OWNER, "GetFloatString_Injected", 2)?;
    let trigger = vm.find_method(asm, OWNER, "SetTriggerID_Injected", 2)?;
    let set = vm.find_method(asm, OWNER, "SetFloatID_Injected", 3)?;
    let set_gate = vm.find_method(asm, OWNER, "SetBoolID_Injected", 3)?;
    let set_mode = vm.find_method(asm, OWNER, "SetIntegerID_Injected", 3)?;
    assert!(vm.invoke(get_name, &[ptr(a), Value::NativeInt(1)]).is_err());
    assert!(
        vm.invoke(get.clone(), &[ptr(a_pose), id_param("Weight雪🚀")])
            .is_err()
    );
    assert!(
        vm.invoke(
            set.clone(),
            &[ptr(a), id_param("Weight雪🚀"), Value::I32(2)]
        )
        .is_err()
    );
    assert_eq!(
        vm.invoke(get.clone(), &[ptr(absent), id_param("Weight雪🚀")])?,
        Some(Value::F32(0.))
    );
    for v in [a, b] {
        assert_eq!(
            vm.invoke(get.clone(), &[ptr(v), id_param("Weight雪🚀")])?,
            Some(Value::F32(0.25))
        );
        update(&e, &mut vm, v, 0.02)?;
    }
    fn x(e: &Engine, tr: i32) -> R<f32> {
        Ok(e.world()?.local_position(tr)?.x)
    }
    assert_eq!((x(&e, a_pose)?, x(&e, b_pose)?), (1., 1.));
    vm.invoke(trigger.clone(), &[ptr(a), id_param("Pulse")])?;
    vm.invoke(set_mode.clone(), &[ptr(a), id_param("Mode"), Value::I32(2)])?;
    vm.invoke(set_gate.clone(), &[ptr(a), id_param("Gate"), Value::I32(1)])?;
    update(&e, &mut vm, a, 0.02)?;
    assert_eq!(
        x(&e, a_pose)?,
        1.,
        "insufficient float must block without consuming pulse"
    );

    vm.invoke(set, &[ptr(a), id_param("Weight雪🚀"), Value::F32(0.875)])?;
    vm.invoke(set_gate.clone(), &[ptr(a), id_param("Gate"), Value::I32(0)])?;
    update(&e, &mut vm, a, 0.02)?;
    assert_eq!(
        x(&e, a_pose)?,
        1.,
        "false bool must block without consuming pulse"
    );

    vm.invoke(set_gate, &[ptr(a), id_param("Gate"), Value::I32(1)])?;
    vm.invoke(set_mode.clone(), &[ptr(a), id_param("Mode"), Value::I32(1)])?;
    update(&e, &mut vm, a, 0.02)?;
    assert_eq!(
        x(&e, a_pose)?,
        1.,
        "wrong integer must block without consuming pulse"
    );
    vm.invoke(set_mode, &[ptr(a), id_param("Mode"), Value::I32(2)])?;
    update(&e, &mut vm, a, 0.02)?;
    assert_eq!(x(&e, a_pose)?, 3.);
    update(&e, &mut vm, a, 0.02)?;
    assert_eq!(
        x(&e, a_pose)?,
        3.,
        "the first real transition must consume the trigger"
    );
    vm.invoke(trigger, &[ptr(a), id_param("Pulse")])?;
    update(&e, &mut vm, a, 0.02)?;
    update(&e, &mut vm, b, 0.02)?;
    assert_eq!((x(&e, a_pose)?, x(&e, b_pose)?), (7., 1.));
    assert_eq!(
        vm.invoke(get.clone(), &[ptr(b), id_param("Weight雪🚀")])?,
        Some(Value::F32(0.25))
    );
    lifecycle::destroy_now(&e, &mut vm, a)?;
    assert!(vm.invoke(get, &[ptr(a), id_param("Weight雪🚀")]).is_err());
    println!(
        "{version}: original mounted asset consumes typed Animator params; actual Transform clips 1→3→7, independent Controller owner stays 1; wrong target/type and stale receiver refused"
    );
    Ok(())
}

#[test]
#[ignore = "requires original Animator injected ABI modules in UNITY_FRAMEWORK_DIR"]
fn installed_animator_parameter_abi_and_curves() -> Result<()> {
    use crate::{ObjectInfo, SerializedFile};
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for module in [
        "SharedInternals",
        "ManagedKernel",
        "Scripting",
        "Core",
        "Animation",
    ] {
        let p = dir.join(format!("UnityEngine.{module}Module.dll"));
        if p.is_file() {
            vm.load_assembly(&std::fs::read(p)?)?;
        }
    }
    let e = session::empty_engine(&version, [64, 64]);
    let asm = verified(&vm, &e).context("Animation module")?;
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Test", "Test.unity", 0);
    e.world()?.active_scene = scene;
    e.world()?.scene_mut(scene).unwrap().loaded = true;
    let ty = vm.find_type(asm, OWNER)?;
    let go = create_game_object(&e, &mut vm, None, "Motion", false)?;
    let id = add_component(&e, &mut vm, go, &ty)?;
    // Supply a decoded controller in the same file cache that prepare uses.
    let object = ObjectInfo {
        path_id: 1,
        offset: 0,
        size: 0,
        type_id: 91,
        class_id: 91,
        type_index: None,
    };
    let file = SerializedFile {
        unity_version: version,
        platform: 0,
        format: 17,
        big_endian: false,
        types: vec![],
        ref_types: vec![],
        objects: vec![object],
        externals: vec![],
        by_path: HashMap::from([(1, 0)]),
        external_guids: vec![],
        source: crysirror_resource::io::memory(Vec::new()),
    };
    let index = e
        .files()?
        .register_content("motion".into(), file, vec![], HashMap::new());
    e.animators()?.controllers.insert(
        Source {
            file: index,
            path_id: 1,
        },
        Ok(Arc::new(
            crate::native::bind::animation::blend::curve_motion()?,
        )),
    );
    {
        let mut w = e.world()?;
        let ObjectKind::Component(c) = &mut w.obj_mut(id)?.kind else {
            unreachable!()
        };
        c.file = Some(index);
        c.fields.0.push((
            "m_Controller".into(),
            managed::Value::PPtr(PPtr {
                file_id: 0,
                path_id: 1,
            }),
        ));
    }
    let mut call = |name: &str, args: &[Value]| -> Result<_> {
        let method = vm.find_method(asm, OWNER, name, args.len())?;
        Ok(vm.invoke(method, args).with_context(|| name.to_owned())?)
    };
    let get = "GetFloatID_Injected";
    let damp = "SetFloatIDDamp_Injected";
    let curve = "IsParameterControlledByCurveID_Injected";
    assert_eq!(
        call(curve, &[ptr(id), id_param("amplitude")])?,
        Some(Value::I32(1))
    );
    assert_eq!(
        call(curve, &[ptr(id), id_param("mix")])?,
        Some(Value::I32(0))
    );
    assert_eq!(call(curve, &[ptr(id), Value::I32(0)])?, Some(Value::I32(0)));
    assert!(call(get, &[ptr(go), id_param("mix")]).is_err());
    assert_eq!(
        call(get, &[ptr(id), id_param("mix")])?,
        Some(Value::F32(0.25))
    );
    call(
        damp,
        &[
            ptr(id),
            id_param("mix"),
            Value::F32(1.),
            Value::F32(0.5),
            Value::F32(-0.25),
        ],
    )?;
    assert_eq!(
        call(get, &[ptr(id), id_param("mix")])?,
        Some(Value::F32(0.5))
    );
    call("set_speed_Injected", &[ptr(id), Value::F32(1.5)])?;
    assert_eq!(
        call("get_speed_Injected", &[ptr(id)])?,
        Some(Value::F32(1.5))
    );
    assert_eq!(
        call("get_layerCount_Injected", &[ptr(id)])?,
        Some(Value::I32(1))
    );
    call(
        "Play_Injected",
        &[ptr(id), Value::I32(1), Value::I32(0), Value::F32(0.)],
    )?;
    call("Update_Injected", &[ptr(id), Value::F32(0.25)])?;
    assert_eq!(
        call(get, &[ptr(id), id_param("amplitude")])?,
        Some(Value::F32(6.))
    );
    let count = "GetAnimatorClipInfoCount_Injected";
    assert_eq!(
        call(count, &[ptr(id), Value::I32(0), Value::I32(1)])?,
        Some(Value::I32(2))
    );
    call(
        "SetFloatID_Injected",
        &[ptr(id), id_param("mix"), Value::F32(1.)],
    )?;
    assert_eq!(
        call(count, &[ptr(id), Value::I32(0), Value::I32(1)])?,
        Some(Value::I32(1))
    );
    let wrapper = e.world()?.wrapper(id)?;
    let method = vm.find_method(asm, OWNER, "GetLayerName", 1)?;
    let layer = vm
        .invoke(method, &[wrapper.clone(), Value::I32(0)])?
        .context("layer name")?;
    assert_eq!(crate::native::text(&vm, &layer)?, "Motion 雪");
    let string_method = |name: &str, argc: usize| -> Result<_> {
        let module = vm.assembly(asm)?;
        let token = module
            .type_def(ty.token)?
            .methods
            .iter()
            .copied()
            .find(|t| {
                module.method(*t).is_ok_and(|m| {
                    m.name == name
                        && m.signature.params.len() == argc
                        && m.signature.params.first() == Some(&TypeSig::String)
                })
            })
            .context("public string overload")?;
        Ok(crysirror_dotnet::clr::MethodHandle::new(asm, token))
    };
    let set = string_method("SetFloat", 4)?;
    let curve = string_method("IsParameterControlledByCurve", 1)?;
    let mix = Value::Object(vm.string("mix")?);
    vm.invoke(
        set,
        &[
            wrapper.clone(),
            mix,
            Value::F32(0.),
            Value::F32(0.25),
            Value::F32(0.25),
        ],
    )?;
    let method = vm.find_method(asm, OWNER, get, 2)?;
    assert_eq!(
        vm.invoke(method, &[ptr(id), id_param("mix")])?,
        Some(Value::F32(0.5))
    );
    let name = Value::Object(vm.string("amplitude")?);
    assert_eq!(vm.invoke(curve, &[wrapper, name])?, Some(Value::I32(1)));
    Ok(())
}
