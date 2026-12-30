// SPDX-License-Identifier: MPL-2.0
//! Rigidbody and ArticulationBody expose identical handle-only commands.
//! Preserve the original MarshalNotNull wrappers and validate the owner at
//! the InternalCall boundary.
use super::*;
use crate::native::{
    bind::{matches_static_icall, props},
    world::ARTICULATION,
};
use crysirror_dotnet::clr::metadata::TypeSig;

#[derive(Clone, Copy)]
enum Command {
    Publish,
    ClearForce,
    ClearTorque,
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (class, owner) in [(54, OWNER), (ARTICULATION, articulation::BODY)] {
        let Ok(ty) = e.managed_type(vm, owner) else {
            continue;
        };
        for (name, command) in [
            ("PublishTransform_Injected", Command::Publish),
            ("ClearForce_Injected", Command::ClearForce),
            ("ClearTorque_Injected", Command::ClearTorque),
        ] {
            if !vm
                .find_method(ty.assembly, owner, name, 1)
                .and_then(|h| vm.assembly(ty.assembly)?.method(h.token))
                .is_ok_and(|m| {
                    m.owner == ty.token && matches_static_icall(m, &[TypeSig::I], &TypeSig::Void)
                })
            {
                continue;
            }
            let (e, ty) = (e.clone(), ty.clone());
            vm.bind_named(owner, name, 1, true, move |vm, a| {
                let receiver = props::mono6::component_receiver(&e, vm, &ty, class, &a[0])?;
                let id = e.world()?.id(&receiver)?;
                match command {
                    Command::Publish => publish(&e, id)?,
                    Command::ClearForce | Command::ClearTorque => {
                        let angular = matches!(command, Command::ClearTorque);
                        access(&e, vm, id, |world, body, pending| {
                            let center = world.center_of_mass(body.handle).map_err(anyhow_err)?;
                            let mass = world.local_mass(body.handle).map_err(anyhow_err)?.mass;
                            clear(pending, id, center, mass, angular);
                            Ok(())
                        })?;
                    }
                }
                Ok(None)
            });
        }
    }
}

// Transform::SetPositionAndRotationIgnoringSpecificSystems, c7af90 and
// 228fbb0. Do not synchronize Transform edits back into the solver first.
fn publish(e: &Engine, id: i32) -> R<()> {
    let mut slot = lock(e)?;
    let Some(sim) = slot.as_mut() else {
        return Ok(());
    };
    let Some(body) = sim.bodies.get_mut(&id) else {
        return Ok(());
    };
    let pose = sim.world.state(body.handle).map_err(anyhow_err)?.pose;
    let mut w = e.world()?;
    w.set_world_position(body.transform, pose.translation)?;
    w.set_world_rotation(body.transform, pose.rotation)?;
    body.published = pose;
    Ok(())
}

// 228ad30/228ada0 issue distinct linear/angular clear commands
// 1c000013/1c000014. A force applied off-centre contributes to both.
fn clear(pending: &mut Vec<(i32, Effort)>, id: i32, center: Vec3, mass: f32, angular: bool) {
    pending.retain_mut(|(owner, f)| {
        if *owner != id {
            return true;
        }
        if !f.torque
            && let Some(point) = f.position.take()
        {
            if angular {
                return true;
            }
            let mut moment = (point - center).cross(f.vector);
            if matches!(f.mode, 2 | 5) {
                moment *= mass;
                f.mode = if f.mode == 2 { 1 } else { 0 };
            }
            f.torque = true;
            f.vector = moment;
            return moment != Vec3::ZERO;
        }
        f.torque != angular
    });
}

#[test]
fn clearing_one_channel_preserves_the_other_and_unrelated_bodies() {
    let applied = Effort {
        vector: Vec3::Y,
        mode: 2,
        torque: false,
        position: Some(Vec3::X * 3.),
    };
    let mut pending = vec![(4, applied), (9, applied)];
    clear(&mut pending, 4, Vec3::X, 5., false);
    assert_eq!(pending.len(), 2);
    assert!(pending[0].1.torque);
    assert_eq!(pending[0].1.mode, 1);
    assert_eq!(pending[0].1.vector, Vec3::Z * 10.);
    assert_eq!(pending[1].1.position, applied.position);
    clear(&mut pending, 4, Vec3::X, 5., true);
    assert_eq!(pending.len(), 1);
    clear(&mut pending, 9, Vec3::X, 5., true);
    assert_eq!(pending[0].1.position, None);
    assert_eq!(pending[0].1.vector, Vec3::Y);
    clear(&mut pending, 9, Vec3::X, 5., false);
    assert!(pending.is_empty());
}
