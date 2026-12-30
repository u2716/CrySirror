// SPDX-License-Identifier: MPL-2.0
//! Static suspension loads in the chassis XZ plane. Wheel mass belongs to
//! the spinning wheel. The sprung masses instead share the chassis mass.
use super::*;
use crate::native::world::Kind;
use glam::{DMat2, DVec2};

const MANUAL: &str = "crys:sprungMass";
const CHASSIS: &str = "crys:sprungOwner";

/// Minimum variance distribution subject to total mass and both moments
/// about the centre of mass. Centering the supports removes the constant
/// term from the two moment equations. On a line only one is independent.
fn distribute(mass: f32, supports: &[DVec2]) -> R<Vec<f32>> {
    if !mass.is_finite()
        || mass <= 0.
        || supports.is_empty()
        || supports.iter().any(|p| !p.is_finite())
    {
        return Err(host("invalid chassis mass or wheel positions"));
    }
    let mass = f64::from(mass);
    let n = supports.len() as f64;
    let mean = supports.iter().copied().sum::<DVec2>() / n;
    let mut covariance = DMat2::ZERO;
    for &point in supports {
        let r = point - mean;
        covariance += DMat2::from_cols(r * r.x, r * r.y);
    }
    let trace = covariance.x_axis.x + covariance.y_axis.y;
    let rhs = -mass * mean;
    let gradient = if trace == 0. {
        // One support, or multiple wheels mounted coaxially at one point.
        DVec2::ZERO
    } else if covariance.determinant() <= f64::EPSILON * 32. * trace * trace {
        // Rank-one pseudoinverse, including a two-wheel vehicle.
        (covariance * rhs) / (trace * trace)
    } else {
        covariance.inverse() * rhs
    };
    supports
        .iter()
        .map(|point| {
            let load = mass / n + (*point - mean).dot(gradient);
            if !load.is_finite() || load < -mass * 1e-6 {
                return Err(host("wheel layout requires negative sprung mass"));
            }
            Ok(load.max(0.) as f32)
        })
        .collect()
}

fn automatic(e: &Engine, vm: &mut Runtime, owner: i32) -> R<Vec<(i32, f32)>> {
    // Apply pending mass, shape and centre-of-mass edits before sampling.
    let local = {
        let mut slot = lock(e)?;
        let sim = prepare(&mut slot, e, vm, e.clock()?.fixed_delta)?;
        let body = sim
            .bodies
            .get(&owner)
            .ok_or_else(|| host("inactive wheel chassis"))?;
        sim.world.local_mass(body.handle).map_err(anyhow_err)?
    };
    let w = e.world()?;
    let chassis = w.transform_of(w.owner(owner)?)?;
    let origin = w.world_position(chassis)?;
    let inverse = w.world_rotation(chassis)?.inverse();
    let mut supports = Vec::new();
    let mut ids = Vec::new();
    for &wheel in w.component_ids(146) {
        let Kind::Component(c) = &w.obj(wheel)?.kind else {
            continue;
        };
        if !w.active_in_hierarchy(c.go) || !c.fields.bool("m_Enabled").unwrap_or(c.enabled) {
            continue;
        }
        let tr = w.transform_of(c.go)?;
        if scene::owning_body(&w, tr)? != Some(owner) {
            continue;
        }
        let point = w
            .world_matrix(tr)?
            .transform_point3(vector(&c.fields, "m_Center"));
        let arm = inverse * (point - origin) - local.center;
        ids.push(wheel);
        supports.push(DVec2::new(arm.x.into(), arm.z.into()));
    }
    Ok(ids
        .into_iter()
        .zip(distribute(local.mass, &supports)?)
        .collect())
}

fn manual(e: &Engine, id: i32, owner: i32) -> R<Option<f32>> {
    props::with_fields(e, id, |fields, _| {
        if fields.int(CHASSIS) == Some(owner.into()) {
            fields.float(MANUAL).map(|m| m as f32)
        } else {
            None
        }
    })
}

fn save(e: &Engine, id: i32, owner: i32, mass: f32) -> R<()> {
    props::update_fields(e, id, |fields| {
        props::set_field(fields, CHASSIS, Field::Int(owner.into()));
        props::set_field(fields, MANUAL, Field::Float(mass.into()));
    })
}

fn vehicle(e: &Engine, value: &Value) -> R<(i32, i32)> {
    let id = e.world()?.id(value)?;
    let owner = body_of(e, id)?.ok_or_else(|| host("WheelCollider requires a chassis"))?;
    Ok((id, owner))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, TYPE, &["get_sprungMass"], 0, false, |e, vm, a| {
        let (id, owner) = vehicle(e, &a[0])?;
        let mass = match manual(e, id, owner)? {
            Some(mass) => mass,
            None => automatic(e, vm, owner)?
                .into_iter()
                .find_map(|(wheel, mass)| (wheel == id).then_some(mass))
                .ok_or_else(|| host("WheelCollider is outside the active suspension"))?,
        };
        Ok(Some(Value::F32(mass)))
    });
    on(vm, e, TYPE, &["set_sprungMass"], 1, false, |e, vm, a| {
        let (id, owner) = vehicle(e, &a[0])?;
        let mass = f32_arg(&a[1])?;
        if !mass.is_finite() || mass < 0. {
            return Err(host("invalid wheel sprung mass"));
        }
        // Setting one wheel suspends automatic redistribution for the car.
        if manual(e, id, owner)?.is_none() {
            for (wheel, load) in automatic(e, vm, owner)? {
                if wheel != id && manual(e, wheel, owner)?.is_none() {
                    save(e, wheel, owner, load)?;
                }
            }
        }
        save(e, id, owner, mass)?;
        Ok(None)
    });
    on(vm, e, TYPE, &["ResetSprungMasses"], 0, false, |e, _, a| {
        let (_, owner) = vehicle(e, &a[0])?;
        let wheels = e.world()?.component_ids(146).to_vec();
        for wheel in wheels {
            if body_of(e, wheel)? == Some(owner) {
                props::update_fields(e, wheel, |fields| {
                    fields
                        .0
                        .retain(|(name, _)| name != MANUAL && name != CHASSIS);
                })?;
            }
        }
        Ok(None)
    });
}

