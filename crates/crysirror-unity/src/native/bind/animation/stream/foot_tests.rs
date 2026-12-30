// SPDX-License-Identifier: MPL-2.0
//! Part of installed_animation_human_stream_writes_pose. Drive the managed
//! clip switches on a rotated, scaled rig with unequal ankle heights.
use super::*;
use crate::animator::{Clip, Controller, Playback};
use crate::managed::{Fields, Value as F};
use crate::native::bind::{animation::{self as anim, runtime_state}, core, material};
use crysirror_dotnet::clr::value::ManagedByRef;

fn record(key: &str, value: F) -> F {
    F::Struct(Fields(vec![(key.into(), value)]))
}

// Two states share the very same contact curves. Only m_IKOnFeet changes.
pub(super) fn controller(clip: Clip, pass: bool) -> anyhow::Result<anim::Instance> {
    let state = |id, feet| {
        let tree = record("m_NodeArray", F::Array(vec![record("m_ClipID", F::Int(0))]));
        F::Struct(Fields(vec![
            ("m_NameID".into(), F::Int(id)),
            ("m_IKOnFeet".into(), F::Bool(feet)),
            ("m_WriteDefaultValues".into(), F::Bool(false)),
            ("m_BlendTreeConstantArray".into(), F::Array(vec![tree])),
        ]))
    };
    let machine = record("m_StateConstantArray", F::Array(vec![state(1, false), state(2, true)]));
    let layer = record("m_IKPass", F::Bool(pass));
    let fields = Fields(vec![("m_Controller".into(), F::Struct(Fields(vec![
        ("m_LayerArray".into(), F::Array(vec![layer])),
        ("m_StateMachineArray".into(), F::Array(vec![machine])),
    ])))]);
    let controller = Controller::decode(&fields)?;
    let motion = anim::Motion {
        layers: anim::info::layers(&fields, &controller)?,
        parameters: anim::parameters::Table::decode(&fields, &controller, &Default::default())?,
        trajectories: vec![anim::root_motion::Track::read(&clip)],
        clips: vec![Some(clip)],
        clip_assets: vec![None],
        controller,
        defaults: Default::default(),
        curve_parameters: vec![],
        trees: vec![],
        script_types: vec![],
        channels: Default::default(),
    };
    Ok(anim::Instance {
        source: crate::native::assets::Source { file: 0, path_id: 1 },
        override_version: None,
        root_query: None,
        playback: Playback::new(&motion.controller),
        params: Default::default(),
        scalars: Default::default(),
        mixer: anim::layers::Mixer::new(&motion.controller),
        pending_play: Default::default(),
        motion: std::sync::Arc::new(motion),
    })
}

