// SPDX-License-Identifier: MPL-2.0
//! JointBreakAction2D is applied after OnJointBreak2D. Keep both the native
//! link and the managed component alive until the callback has had a chance
//! to inspect the exact reaction that exceeded the threshold.
use super::*;
use crate::native::{bind::{contacts, core}, lifecycle};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    CallbackOnly,
    Disable,
    Destroy,
}

fn action(value: Option<i64>) -> R<Option<Action>> {
    // UnityEngine.Physics2DModule 2023.2 and 6000.7 enum literals.
    // Before breakAction, Unity always destroyed the component.
    Ok(match value {
        Some(0) => None,
        Some(1) => Some(Action::CallbackOnly),
        Some(2) => Some(Action::Disable),
        Some(3) | None => Some(Action::Destroy),
        _ => return Err(host("unknown JointBreakAction2D")),
    })
}

fn exceeds(force: Vec2, torque: f32, limits: [f32; 2]) -> bool {
    force.length() > limits[0] || torque.abs() > limits[1]
}

pub(in super::super) fn collect(w: &World, s: &Sim) -> R<Vec<i32>> {
    let mut broken = Vec::new();
    for (&id, link) in &s.fixed_joints {
        let Kind::Component(c) = &w.obj(id)?.kind else { continue };
        let limits = ["m_BreakForce", "m_BreakTorque"].map(|k| c.fields.float(k).unwrap_or(f64::INFINITY) as f32);
        if limits.iter().all(|x| x.is_infinite()) { continue; }
        if action(c.fields.int("m_BreakAction"))?.is_none() { continue; }
        let (force, torque) = last_reaction(s, link)?;
        if exceeds(force, torque, limits) { broken.push(id); }
    }
    Ok(broken)
}

pub(in super::super) fn dispatch(e: &Engine, vm: &mut Runtime, broken: Vec<i32>) -> R<()> {
    for id in broken {
        let notify = {
            let w = e.world()?;
            match w.objects.get(&id).map(|o| &o.kind) {
                Some(Kind::Component(c)) if action(c.fields.int("m_BreakAction"))?.is_some() =>
                    Some((c.go, w.wrapper(id)?)),
                _ => None,
            }
        };
        // No sim/world guard across script execution. The listener may
        // read reactions, remove other joints, or destroy itself.
        if let Some((go, joint)) = notify {
            contacts::deliver(e, vm, go, "OnJointBreak2D", &joint)?;
        }
        // Joint2D.breakAction explicitly permits switching action inside
        // OnJointBreak2D. Resolve it again after all listeners have run.
        let final_action = {
            let w = e.world()?;
            match w.objects.get(&id).map(|o| &o.kind) {
                Some(Kind::Component(c)) => match action(c.fields.int("m_BreakAction"))? {
                    None | Some(Action::CallbackOnly) => continue,
                    other => other,
                },
                _ => None,
            }
        };
        if let Some(s) = sim(e)?.as_mut() { disconnect(s, id)?; }
        match final_action {
            Some(Action::Disable) => core::set_behaviour_enabled(e, vm, id, false, true)?,
            Some(Action::Destroy) => lifecycle::destroy_now(e, vm, id)?,
            Some(Action::CallbackOnly) => unreachable!(),
            None => {} // Already destroyed by another callback.
        }
    }
    Ok(())
}

#[test]
fn physics2d_joint_break_uses_magnitude_strict_limit_and_legacy_destroy() {
    let force = Vec2::new(3., -4.);
    assert!(!exceeds(force, -2., [5., 2.]));
    assert!(exceeds(force, 0., [4.99, f32::INFINITY]));
    assert!(exceeds(Vec2::ZERO, -2.01, [f32::INFINITY, 2.]));
    assert_eq!(action(None).unwrap(), Some(Action::Destroy));
    assert_eq!(action(Some(0)).unwrap(), None);
    assert_eq!(action(Some(1)).unwrap(), Some(Action::CallbackOnly));
    assert_eq!(action(Some(2)).unwrap(), Some(Action::Disable));
    assert_eq!(action(Some(3)).unwrap(), Some(Action::Destroy));
    assert!(action(Some(4)).is_err());
}
