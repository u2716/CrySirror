// SPDX-License-Identifier: MPL-2.0
//! Deliver IK requests after root motion. Never let script reentry observe
//! a locked Animator table or publish half a solved skeleton.
use super::super::{Motion, runtime_state};
use super::*;
use crate::native::{anyhow_err, lifecycle};

type Samples = [Option<(Vec3, Quat)>; 4];

#[derive(Default)]
pub(in crate::native::bind::animation) struct Requests {
    passes: Vec<usize>,
    feet: bool,
    goals: Samples,
}

// AnimatorState.iKOnFeet restores the clip's authored foot contacts on
// the retargeted rig. The independent layer IK Pass requests OnAnimatorIK.
// https://unity.com/blog/engine-platform/mecanim-humanoids
fn plan(e: &Engine, id: i32, m: &Motion) -> R<Requests> {
    if !m.layers.first().is_some_and(|l| l.has_foot_ik) && !m.layers.iter().any(|l| l.ik_pass) {
        return Ok(Requests::default());
    }
    let a = e.animators()?;
    let Some(instance) = a.instances.get(&id) else {
        return Ok(Requests::default());
    };
    let passes = m
        .layers
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let contributes = i == 0 || instance.mixer.weights.get(i).is_some_and(|w| *w > 0.);
            (l.ik_pass && contributes).then_some(i)
        })
        .collect();
    // Only a direct, unblended base state has an unambiguous full-weight
    // solve. A mixed or interrupted pose has lost per-source contact weights.
    let feet = m.layers.first().is_some_and(|l| l.has_foot_ik)
        && instance.playback.fade(0).is_none()
        && !instance.mixer.weights.iter().skip(1).any(|&w| w > 0.)
        && instance
            .playback
            .state_cursor(0, false)
            .is_some_and(|(state, _)| {
                m.layers[0].foot_ik(state)
                    && m.controller.layers[0]
                        .states
                        .get(state)
                        .and_then(|s| s.clip)
                        .and_then(|slot| m.clips.get(slot))
                        .is_some_and(Option::is_some)
            });
    Ok(Requests {
        passes,
        feet,
        ..Default::default()
    })
}

pub(in crate::native::bind::animation) fn requests(
    e: &Engine,
    id: i32,
    motion: &Motion,
    values: &mut Vec<(Binding, usize, f32)>,
) -> R<Requests> {
    let mut req = plan(e, id, motion)?;
    if (req.feet || !req.passes.is_empty()) && runtime_state::animator_is_human(e, id)? {
        req.goals = limbs::sample(values);
    }
    Ok(req)
}

// Like AnimationClipPlayable, solve the controller's stream before its
// parent's mixer. Only the final output dispatches layer callbacks.
pub(super) fn playable(e: &Engine, subject: i32, motion: &Motion, out: isize) -> R<()> {
    let req = plan(e, subject, motion)?;
    if req.feet {
        limbs::solve_clip_feet(e, out)?;
    }
    stream(e, out, |s| s.ik_layers = req.passes)
}

fn seed(e: &Engine, id: isize, goals: Samples) -> R<()> {
    stream(e, id, |s| {
        if let Some(h) = &mut s.human {
            for (g, sample) in h.goals.iter_mut().zip(goals) {
                g.sample = sample;
            }
        }
    })
}

#[cfg(test)]
pub(in crate::native::bind::animation) fn finish(
    e: &Engine,
    vm: &mut Runtime,
    animator: i32,
    req: Requests,
) -> R<()> {
    finish_with_states(e, vm, animator, req, &Default::default())
}

pub(in crate::native::bind::animation) fn finish_with_states(
    e: &Engine,
    vm: &mut Runtime,
    animator: i32,
    req: Requests,
    states: &runtime_state::callbacks::Frame,
) -> R<()> {
    // Root motion may have moved or destroyed the character. Use its
    // current frame for the solve, then let explicit Avatar IK edit it.
    if req.feet
        && req.goals[..2].iter().any(Option::is_some)
        && e.world()?.objects.contains_key(&animator)
    {
        let s = new_stream(e, animator, 0.)?;
        let result = (|| {
            seed(e, s, req.goals)?;
            limbs::solve_clip_feet(e, s)?;
            apply(e, vm, s, 1., false)
        })();
        free_stream(e, s)?;
        result?;
    }
    run_with_states(e, vm, animator, &req.passes, req.goals, states)
}

