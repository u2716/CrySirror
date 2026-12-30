// SPDX-License-Identifier: MPL-2.0
//! Mono manual evaluator and offline Animator speed. The player
//! graph receives a caller-supplied delta and publishes this owner's pose
//! synchronously. It is not a step of the global frame or physics clock.
use super::{ANIMATOR, Engine, R, Runtime, Shared, Value, host, update};
use crate::{
    managed,
    native::{
        bind::props::{
            self,
            mono6::{component_receiver, matches_call},
        },
        loader,
        world::Kind,
    },
};
use crysirror_dotnet::clr::{metadata::TypeSig, runtime::MethodKey};

const CLASS: i32 = 95;

#[derive(Clone, Copy)]
enum Op {
    GetSpeed,
    SetSpeed,
    Defaults,
    Evaluate,
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Some(asm) = super::parameters::animator_module(vm, e) else {
        return;
    };
    let Ok(owner) = vm.find_type(asm, ANIMATOR) else {
        return;
    };
    let rebind = "Rebind_Injected";
    if let Ok(method) = vm.find_method(asm, ANIMATOR, rebind, 2)
        && vm.assembly(asm).and_then(|a| a.method(method.token)).is_ok_and(|m| {
            m.owner == owner.token && m.flags & 7 == 1
                && matches_call(m, &[TypeSig::I, TypeSig::Bool], &TypeSig::Void)
        })
        && !vm.has_any_binding(ANIMATOR, rebind, 2, true)
    {
        let e = e.clone();
        let owner = owner.clone();
        vm.bind(MethodKey::new(ANIMATOR, rebind, &["System.IntPtr", "System.Boolean"], true),
            move |vm, a| {
                let [ptr, Value::I32(write)] = a else {
                    return Err(host("wrong Animator.Rebind argument shape"));
                };
                let wrapper = component_receiver(&e, vm, &owner, CLASS, ptr)?;
                let id = e.world()?.id(&wrapper)?;
                super::rebind(&e, vm, id, *write != 0)?;
                Ok(None)
            });
    }
    for (op, name) in [
        (Op::GetSpeed, "get_speed_Injected"),
        (Op::SetSpeed, "set_speed_Injected"),
        (Op::Evaluate, "Update_Injected"),
        (Op::Defaults, "WriteDefaultValues_Injected"),
    ] {
        let (args, ret, labels): (&[TypeSig], TypeSig, &[&str]) = match op {
            Op::Defaults => (&[TypeSig::I], TypeSig::Void, &["System.IntPtr"]),
            Op::GetSpeed => (&[TypeSig::I], TypeSig::R4, &["System.IntPtr"]),
            _ => (
                &[TypeSig::I, TypeSig::R4],
                TypeSig::Void,
                &["System.IntPtr", "System.Single"],
            ),
        };
        let Ok(method) = vm.find_method(asm, ANIMATOR, name, args.len()) else {
            continue;
        };
        let Ok(m) = vm.assembly(asm).and_then(|a| a.method(method.token)) else {
            continue;
        };
        if m.name != name
            || m.owner != owner.token
            || m.flags & 7 != 1
            || !matches_call(m, args, &ret)
            || vm.has_any_binding(ANIMATOR, name, args.len(), true)
        {
            continue;
        }
        let e = e.clone();
        let owner = owner.clone();
        vm.bind(
            MethodKey::new(ANIMATOR, name, labels, true),
            move |vm, a| {
                let (ptr, f) = match (op, a) {
                    (Op::GetSpeed | Op::Defaults, [ptr]) => (ptr, None),
                    (Op::SetSpeed | Op::Evaluate, [ptr, Value::F32(f)]) => (ptr, Some(*f)),
                    _ => return Err(host("wrong exact Animator evaluation argument shape")),
                };
                let wrapper = component_receiver(&e, vm, &owner, CLASS, ptr)?;
                let id = e.world()?.id(&wrapper)?;
                if matches!(op, Op::Defaults) {
                    super::runtime_state::write_default_values(&e, vm, id)?;
                    return Ok(None);
                }
                let (speed, active) = {
                    let w = e.world()?;
                    let Kind::Component(c) = &w.obj(id)?.kind else {
                        return Err(host("Animator evaluation requires an owned component"));
                    };
                    (
                        c.fields.float("m_Speed").unwrap_or(1.) as f32,
                        w.go(c.go)?.scene != loader::ASSET_SCENE && w.active_in_hierarchy(c.go),
                    )
                };
                if matches!(op, Op::GetSpeed) {
                    return Ok(Some(Value::F32(speed)));
                }
                if matches!(op, Op::Evaluate) && !active {
                    return Ok(None);
                }
                if recorder_active(&e, id)? {
                    return Err(host(
                        "Animator evaluation requires verified recorder playback",
                    ));
                }
                let f = f.expect("exact argument match supplies one float");
                match op {
                    Op::SetSpeed => {
                        // All three offline branches store +0 for a negative or
                        // unordered value. Do not introduce +inf into scheduled
                        // evaluation, which cannot publish a finite curve pose.
                        if f == f32::INFINITY {
                            return Err(host("positive infinite Animator speed is unsupported"));
                        }
                        let value = if f > 0. { f } else { 0. };
                        props::update_fields(&e, id, |fields| {
                            props::set_field(
                                fields,
                                "m_Speed",
                                managed::Value::Float(f64::from(value)),
                            );
                        })?;
                    }
                    Op::Evaluate => {
                        if !f.is_finite() || f < 0. || !(f * speed).is_finite() || speed < 0. {
                            return Err(host("unsupported explicit Animator evaluation time"));
                        }
                        // Deliberately not a Behaviour.enabled check. The native
                        // manual route checks the owning GameObject's activity,
                        // unlike the automatically scheduled Animator frame.
                        update(&e, vm, id, f)?;
                    }
                    Op::GetSpeed | Op::Defaults => unreachable!(),
                }
                Ok(None)
            },
        );
    }
}

fn recorder_active(e: &Engine, id: i32) -> R<bool> {
    Ok(e.animators()?
        .extras
        .get(&id)
        .is_some_and(super::runtime_state::Extras::recorder_active))
}

#[cfg(test)]
#[path = "evaluation_mono_tests.rs"]
mod tests;
