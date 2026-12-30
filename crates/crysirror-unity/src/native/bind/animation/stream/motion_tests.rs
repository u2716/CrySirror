// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use crysirror_dotnet::clr::value::ManagedByRef;
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "requires original 2020–6000 Linux Mono assemblies"]
fn original_lts_animation_motion() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.AnimationModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version, [64, 64], Some(24));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Motion", "Motion.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "root", false)?;
    let animator_ty = vm.find_type(asm, "UnityEngine.Animator")?;
    let animator = bind::core::add_component(&e, &mut vm, go, &animator_ty)?;
    let dst = new_stream(&e, animator, 0.5)?;
    let src = new_stream(&e, animator, 0.25)?;
    let linear = Vec3::new(-1., 2., 0.);
    let angular = Vec3::new(0., 3., 4.);
    stream(&e, src, |s| {
        s.velocity = linear;
        s.angular_velocity = angular;
    })?;
    stream(&e, dst, |s| {
        s.velocity = Vec3::X;
        s.inputs.push((src, 0.75));
    })?;
    let name = "UnityEngine.Animations.AnimationStream";
    let ty = vm.find_type(asm, name)?;
    let target = stream_value(&e, &mut vm, dst)?;
    let receiver = Value::ByRef(ManagedByRef::Boxed(vm.box_value(target, &ty)?.as_object()?));
    let source = stream_value(&e, &mut vm, src)?;
    let copy = vm.find_method(asm, name, "CopyAnimationStreamMotion", 1)?;
    let get = |vm: &mut Runtime, method: &str| -> anyhow::Result<Value> {
        let m = vm.find_method(asm, name, method, 0)?;
        Ok(vm
            .invoke(m, std::slice::from_ref(&receiver))?
            .expect("getter"))
    };
    props::update_fields(&e, animator, |f| {
        props::set_field(f, "m_ApplyRootMotion", crate::managed::Value::Bool(false))
    })?;
    vm.invoke(copy.clone(), &[receiver.clone(), source.clone()])?;
    let before = get(&mut vm, "get_velocity")?;
    assert_eq!(e.layouts.vec3(&mut vm, &before)?, Vec3::ZERO);
    let set = vm.find_method(asm, name, "set_velocity", 1)?;
    let ignored = e.layouts.new_vec3(&mut vm, Vec3::Y)?;
    vm.invoke(set, &[receiver.clone(), ignored])?;
    props::update_fields(&e, animator, |f| {
        props::set_field(f, "m_ApplyRootMotion", crate::managed::Value::Bool(true))
    })?;
    let unchanged = get(&mut vm, "get_velocity")?;
    assert_eq!(e.layouts.vec3(&mut vm, &unchanged)?, Vec3::X);
    vm.invoke(copy.clone(), &[receiver.clone(), source])?;
    let after = get(&mut vm, "get_velocity")?;
    let spin = get(&mut vm, "get_angularVelocity")?;
    assert_eq!(e.layouts.vec3(&mut vm, &after)?, linear);
    assert_eq!(e.layouts.vec3(&mut vm, &spin)?, angular);
    assert_eq!(get(&mut vm, "get_deltaTime")?, Value::F32(0.5));
    assert_eq!(get(&mut vm, "get_inputStreamCount")?, Value::I32(1));
    let invalid = vm.default_value(&ty)?;
    assert!(vm.invoke(copy, &[receiver, invalid]).is_err());
    free_stream(&e, dst)?;
    free_stream(&e, src)?;
    Ok(())
}

