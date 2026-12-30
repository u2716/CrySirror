// SPDX-License-Identifier: MPL-2.0
//! Rigidbody2D position/rotation setters act on the live physics pose.
//! MovePosition and MoveRotation instead supply targets to the next step.
use super::*;

fn set_pose(e: &Engine, id: i32, position: Option<Vec2>, angle: Option<f32>) -> R<()> {
    with_body(e, id, |s, h| {
        let h = h.ok_or_else(|| host("Rigidbody2D has no live pose"))?;
        let mut pose = s.world.state(h).map_err(anyhow_err)?.pose;
        if let Some(p) = position {
            pose.translation = p.extend(0.);
        }
        if let Some(a) = angle {
            pose.rotation = Quat::from_rotation_z(a);
        }
        s.world.set_pose(h, pose, true).map_err(anyhow_err)
    })
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        RB,
        &["set_position_Injected"],
        1,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            set_pose(e, id, Some(e.layouts.vec2(vm, &a[1])?), None)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        RB,
        &["set_rotation", "SetRotation_Angle"],
        1,
        false,
        |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            set_pose(e, id, None, Some(f32_arg(&a[1])?.to_radians()))?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        RB,
        &["SetRotation_Quaternion_Injected"],
        1,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            set_pose(e, id, None, Some(angle_of(e.layouts.quat(vm, &a[1])?)))?;
            Ok(None)
        },
    );
    for (name, world) in [
        ("get_centerOfMass_Injected", false),
        ("get_worldCenterOfMass_Injected", true),
    ] {
        on(vm, e, RB, &[name], 1, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let center = with_body(e, id, |s, h| {
                let h = h.ok_or_else(|| host("Rigidbody2D has no mass frame"))?;
                if world {
                    s.world.center_of_mass(h).map_err(anyhow_err)
                } else {
                    s.world.local_mass(h).map(|m| m.center).map_err(anyhow_err)
                }
            })?;
            e.layouts.put_vec2(vm, &a[1], center.truncate())?;
            Ok(None)
        });
    }
    on(
        vm,
        e,
        RB,
        &["set_centerOfMass_Injected"],
        1,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let center = e.layouts.vec2(vm, &a[1])?;
            if !center.is_finite() {
                return Err(host("Rigidbody2D center of mass must be finite"));
            }
            planar_mass::change(e, id, |mass| mass.center_override = Some(center))?;
            Ok(None)
        },
    );
}