pub(in crate::native::bind::animation) fn goal(e: &Engine, id: isize, i: usize) -> R<(Vec3, Quat)> {
    limbs::get(e, id, i, true)
}

pub(in crate::native::bind::animation) fn hint(e: &Engine, id: isize, i: usize) -> R<Vec3> {
    limbs::hint(e, id, i)
}

pub(in crate::native::bind::animation) fn bone(
    e: &Engine,
    id: isize,
    role: usize,
    q: Quat,
) -> R<()> {
    let (animator, go) = stream(e, id, |s| (s.animator, s.root))?;
    let Some(f) = runtime_state::avatar(e, animator)? else {
        return Ok(());
    };
    let Some(path) = runtime_state::bone_path(&f, role) else {
        return Ok(());
    };
    let Some(t) = ({
        let w = e.world()?;
        w.find_child(w.transform_of(go)?, path)
    }) else {
        return Ok(());
    };
    if !q.length_squared().is_finite() || q.length_squared() < 1e-12 {
        return Err(host("invalid local bone rotation"));
    }
    stream(e, id, |s| {
        let mut x = local_of(e, s, t)?;
        x.mask |= 2;
        x.rotation = q.normalize();
        s.trs.insert(t, x);
        Ok(())
    })?
}

fn deliver(e: &Engine, vm: &mut Runtime, go: i32, layer: usize) -> R<()> {
    let scripts = e.world()?.go(go)?.components.clone();
    for id in scripts {
        if !lifecycle::receives(e, id)? {
            continue;
        }
        let (ty, wrapper) = {
            let w = e.world()?;
            let o = w.obj(id)?;
            (o.ty.clone(), o.wrapper.object())
        };
        let Some(method) =
            crate::player_scene::event_message(vm, &ty, "OnAnimatorIK").map_err(anyhow_err)?
        else {
            continue;
        };
        let n = vm
            .assembly(method.assembly)?
            .method(method.token)?
            .signature
            .params
            .len();
        let args = [Value::Object(wrapper), Value::I32(layer as i32)];
        lifecycle::guarded(e, vm, "OnAnimatorIK", |vm| vm.invoke(method, &args[..=n]))?;
    }
    Ok(())
}

fn commit(e: &Engine, vm: &mut Runtime, s: isize, w: runtime_state::PassWrites) -> R<()> {
    if let Some(p) = w.body.0 {
        human_stream::set_position(e, s, true, p)?;
    }
    if let Some(q) = w.body.1 {
        human_stream::set_rotation(e, s, true, q)?;
    }
    human_stream::flush(e, s)?;
    for (i, (p, q, pw, rw)) in w.goals.into_iter().enumerate() {
        if p.is_some() || q.is_some() {
            limbs::set(e, s, i, true, p, q)?;
        }
        stream(e, s, |s| {
            if let Some(h) = &mut s.human {
                h.goals[i].position_weight = pw;
                h.goals[i].rotation_weight = rw;
                h.hints[i].1 = w.hints[i].1;
                if let Some(pos) = w.hints[i].0 {
                    h.hints[i].0 = pos;
                    h.hint_set[i] = true;
                }
            }
        })?;
    }
    let (p, [weight, body, head, eyes, clamp]) = w.look;
    if weight > 0. {
        stream(e, s, |s| {
            if let Some(h) = &mut s.human {
                h.look_at = (p, [clamp, weight * body, weight * head, weight * eyes]);
            }
        })?;
    }
    limbs::solve(e, s)?;
    apply(e, vm, s, 1., false)
}

pub(in crate::native::bind::animation) fn run(
    e: &Engine,
    vm: &mut Runtime,
    animator: i32,
    passes: &[usize],
    goals: Samples,
) -> R<()> {
    run_with_states(e, vm, animator, passes, goals, &Default::default())
}