pub(super) fn verify(
    e: &Shared,
    vm: &mut Runtime,
    animator: i32,
    ids: &[i32],
    roles: [i32; 25],
    scale: f32,
) -> anyhow::Result<()> {
    let root = e.world()?.world_matrix(ids[0])?;
    let rotation = e.world()?.world_rotation(ids[0])?;
    let joint = |role: usize| ids[roles[role] as usize];
    let avatar = runtime_state::avatar(e, animator)?.unwrap();
    let mut samples = Vec::new();
    let mut targets = Vec::new();
    for (i, height) in [0.087, 0.126].into_iter().enumerate() {
        let foot = joint(5 + i);
        let p = e.world()?.world_position(foot)?;
        let hip = e.world()?.world_position(joint(1 + i))?;
        let target = p.lerp(hip, 0.15);
        let q = Quat::from_rotation_z(if i == 0 { 0.24 } else { -0.36 });
        let contact = root.inverse().transform_point3(target) / scale + q * (Vec3::X * height);
        samples.extend(contact.to_array());
        samples.extend(q.to_array());
        let post = limbs::post_axis(&avatar, 5 + i)?;
        targets.push((foot, p, target, rotation * q * post.conjugate()));
    }
    // Include a complete hand contact too. Automatic foot IK must ignore it.
    samples.extend([0., 0., 0., 0., 0., 0., 1.]);
    let curves = (14..=34).map(|attribute| F::Struct(Fields(vec![
        ("typeID".into(), F::Int(95)),
        ("customType".into(), F::Int(8)),
        ("attribute".into(), F::Int(attribute)),
    ]))).collect();
    let fields = Fields(vec![
        ("m_MuscleClip".into(), F::Struct(Fields(vec![
            ("m_StopTime".into(), F::Float(1.)),
            ("m_Clip".into(), record("m_ConstantClip", record("data", F::Floats(samples)))),
        ]))),
        ("m_ClipBindingConstant".into(), record("genericBindings", F::Array(curves))),
    ]);
    let ty = e.managed_type(vm, "UnityEngine.AnimationClip")?;
    let clip = vm.new_object(&ty)?;
    let controller_clip = Clip::decode(&fields)?;
    material::new_asset(e, vm, clip, 74, "Contacts", fields)?;
    const GRAPH: &str = "UnityEngine.Playables.PlayableGraph";
    const NODE: &str = "UnityEngine.Animations.AnimationClipPlayable";
    let graph_ty = e.managed_type(vm, GRAPH)?;
    let graph = vm.invoke_static(graph_ty.assembly, GRAPH, "Create", &[])?.unwrap();
    let node = vm.invoke_static(ty.assembly, NODE, "Create", &[graph.clone(), Value::Object(clip)])?.unwrap();
    let handle = get_field(vm, &node, "m_Handle")?;
    let key = get_field(vm, &handle, "m_Handle")?.as_native_int()?;
    let node_ty = e.managed_type(vm, NODE)?;
    let boxed = vm.box_value(node, &node_ty)?.as_object()?;
    let _keep = vm.root(boxed)?;
    let flag = |vm: &mut Runtime, name: &str, value: i32| -> R<()> {
        let method = vm.find_method(node_ty.assembly, NODE, name, 1)?;
        vm.invoke(method, &[Value::ByRef(ManagedByRef::Boxed(boxed)), Value::I32(value)])?;
        Ok(())
    };
    flag(vm, "SetApplyFootIK", 0)?;
    flag(vm, "SetApplyPlayableIK", 1)?;
    let off = eval(e, vm, key, animator, 0.02)?;
    let rest = snapshot(e, off)?;
    assert_eq!(rest.ik_layers, [0]);
    assert!(rest.trs.is_empty());
    free_stream(e, off)?;
    flag(vm, "SetApplyFootIK", 1)?;
    flag(vm, "SetApplyPlayableIK", 0)?;
    let on = eval(e, vm, key, animator, 0.02)?;
    let posed = snapshot(e, on)?;
    assert!(posed.ik_layers.is_empty());
    assert_eq!(posed.trs.len(), 6);
    let mut initial = Vec::new();
    for role in 1..=6 {
        let tr = joint(role);
        initial.push((tr, e.world()?.tr(tr)?.rotation));
        assert_eq!(posed.trs[&tr].mask, 2);
    }
    for &(foot, p, target, q) in &targets {
        assert_eq!(e.world()?.world_position(foot)?, p);
        let (m, r) = stream_frame(e, &posed, foot)?;
        assert!(m.w_axis.truncate().abs_diff_eq(target, 1e-4));
        assert!(r.dot(q).abs() > 0.99999);
    }
    let mut half = Stream { animator, root: posed.root, human: Some(Box::default()), ..Default::default() };
    blend_into(e, &mut half, &[(rest, 0.5), (posed.clone(), 0.5)], true)?;
    apply(e, vm, on, 0., true)?;
    for &(tr, q) in &initial {
        assert_eq!(e.world()?.tr(tr)?.rotation, q);
    }
    apply(e, vm, on, 0.5, true)?;
    for &(tr, q) in &initial {
        let actual = e.world()?.tr(tr)?.rotation;
        assert!(actual.dot(q.slerp(posed.trs[&tr].rotation, 0.5)).abs() > 0.99999);
        assert!(actual.dot(half.trs[&tr].rotation).abs() > 0.99999);
    }
    apply(e, vm, on, 1., true)?;
    for &(foot, _, target, q) in &targets {
        assert!(e.world()?.world_position(foot)?.abs_diff_eq(target, 1e-4));
        assert!(e.world()?.world_rotation(foot)?.dot(q).abs() > 0.99999);
    }
    free_stream(e, on)?;
    for &(tr, q) in &initial {
        e.world()?.set_local_rotation(tr, q)?;
    }

    let owner = e.world()?.owner(animator)?;
    let instance = controller(controller_clip, false)?;
    let previous = e.animators()?.instances.insert(animator, instance);
    let (motion, mut off_values, _) = anim::sample_controller(e, vm, animator, owner, 0.02)?;
    assert_eq!(off_values.len(), 21);
    let off_req = controller_ik::requests(e, animator, &motion, &mut off_values)?;
    controller_ik::finish(e, vm, animator, off_req)?;
    for &(tr, q) in &initial {
        assert!(e.world()?.tr(tr)?.rotation.dot(q).abs() > 0.99999);
    }
    assert!(e.animators()?.instances.get_mut(&animator).unwrap()
        .playback.play(&motion.controller, "2"));
    let (motion, mut values, step) = anim::sample_controller(e, vm, animator, owner, 0.02)?;
    assert_eq!(values, off_values);
    // Controller playable: pose the stream without writing the scene.
    let output = new_stream(e, animator, 0.02)?;
    write_sample(e, output, values.clone(), &motion.script_types, Some(step))?;
    controller_ik::playable(e, animator, &motion, output)?;
    let sampled = snapshot(e, output)?;
    free_stream(e, output)?;
    assert!(sampled.ik_layers.is_empty());
    assert_eq!(sampled.trs.len(), 6);
    for &(foot, p, target, q) in &targets {
        assert!(e.world()?.world_position(foot)?.abs_diff_eq(p, 1e-5));
        let (m, r) = stream_frame(e, &sampled, foot)?;
        assert!(m.w_axis.truncate().abs_diff_eq(target, 1e-4));
        assert!(r.dot(q).abs() > 0.99999);
    }
    // Ordinary animator: commit after root motion, without an IK Pass.
    let request = controller_ik::requests(e, animator, &motion, &mut values)?;
    assert!(values.is_empty());
    controller_ik::finish(e, vm, animator, request)?;
    for &(foot, _, target, q) in &targets {
        assert!(e.world()?.world_position(foot)?.abs_diff_eq(target, 1e-4));
        assert!(e.world()?.world_rotation(foot)?.dot(q).abs() > 0.99999);
    }
    for (tr, q) in initial {
        e.world()?.set_local_rotation(tr, q)?;
    }
    let go = core::create_game_object(e, vm, None, "Generic", false)?;
    let animator_ty = e.managed_type(vm, "UnityEngine.Animator")?;
    let generic = core::add_component(e, vm, go, &animator_ty)?;
    let plain = eval(e, vm, key, generic, 0.02)?;
    controller_ik::playable(e, animator, &motion, plain)?;
    let result = snapshot(e, plain)?;
    assert!(result.human.is_none() && result.trs.is_empty());
    free_stream(e, plain)?;
    if let Some(instance) = previous {
        e.animators()?.instances.insert(animator, instance);
    } else {
        e.animators()?.instances.remove(&animator);
    }
    let destroy = vm.find_method(graph_ty.assembly, GRAPH, "Destroy", 0)?;
    let graph = vm.box_value(graph, &graph_ty)?.as_object()?;
    vm.invoke(destroy, &[Value::ByRef(ManagedByRef::Boxed(graph))])?;
    Ok(())
}
