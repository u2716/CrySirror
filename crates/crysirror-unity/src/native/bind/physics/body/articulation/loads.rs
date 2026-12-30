// SPDX-License-Identifier: MPL-2.0
//! Inverse dynamics queries return the generalized forces needed to balance
//! one term at a time. Queries do not consume the step's queued impulses.
use super::*;

type Load = (Vec3, Vec3);

fn gravity(nodes: &[LinkKinematics], g: Vec3) -> Vec<Load> {
    nodes
        .iter()
        .map(|n| (-g * (n.mass * n.gravity_scale), Vec3::ZERO))
        .collect()
}

fn external(nodes: &[LinkKinematics], pending: &[(i32, Effort)], step: f32) -> R<Vec<Load>> {
    if !(step.is_finite() && step > 0.) {
        return Err(host("GetJointExternalForces requires a positive step"));
    }
    let indices: std::collections::HashMap<_, _> =
        nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
    let mut loads = vec![(Vec3::ZERO, Vec3::ZERO); nodes.len()];
    for (owner, effort) in pending {
        let Some(&index) = indices.get(owner) else {
            continue;
        };
        let node = &nodes[index];
        let (force, torque) = events::applied_load(effort, node.pos, node.mass, node.inertia, step);
        loads[index].0 -= force;
        loads[index].1 -= torque;
    }
    Ok(loads)
}

/// Transport accelerations down the tree at zero joint acceleration.
/// All velocities and inertia tensors are expressed in world axes at COM.
fn coriolis(nodes: &[LinkKinematics]) -> Vec<Load> {
    let mut accelerations = Vec::<Load>::with_capacity(nodes.len());
    let mut loads = Vec::with_capacity(nodes.len());
    for node in nodes {
        let (a, alpha) = if let Some(parent) = node.parent {
            let p = &nodes[parent];
            let (a0, alpha0) = accelerations[parent];
            let r = node.anchor - p.pos;
            let arm = node.pos - node.anchor;
            let slide = node.linear - node.angular.cross(arm) - p.linear - p.angular.cross(r);
            let alpha = alpha0 + p.angular.cross(node.angular);
            let a = a0
                + alpha0.cross(r)
                + p.angular.cross(p.angular.cross(r))
                + 2. * p.angular.cross(slide)
                + alpha.cross(arm)
                + node.angular.cross(node.angular.cross(arm));
            (a, alpha)
        } else {
            (Vec3::ZERO, Vec3::ZERO)
        };
        accelerations.push((a, alpha));
        let torque = node.inertia * alpha + node.angular.cross(node.inertia * node.angular);
        loads.push((node.mass * a, torque));
    }
    loads
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (name, arity) in [
        ("GetJointGravityForces", 1),
        ("GetJointCoriolisCentrifugalForces", 1),
        ("GetJointExternalForces", 2),
    ] {
        on(vm, e, BODY, &[name], arity, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let (fixed, nodes) = inverse::solver_tree(e, vm, id)?;
            let loads = match name {
                "GetJointGravityForces" => gravity(&nodes, physics_gravity(e)),
                "GetJointCoriolisCentrifugalForces" => coriolis(&nodes),
                _ => {
                    let guard = lock(e)?;
                    let sim = guard
                        .as_ref()
                        .ok_or_else(|| host("missing articulation world"))?;
                    external(&nodes, &sim.pending, f32_arg(&a[2])?)?
                }
            };
            let forces = inverse::project(fixed, &nodes, loads)?;
            let count = forces.len();
            vm.list_assign(
                a[1].as_object()?,
                forces.into_iter().map(Value::F32).collect(),
            )?;
            Ok(Some(Value::I32(count as i32)))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(id: i32, parent: Option<usize>, pos: Vec3, axes: Vec<usize>) -> LinkKinematics {
        LinkKinematics {
            id,
            parent,
            axes,
            pos,
            anchor: pos,
            mass: 2.,
            inertia: glam::Mat3::IDENTITY,
            rot: glam::Quat::IDENTITY,
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
            gravity_scale: 1.,
        }
    }

    #[test]
    fn off_center_impulse_propagates_to_ancestors_without_draining() {
        let nodes = [
            link(1, None, Vec3::ZERO, vec![]),
            link(2, Some(0), Vec3::ZERO, vec![5]),
            link(3, Some(1), Vec3::X, vec![1]),
        ];
        let pending = [(
            3,
            Effort {
                vector: Vec3::Y,
                mode: 1,
                torque: false,
                position: Some(3. * Vec3::X),
            },
        )];
        for step in [0.5, 0.25] {
            let loads = external(&nodes, &pending, step).unwrap();
            let forces = inverse::project(true, &nodes, loads).unwrap();
            assert_eq!(forces, [-3. / step, -1. / step]);
        }
        assert!(external(&nodes, &pending, 0.).is_err());
        let weight = gravity(&nodes, -10. * Vec3::Y);
        assert_eq!(
            inverse::project(true, &nodes, weight.clone()).unwrap(),
            [20., 20.]
        );
        let free = inverse::project(false, &nodes, weight).unwrap();
        assert_eq!(free.len(), 2);
        assert!(free.iter().all(|x| x.abs() < 1e-5));
    }

    #[test]
    fn radial_slider_on_a_rotating_link_needs_tangential_and_radial_forces() {
        let mut nodes = [
            link(1, None, Vec3::ZERO, vec![]),
            link(2, Some(0), Vec3::ZERO, vec![5]),
            link(3, Some(1), Vec3::X, vec![0]),
        ];
        nodes[1].angular = 2. * Vec3::Z;
        nodes[2].angular = 2. * Vec3::Z;
        nodes[2].linear = 3. * Vec3::X + 2. * Vec3::Y;
        let result = inverse::project(true, &nodes, coriolis(&nodes)).unwrap();
        assert_eq!(result, [24., -8.]);
    }
}