fn run_with_states(
    e: &Engine,
    vm: &mut Runtime,
    animator: i32,
    passes: &[usize],
    goals: Samples,
    states: &runtime_state::callbacks::Frame,
) -> R<()> {
    if passes.is_empty()
        || !e.world()?.objects.contains_key(&animator)
        || !runtime_state::animator_is_human(e, animator)?
    {
        return Ok(());
    }
    let go = e.world()?.owner(animator)?;
    for &layer in passes {
        if !states.attached(e, animator)? { break; }
        let s = new_stream(e, animator, 0.)?;
        let result = (|| {
            seed(e, s, goals)?;
            runtime_state::begin_ik(e, animator, s)?;
            let delivered = deliver(e, vm, go, layer)
                .and_then(|()| states.pass(e, vm, animator, Some(layer)));
            let writes = runtime_state::end_ik(e, animator)?;
            if !delivered? || !e.world()?.objects.contains_key(&animator) {
                return Ok(());
            }
            commit(e, vm, s, writes)
        })();
        free_stream(e, s)?;
        result?;
        if !e.world()?.objects.contains_key(&animator) {
            break;
        }
    }
    Ok(())
}

#[test]
fn controller_foot_ik_follows_state_not_layer_pass() -> anyhow::Result<()> {
    use crate::animator::{Clip, StateChange};
    let e = crate::native::session::empty_engine("2019.4.9f1", [64, 64]);
    for pass in [false, true] {
        let instance = super::foot_tests::controller(Clip::default(), pass)?;
        let motion = instance.motion.clone();
        let id = 1;
        e.animators()?.instances.insert(id, instance);
        let check = |feet| -> anyhow::Result<()> {
            let request = plan(&e, id, &motion)?;
            assert_eq!(request.feet, feet);
            assert_eq!(request.passes, if pass { vec![0] } else { vec![] });
            Ok(())
        };
        check(false)?;
        assert!(e.animators()?.instances.get_mut(&id).unwrap().playback.play(&motion.controller, "2"));
        check(true)?;
        // A mixed pose does not justify applying a full-weight correction.
        assert!(e.animators()?.instances.get_mut(&id).unwrap().playback.change_state(
            &motion.controller,
            &|_| Some(1.),
            StateChange {
                hash: 1,
                layer: 0,
                time: 0.,
                fixed_time: true,
                fade: Some((1., 0.5)),
            },
        )?);
        check(false)?;
        assert!(e.animators()?.instances.get_mut(&id).unwrap().playback.play(&motion.controller, "2"));
        check(true)?;
    }
    Ok(())
}

#[test]
fn weighted_ports_request_each_ik_layer_once() {
    let input = |n: usize| Stream {
        human: Some(Box::default()),
        ik_layers: vec![n],
        ..Stream::default()
    };
    let mut result = Stream {
        human: Some(Box::default()),
        ..Stream::default()
    };
    let a = input(0);
    let b = input(2);
    limbs::mix(
        &mut result,
        [(&a, 0.5, false), (&a, 0.5, false), (&b, 0., false)].into_iter(),
        false,
    );
    assert_eq!(result.ik_layers, [0]);
    limbs::mix(
        &mut result,
        [(&a, 1., false), (&b, 1., false)].into_iter(),
        true,
    );
    assert_eq!(result.ik_layers, [0, 2]);
}