#[test]
#[ignore = "requires matching original CoreModule, AnimationModule, mcs and isolated UNITY_QA_STATE"]
fn installed_animation_job_motion_precedes_pose() -> anyhow::Result<()> {
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    let core = dir.join("UnityEngine.CoreModule.dll");
    let anim = dir.join("UnityEngine.AnimationModule.dll");
    // Newer Core and Animation modules split the jobs ABI across these
    // assemblies. Use the same Burst shared-memory service as the player.
    for dep in [
        "Unity.Scripting",
        "UnityEngine.ScriptingModule",
        "UnityEngine.ManagedKernelModule",
        "UnityEngine.BurstModule",
    ] {
        let path = dir.join(format!("{dep}.dll"));
        if path.is_file() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    vm.load_assembly(&fs::read(&core)?)?;
    let assembly = vm.load_assembly(&fs::read(&anim)?)?;
    crate::burst::install(&mut vm);
    let experimental = vm
        .find_type(
            assembly,
            "UnityEngine.Experimental.Animations.IAnimationJob",
        )
        .is_ok();
    let e = session::empty_engine(&version, [64, 64]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Graph", "Graph.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "root", false)?;
    let ty = vm.find_type(assembly, "UnityEngine.Animator")?;
    let animator = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let wrapper = e.world()?.wrapper(animator)?;
    let scratch =
        PathBuf::from(env::var("UNITY_QA_STATE")?).join(format!("job-{}", std::process::id()));
    fs::create_dir_all(&scratch)?;
    let source = scratch.join("Job.cs");
    fs::write(
        &source,
        r#"
using UnityEngine;
using UnityEngine.Playables;
using UnityEngine.Animations;
#if EXPERIMENTAL
using UnityEngine.Experimental.Animations;
#endif
public struct MotionJob : IAnimationJob {
    public int order;
    public float distance;
    public void ProcessRootMotion(AnimationStream s) {
        order = order * 10 + 1;
        s.velocity = new Vector3(2f, 0f, 0f);
        s.angularVelocity = new Vector3(0f, 1f, 0f);
    }
    public void ProcessAnimation(AnimationStream s) {
        order = order * 10 + 2;
        distance = s.rootMotionPosition.x;
    }
    public static int Run(Animator a) {
        a.applyRootMotion = true;
        PlayableGraph g = PlayableGraph.Create("motion");
        AnimationScriptPlayable p = AnimationScriptPlayable.Create(g, new MotionJob(), 0);
        AnimationPlayableOutput o = AnimationPlayableOutput.Create(g, "out", a);
        o.SetSourcePlayable(p);
        g.Evaluate(0.25f);
        MotionJob j = p.GetJobData<MotionJob>();
        g.Destroy();
        return j.distance == 0.5f ? j.order : -j.order;
    }
}
"#,
    )?;
    let mut mcs = std::process::Command::new("mcs");
    mcs.current_dir(&scratch)
        .args([
            "-target:library",
            "-r:Facades/netstandard",
            "-out:Job.dll",
            "Job.cs",
        ])
        .arg(format!("-r:{}", core.display()))
        .arg(format!("-r:{}", anim.display()));
    if experimental {
        mcs.arg("-define:EXPERIMENTAL");
    }
    let built = mcs.output()?;
    anyhow::ensure!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let probe = vm.load_assembly(&fs::read(scratch.join("Job.dll"))?)?;
    fs::remove_file(source)?;
    fs::remove_file(scratch.join("Job.dll"))?;
    fs::remove_dir(scratch)?;
    let result = vm
        .invoke_static(probe, "MotionJob", "Run", &[wrapper])?
        .unwrap();
    assert_eq!(result.as_i32()?, 12);
    assert!(with(&e, |state| state.jobs.is_empty()
        && state.streams.is_empty())?);
    let w = e.world()?;
    let tr = w.transform_of(go)?;
    assert_eq!(w.world_position(tr)?, Vec3::X * 0.5);
    assert!(
        w.world_rotation(tr)?
            .abs_diff_eq(Quat::from_rotation_y(0.25), 1e-5)
    );
    Ok(())
}

#[test]
fn stream_motion_obeys_weights_and_layer_blends() -> anyhow::Result<()> {
    let e = session::empty_engine("2019.4.9f1", [16, 16]);
    let a = Stream {
        velocity: Vec3::X,
        angular_velocity: Vec3::Y,
        gravity_weight: 1.,
        foot_delta: [Vec3::X, Vec3::ZERO],
        ..Default::default()
    };
    let b = Stream {
        velocity: Vec3::Z,
        angular_velocity: Vec3::X,
        foot_delta: [Vec3::ZERO, Vec3::Z],
        ..Default::default()
    };
    let mut mixed = Stream::default();
    blend_into(&e, &mut mixed, &[(a.clone(), 3.), (b.clone(), 1.)], true)?;
    assert_eq!(mixed.velocity, Vec3::new(0.75, 0., 0.25));
    assert_eq!(mixed.gravity_weight, 0.75);
    assert_eq!(mixed.foot_delta, [Vec3::X * 0.75, Vec3::Z * 0.25]);
    assert_eq!(mixed.angular_velocity, Vec3::new(0.25, 0.75, 0.));
    layer_into(&e, &mut mixed, &[(b, 1., false), (a, 0.5, true)])?;
    assert_eq!(mixed.velocity, Vec3::new(0.5, 0., 1.));
    assert_eq!(mixed.gravity_weight, 0.5);
    assert_eq!(mixed.foot_delta, [Vec3::X * 0.5, Vec3::Z]);
    assert_eq!(mixed.angular_velocity, Vec3::new(1., 0.5, 0.));
    Ok(())
}

/// Use the same clip on every state of an installed controller. The
/// override fixture supplies a four-second constant root transform.
pub(crate) fn verify_controller_input(
    e: &Engine,
    vm: &mut Runtime,
    controller: Value,
) -> anyhow::Result<()> {
    let go = bind::core::create_game_object(e, vm, None, "Graph", false)?;
    let ty = e.managed_type(vm, "UnityEngine.Animator")?;
    let animator = bind::core::add_component(e, vm, go, &ty)?;
    let tr = e.world()?.transform_of(go)?;
    let name = "UnityEngine.Playables.PlayableGraph";
    let graph_ty = e.managed_type(vm, name)?;
    let graph = vm
        .invoke_static(graph_ty.assembly, name, "Create", &[])?
        .unwrap();
    let acp = super::super::ACP;
    let acp_ty = e.managed_type(vm, acp)?;
    let node = vm
        .invoke_static(acp_ty.assembly, acp, "Create", &[graph.clone(), controller])?
        .unwrap();
    let handle = get_field(vm, &node, "m_Handle")?;
    let key = get_field(vm, &handle, "m_Handle")?.as_native_int()?;
    let subject = super::super::subject(e, vm, &handle)?;
    let boxed = vm.box_value(graph, &graph_ty)?.as_object()?;
    let _keep = vm.root(boxed)?;
    let graph_ref = Value::ByRef(ManagedByRef::Boxed(boxed));
    let advance = vm.find_method(graph_ty.assembly, name, "Evaluate", 1)?;
    vm.invoke(advance, &[graph_ref.clone(), Value::F32(0.125)])?;
    let mut cache = HashMap::new();
    let id = eval_node(e, vm, key, animator, 0.125, 0, &mut cache)?;
    let cursor = || -> R<_> {
        Ok(e.animators()?
            .instances
            .get(&subject)
            .and_then(|i| i.playback.state_cursor(0, false)))
    };
    let before = cursor()?.expect("live cursor");
    assert_eq!(eval_node(e, vm, key, animator, 0.125, 0, &mut cache)?, id);
    assert_eq!(cursor()?, Some(before));
    assert_eq!(e.world()?.local_position(tr)?, Vec3::ZERO);
    apply(e, vm, id, 0.5, true)?;
    free_stream(e, id)?;
    assert!(
        e.world()?
            .local_position(tr)?
            .abs_diff_eq(Vec3::new(5.5, 11., 16.5), 1e-5)
    );
    super::super::tick(e, vm, false)?;
    assert_eq!(cursor()?, Some(before));
    let destroy = vm.find_method(graph_ty.assembly, name, "Destroy", 0)?;
    vm.invoke(destroy, &[graph_ref])?;
    super::super::tick(e, vm, false)?;
    assert_eq!(cursor()?, None);
    Ok(())
}

#[test]
fn job_storage_is_isolated_and_reclaimed_by_handle() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let a = session::empty_engine("2019.4.9f1", [16, 16]);
    let b = session::empty_engine("2019.4.9f1", [16, 16]);
    allocate_job(&a, &mut vm, 1, 12)?;
    allocate_job(&a, &mut vm, 2, 24)?;
    assert!(allocate_job(&a, &mut vm, 1, 36).is_err());
    let first = job_data(&a, 1)? as usize;
    let second = job_data(&a, 2)? as usize;
    assert_eq!(job_data(&b, 1)?, 0);
    assert_eq!(vm.domain_storage_length(first), Some(12));
    release_jobs(&a, &mut vm, |h| h == 2)?;
    assert_eq!(vm.domain_storage_length(first), None);
    assert_eq!(job_data(&a, 1)?, 0);
    assert_eq!(vm.domain_storage_length(second), Some(24));
    release_jobs(&a, &mut vm, |_| false)?;
    assert_eq!(vm.domain_storage_length(second), None);
    Ok(())
}
