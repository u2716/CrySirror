// SPDX-License-Identifier: MPL-2.0
//! 2022.3.62f3 Linux Mono, ArticulationBody::GetJointForcesForAcceleration.
//! d1f105 checks the receiving link's DOF. d1f239 copies the articulation
//! cache except forces, then d1f290..d1f305 replaces the first N accelerations
//! and returns the first N generalized forces (no per-link pointer offset).
//! PxArticulationReducedCoordinate::computeJointForce has no gravity, velocity
//! or external force terms. Floating roots must balance the whole tree.
use super::*;
use glam::Mat3;

pub(super) fn solver_tree(e: &Engine, vm: &mut Runtime, id: i32) -> R<(bool, Vec<LinkKinematics>)> {
    let (fixed, order) = {
        let w = e.world()?;
        let all = links(&w, id)?;
        let root = *all.first().ok_or_else(|| host("empty articulation"))?;
        let mut indices = std::collections::HashMap::new();
        let mut order = Vec::with_capacity(all.len());
        for link in all {
            let parent = joints::parent_link(&w, w.owner(link)?)?
                .map(|parent| {
                    indices
                        .get(&parent)
                        .copied()
                        .ok_or_else(|| host("missing articulation parent"))
                })
                .transpose()?;
            indices.insert(link, order.len());
            order.push((link, parent));
        }
        (kinematic(&w, root)?, order)
    };
    joints::with_joints(e, vm, |sim| {
        let mut nodes = Vec::with_capacity(order.len());
        for (id, parent) in order {
            let b = sim
                .bodies
                .get(&id)
                .ok_or_else(|| host("inactive articulation body"))?;
            let state = sim.world.state(b.handle).map_err(anyhow_err)?;
            let body = state.pose;
            let local = sim.world.local_mass(b.handle).map_err(anyhow_err)?;
            let axes = Mat3::from_quat(body.rotation * local.inertia_rotation);
            let frame = if parent.is_some() {
                let link = sim
                    .joints
                    .get(&id)
                    .ok_or_else(|| host("inactive articulation joint"))?;
                joints::compose(body, link.frames[0])
            } else {
                body
            };
            nodes.push(LinkKinematics {
                id,
                parent,
                pos: body.translation + body.rotation * local.center,
                mass: local.mass,
                linear: state.linear_velocity,
                angular: state.angular_velocity,
                gravity_scale: b.desc.gravity_scale,
                inertia: axes * Mat3::from_diagonal(local.inertia) * axes.transpose(),
                anchor: frame.translation,
                rot: frame.rotation,
                axes: freedoms(e, id)?,
            });
        }
        Ok((fixed, nodes))
    })
}

fn forces(fixed: bool, nodes: &[LinkKinematics], input: &[f32]) -> R<Vec<f32>> {
    let (_, cols, j) = compute_jacobian(fixed, nodes);
    let offset = if fixed { 0 } else { 6 };
    if cols != offset + input.len() {
        return Err(host("articulation cache size changed"));
    }
    let tracked = &nodes[usize::from(fixed)..];
    let column = |i: usize, c: usize| {
        let at = |r: usize| j[(i * 6 + r) * cols + offset + c];
        (
            Vec3::new(at(0), at(1), at(2)),
            Vec3::new(at(3), at(4), at(5)),
        )
    };
    let mut loads = vec![(Vec3::ZERO, Vec3::ZERO); nodes.len()];
    for (i, node) in tracked.iter().enumerate() {
        let (mut linear, mut angular) = (Vec3::ZERO, Vec3::ZERO);
        for (c, &v) in input.iter().enumerate() {
            let (l, a) = column(i, c);
            linear += l * v;
            angular += a * v;
        }
        loads[i + usize::from(fixed)] = (node.mass * linear, node.inertia * angular);
    }
    project(fixed, nodes, loads)
}

