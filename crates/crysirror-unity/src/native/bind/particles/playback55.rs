// SPDX-License-Identifier: MPL-2.0
//! Legacy player playback preserves the original managed delegate traversal.
//! A static mutator returns false to continue visiting children, while an
//! instance mutator returns void. Read both conventions from the declaration.
use super::*;

#[derive(Clone, Copy)]
enum Operation {
    Play,
    Stop,
    Pause,
    Clear,
    Alive,
}

const CALLS: &[(&str, Operation)] = &[
    ("Internal_Play", Operation::Play),
    ("Internal_Stop", Operation::Stop),
    ("Internal_Pause", Operation::Pause),
    ("Internal_Clear", Operation::Clear),
    ("Internal_IsAlive", Operation::Alive),
];

fn declared(
    vm: &Runtime,
    owner: &TypeHandle,
    name: &str,
    instance: bool,
    params: &[TypeSig],
    result: TypeSig,
) -> bool {
    let Ok(assembly) = vm.assembly(owner.assembly) else {
        return false;
    };
    let Ok(ty) = assembly.type_def(owner.token) else {
        return false;
    };
    let mut candidates = ty
        .methods
        .iter()
        .filter_map(|t| assembly.method(*t).ok())
        .filter(|m| {
            m.owner == owner.token
                && m.name == name
                && m.signature.has_this == instance
                && m.signature.params.len() == params.len()
                && m.body.is_none()
                && m.impl_flags == 0x1000
        });
    let Some(method) = candidates.next() else {
        return false;
    };
    if candidates.next().is_some() {
        return false;
    }
    if !instance {
        return crate::native::bind::matches_static_icall(method, params, &result);
    }
    let sig = &method.signature;
    method.flags & (0x10 | 0x0400 | 0x2000) == 0
        && !sig.explicit_this
        && sig.generic_arity == 0
        && sig.sentinel.is_none()
        && sig.calling_convention == 0
        && sig.params == params
        && sig.return_type == result
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Ok(Some(owner)) = e.managed_type_if_loaded(vm, PS) else {
        return;
    };
    let system = TypeSig::Class(owner.token);
    for &(name, op) in CALLS {
        let result = if matches!(op, Operation::Alive) {
            TypeSig::Bool
        } else {
            TypeSig::Void
        };
        if declared(vm, &owner, name, true, &[], result) {
            on(vm, e, PS, &[name], 0, false, move |e, _, a| {
                let id = component(e, &a[0])?;
                let stop = run(e, id, op, false)?;
                Ok(matches!(op, Operation::Alive).then_some(Value::I32(i32::from(stop))))
            });
        }
        let mut params = vec![system.clone()];
        if matches!(op, Operation::Stop)
            && let Ok(behavior) =
                vm.find_type(owner.assembly, "UnityEngine.ParticleSystemStopBehavior")
        {
            params.push(TypeSig::ValueType(behavior.token));
        }
        for n in 1..=params.len() {
            if !declared(vm, &owner, name, false, &params[..n], TypeSig::Bool) {
                continue;
            }
            on(vm, e, PS, &[name], n, true, move |e, _, a| {
                let id = component(e, &a[0])?;
                let discard = n == 2 && a[1].as_i32()? == 0;
                Ok(Some(Value::I32(i32::from(run(e, id, op, discard)?))))
            });
        }
    }
    let params = [system, TypeSig::R4, TypeSig::Bool, TypeSig::Bool];
    for (instance, args) in [
        (true, &params[1..3]),
        (false, &params[..3]),
        (false, &params[..]),
    ] {
        let result = if instance {
            TypeSig::Void
        } else {
            TypeSig::Bool
        };
        if !declared(vm, &owner, "Internal_Simulate", instance, args, result) {
            continue;
        }
        on(
            vm,
            e,
            PS,
            &["Internal_Simulate"],
            args.len(),
            !instance,
            move |e, vm, a| {
                let id = component(e, &a[0])?;
                let fixed = a.get(3).map(bool_arg).transpose()?.unwrap_or(false);
                simulate_system(e, vm, id, f32_arg(&a[1])?, bool_arg(&a[2])?, fixed)?;
                Ok((!instance).then_some(Value::I32(0)))
            },
        );
    }
}

fn component(e: &Engine, this: &Value) -> R<i32> {
    let world = e.world()?;
    let id = world.id(this)?;
    if world.obj(id)?.class != 198 {
        return Err(host("expected a live ParticleSystem component"));
    }
    Ok(id)
}

/// Whether traversal ends at this system.
fn run(e: &Engine, id: i32, op: Operation, discard: bool) -> R<bool> {
    match op {
        Operation::Play => play(e, id)?,
        Operation::Stop => stop(e, id, discard)?,
        Operation::Pause => pause(e, id)?,
        Operation::Clear => clear(e, id)?,
        Operation::Alive => return alive(e, id),
    }
    Ok(false)
}

fn play(e: &Engine, id: i32) -> R<()> {
    {
        let world = e.world()?;
        if !world.active_in_hierarchy(world.owner(id)?) {
            return Ok(());
        }
    }
    let now = e.clock()?.time;
    let speed = props::get_num(e, id, "simulationSpeed", 1.0)?;
    set_playback(e, id, |p| {
        if p.paused || p.legacy55_resume {
            p.origin = if speed.is_finite() && speed > 0.0 {
                now - f64::from(p.paused_time) / speed
            } else {
                now
            };
        } else if !p.playing {
            p.origin = now;
            p.paused_time = 0.0;
        }
        p.playing = true;
        p.paused = false;
        p.emitting = true;
        p.legacy55_resume = false;
    })
}

fn stop(e: &Engine, id: i32, discard: bool) -> R<()> {
    let time = sim_time(e, id)?;
    let keeps_particles = !discard && !live(e, id)?.is_empty();
    set_playback(e, id, |p| {
        // Stop does not reset this clock. A later Play can restart it.
        p.paused_time = time;
        p.emitting = false;
        p.playing = keeps_particles && p.playing;
        p.paused &= keeps_particles;
        // Stock StopEmitting can leave a live system paused. After Clear
        // stops it, a fresh Play restarts rather than using that paused time.
        p.legacy55_resume = false;
        if discard {
            p.restarts = p.restarts.wrapping_add(1);
        }
    })
}

fn pause(e: &Engine, id: i32) -> R<()> {
    let time = sim_time(e, id)?;
    set_playback(e, id, |p| {
        // Stock can pause even a stopped/inactive system.
        p.playing = true;
        p.paused = true;
        p.paused_time = time;
        p.legacy55_resume = true;
    })
}

fn clear(e: &Engine, id: i32) -> R<()> {
    let time = sim_time(e, id)?;
    set_playback(e, id, |p| {
        if !p.emitting {
            p.paused_time = time;
            p.playing = false;
            p.paused = false;
        }
        p.restarts = p.restarts.wrapping_add(1);
    })
}

fn alive(e: &Engine, id: i32) -> R<bool> {
    let p = playback(e, id)?;
    if p.paused {
        return Ok(true);
    }
    if p.emitting
        && (props::get_num(e, id, "looping", 1.0)? != 0.0
            || elapsed(e, id)? < props::get_num(e, id, "lengthInSec", 5.0)?)
    {
        return Ok(true);
    }
    Ok(!live(e, id)?.is_empty())
}

#[cfg(test)]
#[path = "playback55_tests.rs"]
mod tests;
