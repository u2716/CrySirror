// SPDX-License-Identifier: MPL-2.0
//! Agent motion is simulated on the floor, but the public coordinates are
//! at the transform pivot. The agent's up axis belongs to the placed data
//! or the current link, independently of whether the transform follows it.
use super::*;

pub(super) fn basis(e: &Engine, id: i32, at: Vec3, link: Option<i32>) -> R<Quat> {
    let height = num(e, id, "m_Height", 2.)?.max(0.1);
    baked::agent_basis(e, at, height, agent_type(e, id)?, areas(e, id)?, link)
}

// UnityPlayer Windows 2019.4, get/set_nextPosition (A09E40/A0BAA0)
// add/subtract the same up * baseOffset * worldScale.y vector.
pub(super) fn offset(e: &Engine, id: i32, at: Vec3) -> R<Vec3> {
    let link = data(e)?
        .agent_runtime
        .agents
        .get(&id)
        .and_then(|s| s.crossing)
        .map(|l| l.handle);
    offset_at(e, id, at, link)
}

pub(super) fn offset_at(e: &Engine, id: i32, at: Vec3, link: Option<i32>) -> R<Vec3> {
    let base = num(e, id, "m_BaseOffset", 0.)?;
    if base == 0. {
        return Ok(Vec3::ZERO);
    }
    let up = basis(e, id, at, link)? * Vec3::Y;
    let tr = transform(e, id)?;
    let world = e.world()?;
    // Project the full scaled matrix onto the rotation-only local Y axis.
    // Multiplying local scales along a rotated non-uniform hierarchy is wrong.
    let scale_y = world
        .world_matrix(tr)?
        .y_axis
        .truncate()
        .dot(world.world_rotation(tr)? * Vec3::Y);
    Ok(up * (base * scale_y))
}

// Axis alignment and turning are independent bits (A0CAFC and A0D258).
// Apply the shortest tilt first, then a speed-limited turn about the resulting
// up vector. A 180-degree reversal must not flip the character upside down.
fn rotation(current: Quat, axis: Vec3, s: &AgentState, max_turn: f32) -> Quat {
    let mut q = current;
    let old = current * Vec3::Y;
    if s.update_up_axis && old.distance_squared(axis) > 1e-12 {
        let tilt = if old.dot(axis) < -0.999999 {
            Quat::from_axis_angle(current * Vec3::Z, std::f32::consts::PI)
        } else {
            Quat::from_rotation_arc(old, axis)
        };
        q = (tilt * current).normalize();
    }
    if s.update_rotation && max_turn > 0. {
        let local = q.conjugate() * s.velocity;
        if local.x * local.x + local.z * local.z > 1e-6 {
            let yaw = local.x.atan2(local.z).clamp(-max_turn, max_turn);
            q = (q * Quat::from_rotation_y(yaw)).normalize();
        }
    }
    q
}

pub(super) fn align(e: &Engine, id: i32, s: &AgentState, up: Vec3, turn: f32) -> R<()> {
    if !s.update_rotation && !s.update_up_axis {
        return Ok(());
    }
    let tr = transform(e, id)?;
    let mut world = e.world()?;
    let current = world.world_rotation(tr)?;
    let result = rotation(current, up, s, turn);
    if result != current {
        world.set_world_rotation(tr, result)?;
    }
    Ok(())
}

#[test]
fn tilt_and_turn_are_independent_even_when_stationary_or_reversing() {
    let mut s = AgentState {
        update_rotation: false,
        ..Default::default()
    };
    let tilted = rotation(Quat::IDENTITY, Vec3::X, &s, 0.);
    assert!((tilted * Vec3::Y).abs_diff_eq(Vec3::X, 1e-5));
    assert!((tilted * Vec3::Z).abs_diff_eq(Vec3::Z, 1e-5));
    s.update_up_axis = false;
    s.update_rotation = true;
    s.velocity = Vec3::NEG_Z;
    let half = rotation(tilted, Vec3::Y, &s, std::f32::consts::FRAC_PI_2);
    assert!((half * Vec3::Z).dot(Vec3::Y).abs() > 0.9999);
    let end = rotation(half, Vec3::Y, &s, 4.);
    assert!((end * Vec3::Y).abs_diff_eq(Vec3::X, 1e-5));
    assert!((end * Vec3::Z).abs_diff_eq(Vec3::NEG_Z, 1e-5));
}
