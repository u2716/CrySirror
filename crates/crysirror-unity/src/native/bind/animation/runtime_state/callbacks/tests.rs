// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    animator::StateChange,
    managed::{Fields, Value as F},
};

fn controller() -> Fields {
    let mut fields = Fields::default();
    let states = (1..=3).map(|id| F::Struct(Fields(vec![
        ("m_NameID".into(), F::Int(10 + id)),
        ("m_FullPathID".into(), F::Int(id)),
    ]))).collect();
    let machine = Fields(vec![("m_StateConstantArray".into(), F::Array(states))]);
    props::set_field(&mut fields, "m_Controller.m_LayerArray", F::Array(vec![F::Struct(Fields::default())]));
    props::set_field(&mut fields, "m_Controller.m_StateMachineArray", F::Array(vec![F::Struct(machine)]));
    fields
}

fn change(hash: u32, fade: bool) -> StateChange {
    StateChange { hash, layer: 0, time: 0., fixed_time: true, fade: fade.then_some((1., 0.)) }
}

#[test]
fn state_messages_follow_current_interrupted_next_and_last_frame() -> anyhow::Result<()> {
    use Event::*;
    let ctl = Controller::decode(&controller())?;
    let mut playback = Playback::new(&ctl);
    let mut last = [None; 3];
    let mut tick = |request: Option<StateChange>, dt| -> anyhow::Result<Vec<_>> {
        if let Some(req) = request {
            assert!(playback.change_state_sampled(&ctl, &|_| None, req, Some(&|_, _, _, _| vec![]))?);
        }
        playback.advance(&ctl, &|_| None, dt);
        let current = playback.visits(0);
        let mut result = Vec::new();
        changes(last, current, |kind, c| result.push((kind, c.state)));
        last = current;
        Ok(result)
    };
    assert_eq!(tick(None, 0.)?, [(Enter, 0)]);
    assert_eq!(tick(Some(change(2, true)), 0.25)?, [(Update, 0), (Enter, 1)]);
    assert_eq!(tick(Some(change(3, true)), 0.)?, [(Update, 0), (Update, 1), (Enter, 2)]);
    assert_eq!(tick(None, 0.25)?, [(Update, 0), (Update, 1), (Update, 2)]);
    assert_eq!(tick(None, 0.75)?, [(Exit, 0), (Exit, 1), (Update, 2)]);
    assert_eq!(tick(None, 0.)?, [(Update, 2)]);
    assert_eq!(tick(Some(change(0, false)), 0.)?, [(Update, 2)]);
    assert_eq!(tick(Some(change(3, true)), 0.)?, [(Update, 2), (Enter, 2)]);
    assert_eq!(tick(None, 1.)?, [(Exit, 2), (Update, 2)]);
    Ok(())
}

#[test]
fn state_messages_repeated_interruption_retires_superseded_target_once() -> anyhow::Result<()> {
    use Event::*;
    let ctl = Controller::decode(&controller())?;
    let mut p = Playback::new(&ctl);
    let cross = |p: &mut Playback, hash| {
        p.change_state_sampled(&ctl, &|_| None, change(hash, true), Some(&|_, _, _, _| vec![]))
    };
    assert!(cross(&mut p, 2)?);
    assert!(cross(&mut p, 3)?);
    let previous = p.visits(0);
    assert!(cross(&mut p, 2)?);
    let mut events = Vec::new();
    changes(previous, p.visits(0), |e, c| events.push((e, c.state)));
    assert_eq!(events, [(Update, 0), (Exit, 1), (Update, 2), (Enter, 1)]);
    Ok(())
}

#[test]
fn state_messages_nested_ik_restores_outer_stream_and_writes() -> anyhow::Result<()> {
    let e = crate::native::session::empty_engine("2019.4.9f1", [16, 16]);
    begin_ik(&e, 1, 10)?;
    extras(&e, 1, |x| {
        x.goal_position_set[0] = true;
        x.goal_position[0] = Vec3::X;
        x.goal_position_weight[0] = 0.75;
        x.hint_position[1] = Some(Vec3::Y);
        x.body_position = Some(Vec3::Z);
        x.look_at_weights[0] = 0.5;
    })?;
    begin_ik(&e, 1, 20)?;
    extras(&e, 1, |x| {
        assert_eq!(x.ik_stream, Some(20));
        assert!(!x.goal_position_set[0]);
        assert_eq!(x.goal_position_weight[0], 0.);
        x.goal_position_weight[0] = 0.125;
        x.body_rotation = Some(Quat::IDENTITY);
    })?;
    let inner = end_ik(&e, 1)?;
    assert_eq!(inner.goals[0].2, 0.125);
    assert_eq!(inner.body, (None, Some(Quat::IDENTITY)));
    assert_eq!(extras(&e, 1, |x| x.ik_stream)?, Some(10));
    let outer = end_ik(&e, 1)?;
    assert_eq!(outer.goals[0], (Some(Vec3::X), None, 0.75, 0.));
    assert_eq!(outer.hints[1].0, Some(Vec3::Y));
    assert_eq!(outer.body, (Some(Vec3::Z), None));
    assert_eq!(outer.look.1[0], 0.5);
    assert_eq!(extras(&e, 1, |x| x.ik_stream)?, None);
    Ok(())
}