#[cfg(test)]
pub(super) fn verify(
    e: &Shared,
    vm: &mut Runtime,
    animator: i32,
    ids: &[i32],
    roles: [i32; 25],
) -> anyhow::Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_MODULES_2019")?);
    let scratch = std::path::PathBuf::from(std::env::var("UNITY_QA_STATE")?)
        .join(format!("animator-ik-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let source = scratch.join("IKReceiver.cs");
    std::fs::write(
        &source,
        r#"
using UnityEngine;
public sealed class IKReceiver: MonoBehaviour {
    public Animator target;
    public Vector3 hand, gaze;
    public Quaternion head;
    public int calls;
    public int index;
    void OnAnimatorIK(int layerIndex) {
        calls++;
        index = layerIndex;
        target.SetIKPositionWeight(AvatarIKGoal.RightHand, 1f);
        target.SetIKPosition(AvatarIKGoal.RightHand, hand);
        target.SetBoneLocalRotation(HumanBodyBones.Head,head);
        if (layerIndex == 3) {
            target.SetLookAtPosition(gaze);
            target.SetLookAtWeight(1f,0f,1f,0f,0f);
        }
    }
}
"#,
    )?;
    let built = std::process::Command::new("mcs")
        .current_dir(&scratch)
        .args([
            "-target:library",
            "-r:Facades/netstandard",
            "-out:IKReceiver.dll",
            "IKReceiver.cs",
        ])
        .arg(format!(
            "-r:{}",
            dir.join("UnityEngine.CoreModule.dll").display()
        ))
        .arg(format!(
            "-r:{}",
            dir.join("UnityEngine.AnimationModule.dll").display()
        ))
        .output()?;
    anyhow::ensure!(
        built.status.success(),
        "{} {}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    let dll = scratch.join("IKReceiver.dll");
    let probe = vm.load_assembly(&std::fs::read(&dll)?)?;
    std::fs::remove_file(source)?;
    std::fs::remove_file(dll)?;
    std::fs::remove_dir(scratch)?;
    let ty = vm.find_type(probe, "IKReceiver")?;
    let go = e.world()?.owner(animator)?;
    let listener = crate::native::bind::core::add_component(e, vm, go, &ty)?;
    let obj = e.world()?.wrapper(listener)?.as_object()?;
    vm.set_field(obj, "target", e.world()?.wrapper(animator)?)?;
    let hand = ids[roles[19] as usize];
    let arm = ids[roles[15] as usize];
    let head = ids[roles[11] as usize];
    let start = e.world()?.world_position(hand)?;
    let desired = start.lerp(e.world()?.world_position(arm)?, 0.18);
    let turn = Quat::from_rotation_y(-0.28);
    let p = e.layouts.new_vec3(vm, desired)?;
    let q = e.layouts.new_quat(vm, turn)?;
    vm.set_field(obj, "hand", p)?;
    vm.set_field(obj, "head", q)?;
    lifecycle::run_starts(e, vm)?;
    let check = |vm: &mut Runtime, expected| -> R<()> {
        assert_eq!(vm.get_field(obj, "calls")?.as_i32()?, expected);
        Ok(())
    };
    let s = new_stream(e, animator, 0.016)?;
    apply(e, vm, s, 1., true)?;
    check(vm, 0)?;
    stream(e, s, |s| s.ik_layers.push(0))?;
    apply(e, vm, s, 0., true)?;
    check(vm, 0)?;
    apply(e, vm, s, 1., true)?;
    check(vm, 1)?;
    assert_eq!(vm.get_field(obj, "index")?.as_i32()?, 0);
    assert!(e.world()?.world_position(hand)?.abs_diff_eq(desired, 1e-4));
    assert!(e.world()?.tr(head)?.rotation.dot(turn).abs() > 0.99999);
    let post = limbs::post_axis(&runtime_state::avatar(e, animator)?.unwrap(), 11)?;
    let forward = e.world()?.world_rotation(head)? * post * Vec3::NEG_Y;
    let goal = e.world()?.world_position(head)? + Quat::from_rotation_z(0.5) * forward * 3.;
    let target = e.layouts.new_vec3(vm, goal)?;
    vm.set_field(obj, "gaze", target)?;
    run(e, vm, animator, &[3], [None; 4])?;
    let turned = e.world()?.world_rotation(head)? * post * Vec3::NEG_Y;
    assert!(turned.dot((goal - e.world()?.world_position(head)?).normalize()) > 0.99999);
    assert!(e.world()?.world_position(hand)?.abs_diff_eq(desired, 1e-4));
    check(vm, 2)?;
    assert_eq!(vm.get_field(obj, "index")?.as_i32()?, 3);
    if let Kind::Script(script) = &mut e.world()?.obj_mut(listener)?.kind {
        script.enabled = false;
    }
    apply(e, vm, s, 1., true)?;
    check(vm, 2)?;
    free_stream(e, s)?;
    Ok(())
}