/// Convert world-space forces and torques about the link centres into
/// reduced coordinates. Only joint DOFs belong in the returned list.
pub(super) fn project(
    fixed: bool,
    nodes: &[LinkKinematics],
    mut loads: Vec<(Vec3, Vec3)>,
) -> R<Vec<f32>> {
    if !fixed {
        let tracked = nodes;
        // Eliminate the six unactuated coordinates about the combined COM,
        // where the translation and rotation blocks are independent.
        let mass: f32 = tracked.iter().map(|n| n.mass).sum();
        if mass <= 0. {
            return Err(host("articulation has no mass"));
        }
        let center = tracked.iter().map(|n| n.mass * n.pos).sum::<Vec3>() / mass;
        let (mut net, mut moment, mut inertia) = (Vec3::ZERO, Vec3::ZERO, Mat3::ZERO);
        for (node, &(force, torque)) in tracked.iter().zip(&loads) {
            let r = node.pos - center;
            net += force;
            moment += torque + r.cross(force);
            let rr = Mat3::from_cols(r * r.x, r * r.y, r * r.z);
            inertia += node.inertia + (Mat3::IDENTITY * r.length_squared() - rr) * node.mass;
        }
        let correction = if moment == Vec3::ZERO {
            Vec3::ZERO
        } else {
            if inertia.determinant() <= 0. {
                return Err(host("singular floating articulation inertia"));
            }
            -(inertia.inverse() * moment)
        };
        for (node, (force, torque)) in tracked.iter().zip(&mut loads) {
            *force += node.mass * (correction.cross(node.pos - center) - net / mass);
            *torque += node.inertia * correction;
        }
    }
    // J^T times the spatial loads, accumulating each subtree at its parent.
    let mut result = Vec::new();
    for (i, node) in nodes.iter().enumerate().rev() {
        let (force, torque) = loads[i];
        let at_joint = torque + (node.pos - node.anchor).cross(force);
        for &axis in node.axes.iter().rev() {
            let direction = node.rot * [Vec3::X, Vec3::Y, Vec3::Z][axis % 3];
            result.push(direction.dot(if axis < 3 { force } else { at_joint }));
        }
        if let Some(parent) = node.parent {
            loads[parent].0 += force;
            loads[parent].1 += torque + (node.pos - nodes[parent].pos).cross(force);
        }
    }
    result.reverse();
    Ok(result)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let command = "GetJointForcesForAcceleration_Injected";
    let Some(receiver) = modern::receiver(vm, e, command, 2) else {
        return;
    };
    let per_link = receiver == modern::Receiver::Handle;
    modern::link_call(vm, e, command, 2, move |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let input = get_reduced(e, vm, &a[1])?;
        let dofs = freedoms(e, id)?.len();
        if input.len() != dofs || input.is_empty() {
            if input.len() != dofs {
                e.warn(format!(
                    "GetJointForcesForAcceleration expected {dofs} DOFs, got {}",
                    input.len()
                ));
            }
            put_reduced(e, vm, &a[2], &[])?;
            return Ok(None);
        }
        let mut cache = acceleration::read_cache(e, vm, id, true, false)?;
        if cache.is_empty() {
            put_reduced(e, vm, &a[2], &[])?;
            return Ok(None);
        }
        let offset = if per_link {
            let order = links(&*e.world()?, id)?;
            let mut start = 0;
            for link in order.into_iter().take_while(|&link| link != id) {
                start += freedoms(e, link)?.len();
            }
            start
        } else {
            0
        };
        let range = offset..offset + dofs;
        let Some(prefix) = cache.get_mut(range.clone()) else {
            return Err(host("articulation cache is shorter than the inbound joint"));
        };
        prefix.copy_from_slice(&input);
        let (fixed, nodes) = solver_tree(e, vm, id)?;
        let output = forces(fixed, &nodes, &cache)?;
        // The Linux command implementation changed from 2022.3:
        // 2023.2 10bcd4c..10bcda2 and 6000.7 127669a..12766f2
        // copy into the link's acceleration slice (+20), compute joint
        // forces, look up the force slice (+30), but the final memcpy
        // still reads r13, the first slice. Neither cache is committed.
        let result = if per_link {
            &cache[range]
        } else {
            &output[..dofs]
        };
        put_reduced(e, vm, &a[2], result)?;
        Ok(None)
    });
}
