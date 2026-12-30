// SPDX-License-Identifier: MPL-2.0
//! Script-visible sleep and velocity transitions on the live Rigidbody2D.
//! Only a scripted move for this step uses a position-based kinematic actor.
//! A velocity-based actor integrates its velocity on every subsequent step.
use super::*;
use crate::native::bind::{native_entries, props};

pub(super) fn body_type(f: &managed::Fields) -> i64 {
    f.int("m_BodyType")
        .unwrap_or_else(|| i64::from(f.bool("m_IsKinematic") == Some(true)))
}

// Preserve the order of back-to-back changes, even without intervening
// script reads. Do not create an actor solely for a serialized field write.
pub(super) fn refresh_if_live(e: &Engine, id: i32) -> R<()> {
    let mut slot = sim(e)?;
    if slot.as_ref().is_some_and(|s| s.bodies.contains_key(&id)) {
        let dt = e.clock()?.fixed_delta;
        prepare(&mut slot, e, dt, false)?;
    }
    Ok(())
}

pub(super) fn kind(body_type: i64, move_target: bool) -> R<BodyKind> {
    match body_type {
        0 => Ok(BodyKind::Dynamic),
        1 if move_target => Ok(BodyKind::KinematicPosition),
        1 => Ok(BodyKind::KinematicVelocity),
        2 => Ok(BodyKind::Fixed),
        _ => Err(host("unknown RigidbodyType2D")),
    }
}

pub(super) fn may_sleep(f: &managed::Fields) -> R<bool> {
    match f.int("m_SleepingMode") {
        Some(0) => Ok(false), // RigidbodySleepMode2D.NeverSleep
        Some(1 | 2) | None => Ok(true),
        _ => Err(host("unknown RigidbodySleepMode2D")),
    }
}

pub(super) fn projected(desc: &BodyDesc, mut velocity: Vec2, mut spin: f32) -> (Vec2, f32) {
    if desc.kind == BodyKind::Fixed {
        return (Vec2::ZERO, 0.);
    }
    if desc.locked_translation[0] {
        velocity.x = 0.;
    }
    if desc.locked_translation[1] {
        velocity.y = 0.;
    }
    if desc.locked_rotation[2] {
        spin = 0.;
    }
    (velocity, spin)
}

// Locked axes affect impulses in the solver. Explicitly written velocities
// and velocities retained across a change of body type need the same axes.
pub(super) fn reconcile(
    world: &mut PhysicsWorld,
    h: BodyHandle,
    old: &BodyDesc,
    new: &BodyDesc,
) -> R<()> {
    if old.kind == new.kind
        && old.locked_translation == new.locked_translation
        && old.locked_rotation == new.locked_rotation
    {
        return Ok(());
    }
    let state = world.state(h).map_err(anyhow_err)?;
    let v = state.linear_velocity.truncate();
    let w = state.angular_velocity.z;
    // A one-step target's derived contact velocity must not become a
    // persistent drive when the body returns to velocity integration.
    let next = if matches!(old.kind, BodyKind::KinematicPosition | BodyKind::Fixed)
        && new.kind != old.kind
    {
        (Vec2::ZERO, 0.)
    } else {
        projected(new, v, w)
    };
    if (v, w) != next {
        world
            .set_velocity(h, next.0.extend(0.), Vec3::Z * next.1, false)
            .map_err(anyhow_err)?;
    }
    Ok(())
}

pub(super) fn constrain_pending(p: &mut Pending, desc: &BodyDesc) {
    // A load submitted to a kinematic body must not be replayed if the
    // script switches it to dynamic before stepping.
    if desc.kind != BodyKind::Dynamic {
        p.force = Vec2::ZERO;
        p.force_at.clear();
        p.moment = 0.;
        p.impulse = Vec2::ZERO;
        p.at.clear();
        p.torque = 0.;
    }
    if let Some(v) = p.velocity {
        p.velocity = Some(projected(desc, v, 0.).0);
    }
    if let Some(w) = p.angular {
        p.angular = Some(projected(desc, Vec2::ZERO, w).1);
    }
}