#[test]
fn loads_conserve_mass_and_moments_with_an_offset_chassis() {
    let supports = [
        DVec2::new(-1.25, -1.5),
        DVec2::new(0.75, -1.5),
        DVec2::new(-1.25, 2.5),
        DVec2::new(0.75, 2.5),
    ];
    let loads = distribute(1600., &supports).unwrap();
    assert_eq!(loads, [400., 600., 200., 400.]);
    let moment = supports
        .into_iter()
        .zip(loads)
        .map(|(p, m)| p * f64::from(m))
        .sum::<DVec2>();
    assert_eq!(moment, DVec2::ZERO);
}

#[test]
fn wheels_on_a_line_share_the_supported_axis() {
    let axle = [DVec2::new(-1., -1.), DVec2::new(3., 3.)];
    assert_eq!(distribute(400., &axle).unwrap(), [300., 100.]);
    assert_eq!(distribute(400., &axle[..1]).unwrap(), [400.]);
    assert!(distribute(400., &[]).is_err());
    assert!(distribute(f32::NAN, &axle).is_err());
}

#[test]
#[ignore = "original Mono VehiclesModule with ResetSprungMasses"]
fn reset_restores_automatic_loads_on_one_chassis() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for module in [
        "Unity.Scripting",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.ManagedKernelModule",
        "UnityEngine.ScriptingModule",
        "UnityEngine.CoreModule",
    ] {
        let path = dir.join(format!("{module}.dll"));
        if path.is_file() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let ph = vm.load_assembly(&fs::read(dir.join("UnityEngine.PhysicsModule.dll"))?)?;
    let vehicles = vm.load_assembly(&fs::read(dir.join("UnityEngine.VehiclesModule.dll"))?)?;
    let e = session::empty_engine(&version, [64, 64]);
    e.clock.lock().unwrap().fixed_delta = 0.02;
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Wheels", "Wheels.unity", 0);
    e.world()?.active_scene = scene;
    let body = vm.find_type(ph, OWNER)?;
    let wheel = vm.find_type(vehicles, TYPE)?;
    let set_mass = vm.find_method(ph, OWNER, "set_mass", 1)?;
    let get = vm.find_method(vehicles, TYPE, "get_sprungMass", 0)?;
    let set = vm.find_method(vehicles, TYPE, "set_sprungMass", 1)?;
    let reset = vm.find_method(vehicles, TYPE, "ResetSprungMasses", 0)?;
    let car = |vm: &mut Runtime| -> anyhow::Result<(Value, Vec<Value>)> {
        let root = bind::core::create_game_object(&e, vm, None, "body", false)?;
        let id = bind::core::add_component(&e, vm, root, &body)?;
        let chassis = e.world()?.wrapper(id)?;
        vm.invoke(set_mass.clone(), &[chassis.clone(), Value::F32(400.)])?;
        let mut wheels = Vec::new();
        for x in [-1., 3.] {
            let go = bind::core::create_game_object(&e, vm, None, "wheel", false)?;
            {
                let mut w = e.world()?;
                let tr = w.transform_of(go)?;
                let parent = w.transform_of(root)?;
                w.set_parent(tr, Some(parent), false)?;
                w.set_local_position(tr, x * Vec3::X)?;
            }
            let id = bind::core::add_component(&e, vm, go, &wheel)?;
            wheels.push(e.world()?.wrapper(id)?);
        }
        Ok((chassis, wheels))
    };
    let (body_a, a) = car(&mut vm)?;
    let (_, b) = car(&mut vm)?;
    let read = |vm: &mut Runtime, wheel: &Value| -> anyhow::Result<f32> {
        Ok(vm
            .invoke(get.clone(), std::slice::from_ref(wheel))?
            .unwrap()
            .as_f32()?)
    };
    assert!((read(&mut vm, &a[0])? - 300.).abs() < 1e-3);
    vm.invoke(set.clone(), &[a[0].clone(), Value::F32(42.)])?;
    vm.invoke(set, &[b[1].clone(), Value::F32(67.)])?;
    vm.invoke(set_mass, &[body_a, Value::F32(800.)])?;
    assert_eq!(read(&mut vm, &a[0])?, 42.);
    assert!((read(&mut vm, &a[1])? - 100.).abs() < 1e-3);
    vm.invoke(reset, &[a[1].clone()])?;
    assert!((read(&mut vm, &a[0])? - 600.).abs() < 1e-3);
    assert!((read(&mut vm, &a[1])? - 200.).abs() < 1e-3);
    assert_eq!(read(&mut vm, &b[1])?, 67.);
    Ok(())
}