#[test]
#[ignore = "UNITY_FRAMEWORK_DIR, UNITY_FRAMEWORK_VERSION and mcs with the original Mono modules"]
fn installed_state_messages_dispatch_and_isolate_animators() -> anyhow::Result<()> {
    use crate::{
        ObjectInfo, SerializedFile,
        native::{bind as native_bind, session, world::Script},
    };
    use std::{env, fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?).canonicalize()?;
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for module in ["SharedInternals", "ManagedKernel", "Scripting", "Core", "Animation"] {
        let path = dir.join(format!("UnityEngine.{module}Module.dll"));
        if path.is_file() { vm.load_assembly(&fs::read(path)?)?; }
    }
    let scratch = env::temp_dir().join(format!("state-messages-{}-{}",
        std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()));
    fs::create_dir(&scratch)?;
    fs::write(scratch.join("Observe.cs"), r#"
using UnityEngine;
public sealed class Observe : StateMachineBehaviour {
    public int calls;
    public static int history;
    public static int moves, ik;
    public static int Take() { int v = history; history = 0; return v; }
    public static int Moves() { int v = moves; moves = 0; return v; }
    public static int IK() { int v = ik; ik = 0; return v; }
    void Record(Animator a, AnimatorStateInfo s, int layer, int kind) {
        calls++;
        // The callback must be able to re-enter the Animator bindings.
        if (layer != 0 || a.layerCount != 1) history = -999;
        history = history * 100 + kind * 10 + s.fullPathHash;
    }
    public override void OnStateEnter(Animator a, AnimatorStateInfo s, int layer) { Record(a,s,layer,1); }
    public override void OnStateUpdate(Animator a, AnimatorStateInfo s, int layer) { Record(a,s,layer,2); }
    public override void OnStateExit(Animator a, AnimatorStateInfo s, int layer) { Record(a,s,layer,3); }
    public override void OnStateMove(Animator a, AnimatorStateInfo s, int layer) {
        moves = moves * 10 + s.fullPathHash;
    }
    public override void OnStateIK(Animator a, AnimatorStateInfo s, int layer) {
        ik = ik * 10 + s.fullPathHash;
        a.SetIKPositionWeight(AvatarIKGoal.LeftFoot, 0.75f);
    }
}
[SharedBetweenAnimators] public sealed class SharedObserve : StateMachineBehaviour {}
"#)?;
    let built = Command::new("mcs").current_dir(&scratch)
        .args(["-target:library", "-r:Facades/netstandard", "-out:Observe.dll", "Observe.cs"])
        .arg(format!("-r:{}", dir.join("UnityEngine.CoreModule.dll").display()))
        .arg(format!("-r:{}", dir.join("UnityEngine.AnimationModule.dll").display()))
        .output()?;
    anyhow::ensure!(built.status.success(), "{} {}", String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr));
    let probe = vm.load_assembly(&fs::read(scratch.join("Observe.dll"))?)?;
    fs::remove_file(scratch.join("Observe.cs"))?;
    fs::remove_file(scratch.join("Observe.dll"))?;
    fs::remove_dir(&scratch)?;
    let e = session::empty_engine(&version, [16, 16]);
    native_bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Observe", "Observe.unity", 0);
    e.world()?.scene_mut(scene).unwrap().loaded = true;
    e.world()?.active_scene = scene;
    let file = SerializedFile {
        unity_version: version, platform: 0, format: 17, big_endian: false,
        types: vec![], ref_types: vec![], externals: vec![], external_guids: vec![],
        objects: vec![ObjectInfo {
            path_id: 1, offset: 0, size: 0, type_id: 91, class_id: 91, type_index: None,
        }],
        by_path: HashMap::from([(1, 0)]),
        source: crysirror_resource::io::memory(Vec::new()),
    };
    let file = e.files()?.register_content("observe".into(), file, vec![], HashMap::new());
    let source = Source { file, path_id: 1 };
    for (path_id, name) in [(2, "Observe"), (3, "SharedObserve")] {
        let ty = vm.find_type(probe, name)?;
        let obj = e.new_wrapper(&mut vm, &ty)?;
        let mut w = e.world()?;
        let id = w.allocate_id(false);
        let script = Script { go: None, enabled: true, ..Script::default() };
        w.insert(&mut vm, id, obj, 114, ty, name.into(), Kind::Script(script))?;
        e.loaded.lock().unwrap().insert(Source { file, path_id }, id);
    }
    let mut fields = controller();
    let ptr = |path_id| F::PPtr(PPtr { file_id: 0, path_id });
    props::set_field(&mut fields, "m_StateMachineBehaviours", F::Array(vec![ptr(2), ptr(3)]));
    let ranges = (1..=3).map(|hash| {
        let mut range = Fields::default();
        props::set_field(&mut range, "first.m_StateID", F::Int(hash));
        props::set_field(&mut range, "first.m_LayerIndex", F::Int(0));
        props::set_field(&mut range, "second.m_StartIndex", F::Int(0));
        props::set_field(&mut range, "second.m_Count", F::Int(1));
        F::Struct(range)
    }).collect();
    let mut desc = Fields::default();
    props::set_field(&mut desc, "m_StateMachineBehaviourIndices", F::Array(vec![F::Int(0)]));
    props::set_field(&mut desc, "m_StateMachineBehaviourRanges", F::Array(ranges));
    props::set_field(&mut fields, "m_StateMachineBehaviourVectorDescription", F::Struct(desc));
    let controller = Controller::decode(&fields)?;
    let motion = Motion {
        layers: info::layers(&fields, &controller)?,
        parameters: parameters::Table::decode(&fields, &controller, &Default::default())?,
        controller, clips: vec![], clip_assets: vec![], trajectories: vec![],
        defaults: Default::default(), curve_parameters: vec![], trees: vec![],
        script_types: vec![], channels: Default::default(),
    };
    e.animators()?.behaviours.register(source, &fields);
    e.animators()?.controllers.insert(source, Ok(Arc::new(motion)));
    let ty = e.managed_type(&vm, ANIMATOR)?;
    let create = |vm: &mut Runtime| -> R<i32> {
        let go = core::create_game_object(&e, vm, None, "Owner", false)?;
        let id = core::add_component(&e, vm, go, &ty)?;
        let mut w = e.world()?;
        let Kind::Component(c) = &mut w.obj_mut(id)?.kind else { unreachable!() };
        c.file = Some(file);
        props::set_field(&mut c.fields, "m_Controller", ptr(1));
        Ok(id)
    };
    let (a, b) = (create(&mut vm)?, create(&mut vm)?);
    let first = behaviours(&e, &mut vm, a, None)?;
    let second = behaviours(&e, &mut vm, b, None)?;
    assert_eq!((first.len(), second.len()), (2, 2));
    assert_ne!(first[0], second[0]);
    assert_eq!(first[1], second[1]);
    assert_eq!(behaviours(&e, &mut vm, a, Some((1, 0)))?, [first[0]]);
    let tick = |vm: &mut Runtime, id, dt| -> anyhow::Result<(i32,i32)> {
        update(&e, vm, id, dt)?;
        Ok((vm.invoke_static(probe, "Observe", "Take", &[])?.unwrap().as_i32()?,
            vm.invoke_static(probe, "Observe", "Moves", &[])?.unwrap().as_i32()?))
    };
    assert_eq!(tick(&mut vm, a, 0.)?, (11, 1));
    assert_eq!(tick(&mut vm, b, 0.)?, (11, 1));
    let fade = |hash| -> R<bool> {
        e.animators()?.instances.get_mut(&a).unwrap().change_state(change(hash, true))
    };
    assert!(fade(2)?);
    assert_eq!(tick(&mut vm, a, 0.)?, (2112, 12));
    assert!(fade(3)?);
    assert_eq!(tick(&mut vm, a, 0.)?, (212213, 123));
    assert_eq!(tick(&mut vm, a, 0.25)?, (212223, 123));
    assert_eq!(tick(&mut vm, a, 0.75)?, (313223, 123));
    let mut calls = |id| -> R<i32> {
        vm.get_field(e.world()?.wrapper(id)?.as_object()?, "calls")?.as_i32()
    };
    assert_eq!((calls(first[0])?, calls(second[0])?), (12, 1));
    // Exercise the callback write window without requiring an Avatar or
    // fabricating any solved limb pose. A different layer must not receive it.
    let mut frame = Frame::default();
    assert!(dispatch(&e, &mut vm, a, 0., &mut frame)?);
    begin_ik(&e, a, 10)?;
    assert!(frame.pass(&e, &mut vm, a, Some(1))?);
    assert_eq!(end_ik(&e, a)?.goals[0].2, 0.);
    begin_ik(&e, a, 11)?;
    assert!(frame.pass(&e, &mut vm, a, Some(0))?);
    assert_eq!(end_ik(&e, a)?.goals[0].2, 0.75);
    assert_eq!(vm.invoke_static(probe, "Observe", "IK", &[])?.unwrap().as_i32()?, 3);
    lifecycle::destroy_now(&e, &mut vm, a)?;
    collect(&e, &mut vm, &HashSet::from([source]))?;
    assert!(!e.world()?.objects.contains_key(&first[0]));
    assert!(e.world()?.objects.contains_key(&second[0]));
    assert!(e.world()?.objects.contains_key(&first[1]));
    Ok(())
}