pub(super) fn enqueue(e: &Engine, id: i32, edit: impl FnOnce(&mut Pending)) -> R<()> {
    with_body(e, id, |s, h| {
        let h = h.ok_or_else(|| host("Rigidbody2D has no live physics actor"))?;
        let desc = &s.bodies[&id].desc;
        if !desc.enabled || desc.kind == BodyKind::Fixed {
            return Ok(());
        }
        let p = s.pending.entry(id).or_default();
        edit(p);
        constrain_pending(p, desc);
        let driven = p.velocity.is_some_and(|v| v != Vec2::ZERO)
            || p.angular.is_some_and(|w| w != 0.)
            || p.position.is_some()
            || p.rotation.is_some();
        let loaded = desc.kind == BodyKind::Dynamic
            && (p.force != Vec2::ZERO
                || p.impulse != Vec2::ZERO
                || p.torque != 0.
                || p.moment != 0.
                || p.at
                    .iter()
                    .chain(&p.force_at)
                    .any(|(f, _)| *f != Vec2::ZERO));
        if driven || loaded {
            s.world.wake(h).map_err(anyhow_err)?;
        }
        Ok(())
    })
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if let Ok(owner) = e.managed_type(vm, RB) {
        // Older assemblies expose a real Boolean internal call. Managed
        // isKinematic setters instead emit 0/1 and call set_bodyType.
        for (name, legacy) in [("set_isKinematic", true), ("set_bodyType", false)] {
            if native_entries(vm, owner.assembly, RB, name, 1).is_empty() {
                continue;
            }
            on(vm, e, RB, &[name], 1, false, move |e, _, a| {
                let id = e.world()?.id(&a[0])?;
                let value = if legacy {
                    i64::from(bool_arg(&a[1])?)
                } else {
                    i64::from(a[1].as_i32()?)
                };
                kind(value, false)?;
                props::update_fields(e, id, |f| {
                    if legacy && f.int("m_BodyType").is_none() {
                        props::set_field(f, "m_IsKinematic", managed::Value::Bool(value == 1));
                    } else {
                        props::set_field(f, "m_BodyType", managed::Value::Int(value));
                    }
                })?;
                refresh_if_live(e, id)?;
                Ok(None)
            });
        }
        if !native_entries(vm, owner.assembly, RB, "get_bodyType", 0).is_empty() {
            on(vm, e, RB, &["get_bodyType"], 0, false, |e, _, a| {
                let id = e.world()?.id(&a[0])?;
                let t = props::with_fields(e, id, |f, _| body_type(f))?;
                Ok(Some(Value::I32(t as i32)))
            });
        }
        if !native_entries(vm, owner.assembly, RB, "set_constraints", 1).is_empty() {
            on(vm, e, RB, &["set_constraints"], 1, false, |e, _, a| {
                let id = e.world()?.id(&a[0])?;
                let bits = i64::from(a[1].as_i32()?);
                auto::store(e, RB, Some(id), "m_Constraints", managed::Value::Int(bits))?;
                refresh_if_live(e, id)?;
                Ok(None)
            });
        }
    }
    for (name, sleep) in [("Sleep", true), ("WakeUp", false)] {
        on(vm, e, RB, &[name], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            with_body(e, id, |s, h| {
                let h = h.ok_or_else(|| host("Rigidbody2D has no live physics actor"))?;
                if sleep {
                    s.world.sleep(h).map_err(anyhow_err)?;
                    s.pending.remove(&id);
                } else {
                    s.world.wake(h).map_err(anyhow_err)?;
                }
                Ok(None)
            })
        });
    }
    for (name, sleeping) in [("IsSleeping", true), ("IsAwake", false)] {
        on(vm, e, RB, &[name], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            with_body(e, id, |s, h| {
                let h = h.ok_or_else(|| host("Rigidbody2D has no live physics actor"))?;
                Ok(boolean(
                    s.world.state(h).map_err(anyhow_err)?.sleeping == sleeping,
                ))
            })
        });
    }
}

#[cfg(test)]
#[path = "body_lifecycle_tests.rs"]
mod tests;
