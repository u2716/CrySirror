// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::bind::{
    core::{add_component, create_game_object},
    physics::{fixtures, named},
};
use anyhow::Result;

const JOINT: &str = "UnityEngine.Joint";
const HINGE_TYPE: &str = "UnityEngine.HingeJoint";

fn field(name: &str, value: f32) -> (String, Field) {
    (name.into(), Field::Float(value.into()))
}

#[test]
fn legacy_drive_channels_and_quaternion_sign_reach_solver_axes() {
    let turn = Quat::from_rotation_y(1.25);
    let drive = Field::Struct(Fields(vec![
        ("m_Mode".into(), Field::Int(1)),
        field("m_PositionSpring", 12.),
        field("m_PositionDamper", 7.),
        field("m_MaximumForce", 42.),
        ("m_UseAcceleration".into(), Field::Int(1)),
    ]));
    let mut fields = Fields(vec![
        (
            "m_TargetRotation".into(),
            Field::Floats(turn.to_array().into()),
        ),
        (
            "m_TargetAngularVelocity".into(),
            Field::Floats(vec![0., 4., 0.]),
        ),
        ("m_AngularYZDrive".into(), drive),
        ("m_AngularZMotion".into(), Field::Int(0)),
    ]);
    let forward = plan(CONFIGURABLE, &fields);
    assert!(fields.set("m_TargetRotation", Field::Floats((-turn).to_array().into())));
    let reversed = plan(CONFIGURABLE, &fields);
    assert_eq!(forward.joint.drives, reversed.joint.drives);
    assert!(forward.joint.drives[5].is_none());
    let drive = forward.joint.drives[4].unwrap();
    assert!(drive.acceleration);
    assert!((drive.motor.target_position - 1.25).abs() < 1e-5);
    assert_eq!(drive.motor.stiffness, 12.);
    assert_eq!(drive.motor.damping, 7.);
    assert_eq!(drive.motor.target_velocity, 0.);
    assert!(fields.set("m_AngularYZDrive.m_Mode", Field::Int(2)));
    let speed = plan(CONFIGURABLE, &fields).joint.drives[4].unwrap().motor;
    assert_eq!(speed.stiffness, 0.);
    assert_eq!(speed.target_velocity, 4.);
    assert_eq!(speed.max_force, 42.);
    assert!(fields.set("m_AngularYZDrive.m_Mode", Field::Int(0)));
    assert!(plan(CONFIGURABLE, &fields).joint.drives[4].is_none());
}

#[test]
fn hinge_spring_and_asymmetric_limits_convert_degrees_only_once() {
    let fields = Fields(vec![
        ("m_UseLimits".into(), Field::Bool(true)),
        (
            "m_Limits".into(),
            Field::Struct(Fields(vec![field("m_Min", -15.), field("m_Max", 70.)])),
        ),
        ("m_UseSpring".into(), Field::Bool(true)),
        (
            "m_Spring".into(),
            Field::Struct(Fields(vec![
                field("targetPosition", 30.),
                field("spring", 7.),
                field("damper", 2.),
            ])),
        ),
    ]);
    let plan = plan(HINGE, &fields);
    assert!(!plan.own_first);
    let AxisMotion::Limited { range, .. } = plan.joint.motion[3] else {
        panic!("missing hinge range")
    };
    assert_eq!(range, [(-15f32).to_radians(), 70f32.to_radians()]);
    let motor = plan.joint.drives[3].unwrap().motor;
    assert_eq!(motor.target_position, 30f32.to_radians());
    assert_eq!(motor.stiffness, 7.);
    assert_eq!(motor.damping, 2.);
    for sign in [-1., 1.] {
        assert!(!coasting(-2. * sign, sign));
        assert!(!coasting(0.5 * sign, sign));
        assert!(coasting(2. * sign, sign));
    }
}

struct Pair {
    e: Shared,
    vm: Runtime,
    ph: usize,
    a: i32,
    b: i32,
    hinge: i32,
}

impl Pair {
    fn new() -> Result<Self> {
        let (e, mut vm, ph) = fixtures::scene()?;
        let rb = vm.find_type(ph, OWNER)?;
        let ty = vm.find_type(ph, HINGE_TYPE)?;
        let first = create_game_object(&e, &mut vm, None, "first", false)?;
        let second = create_game_object(&e, &mut vm, None, "second", false)?;
        let a = add_component(&e, &mut vm, first, &rb)?;
        let b = add_component(&e, &mut vm, second, &rb)?;
        let hinge = add_component(&e, &mut vm, first, &ty)?;
        let mut pair = Self {
            e,
            vm,
            ph,
            a,
            b,
            hinge,
        };
        let receiver = pair.e.world()?.wrapper(b)?;
        pair.call(hinge, JOINT, "set_connectedBody", &[receiver])?;
        Ok(pair)
    }
    fn call(&mut self, id: i32, ty: &str, name: &str, a: &[Value]) -> Result<Option<Value>> {
        let method = self.vm.find_method(self.ph, ty, name, a.len())?;
        let mut args = vec![self.e.world()?.wrapper(id)?];
        args.extend_from_slice(a);
        Ok(self.vm.invoke(method, &args)?)
    }
    fn set_vec(&mut self, id: i32, ty: &str, name: &str, v: Vec3) -> Result<()> {
        let v = self.e.layouts.new_vec3(&mut self.vm, v)?;
        self.call(id, ty, name, &[v])?;
        Ok(())
    }
    fn anchor(&mut self) -> Result<Vec3> {
        let value = self
            .call(self.hinge, JOINT, "get_connectedAnchor", &[])?
            .unwrap();
        Ok(self.e.layouts.vec3(&mut self.vm, &value)?)
    }
    fn driven(&mut self) -> Result<bool> {
        Ok(with_joints(&self.e, &mut self.vm, |sim| {
            Ok(sim.joints[&self.hinge].plan.joint.drives[3].is_some())
        })?)
    }
}

#[test]
#[ignore = "original Mono PhysicsModule with HingeJoint"]
fn original_hinge_free_spin_uses_relative_speed_and_retains_frame() -> Result<()> {
    let mut p = Pair::new()?;
    let motor = named(
        &p.e,
        &mut p.vm,
        "UnityEngine.JointMotor",
        &[
            ("m_TargetVelocity", Value::F32(90.)),
            ("m_Force", Value::F32(40.)),
            ("m_FreeSpin", Value::I32(1)),
        ],
    )?;
    p.call(p.hinge, HINGE_TYPE, "set_motor", &[motor])?;
    p.call(p.hinge, HINGE_TYPE, "set_useMotor", &[Value::I32(1)])?;
    p.set_vec(p.a, OWNER, "set_angularVelocity", Vec3::X * 3.)?;
    p.set_vec(p.b, OWNER, "set_angularVelocity", Vec3::X * 2.)?;
    assert!(p.driven()?);
    p.set_vec(p.b, OWNER, "set_angularVelocity", Vec3::X * 0.5)?;
    assert!(!p.driven()?);
    p.set_vec(p.a, OWNER, "set_angularVelocity", Vec3::NEG_X)?;
    assert!(p.driven()?);
    let rotation =
        p.e.layouts
            .new_quat(&mut p.vm, Quat::from_rotation_x(0.5))?;
    p.call(p.a, OWNER, "set_rotation", &[rotation])?;
    p.set_vec(p.hinge, JOINT, "set_anchor", Vec3::X)?;
    let angle = p
        .call(p.hinge, HINGE_TYPE, "get_angle", &[])?
        .unwrap()
        .as_f32()?;
    assert!((angle - 0.5f32.to_degrees()).abs() < 1e-3);
    Ok(())
}

#[test]
#[ignore = "original Mono PhysicsModule with connectedAnchor"]
fn original_joint_rebinds_auto_anchor_and_releases_broken_solver_handle() -> Result<()> {
    let mut p = Pair::new()?;
    {
        let mut w = p.e.world()?;
        let a = w.transform_of(w.owner(p.a)?)?;
        let b = w.transform_of(w.owner(p.b)?)?;
        w.set_world_position(a, Vec3::X * 3.)?;
        w.tr_mut(b)?.scale = Vec3::new(2., 1., 1.);
        w.set_world_position(b, Vec3::NEG_X * 2.)?;
    }
    p.set_vec(p.hinge, JOINT, "set_anchor", Vec3::X)?;
    assert!(p.anchor()?.abs_diff_eq(Vec3::X * 3., 1e-5));
    p.set_vec(p.b, OWNER, "set_position", Vec3::Y)?;
    assert!(p.anchor()?.abs_diff_eq(Vec3::X * 3., 1e-5));
    lifecycle::destroy_now(&p.e, &mut p.vm, p.b)?;
    assert!(
        p.call(p.hinge, JOINT, "get_connectedBody", &[])?
            .unwrap()
            .is_null()
    );
    assert!(p.anchor()?.abs_diff_eq(Vec3::X * 4., 1e-5));
    let handle = with_joints(&p.e, &mut p.vm, |sim| Ok(sim.joints[&p.hinge].joint))?;
    p.call(p.hinge, JOINT, "set_breakForce", &[Value::F32(0.1)])?;
    p.set_vec(p.a, OWNER, "set_velocity", Vec3::X * 12.)?;
    super::super::simulate(&p.e, &mut p.vm, 0.02)?;
    assert!(!p.e.world()?.objects.contains_key(&p.hinge));
    // A queued duplicate must not redispatch after destruction.
    release_broken(&p.e, &mut p.vm, vec![(p.hinge, 20.)])?;
    let slot = lock(&p.e)?;
    let sim = slot.as_ref().unwrap();
    assert!(!sim.joints.contains_key(&p.hinge));
    assert!(sim.world.axis_joint_state(handle).is_err());
    Ok(())
}

#[test]
#[ignore = "original Mono PhysicsModule with ConfigurableJoint drives"]
fn original_d6_rotation_drives_the_configured_axis() -> Result<()> {
    const D6: &str = "UnityEngine.ConfigurableJoint";
    let (e, mut vm, ph) = fixtures::scene()?;
    let go = create_game_object(&e, &mut vm, None, "rotor", false)?;
    let rb = vm.find_type(ph, OWNER)?;
    let joint = vm.find_type(ph, D6)?;
    let body = add_component(&e, &mut vm, go, &rb)?;
    let id = add_component(&e, &mut vm, go, &joint)?;
    let receiver = e.world()?.wrapper(id)?;
    let set = |vm: &mut Runtime, name, value| -> Result<()> {
        let method = vm.find_method(ph, D6, name, 1)?;
        vm.invoke(method, &[receiver.clone(), value])?;
        Ok(())
    };
    let drive = named(
        &e,
        &mut vm,
        "UnityEngine.JointDrive",
        &[
            ("m_PositionSpring", Value::F32(30.)),
            ("m_PositionDamper", Value::F32(1.)),
            ("m_MaximumForce", Value::F32(100.)),
        ],
    )?;
    set(&mut vm, "set_angularXMotion", Value::I32(2))?;
    set(&mut vm, "set_angularXDrive", drive)?;
    let turn = e.layouts.new_quat(&mut vm, Quat::from_rotation_x(0.4))?;
    set(&mut vm, "set_targetRotation", turn)?;
    super::super::simulate(&e, &mut vm, 0.02)?;
    let slot = lock(&e)?;
    let sim = slot.as_ref().unwrap();
    let link = &sim.joints[&id];
    let state = sim.world.axis_joint_state(link.joint)?;
    assert!(state.velocity[3] > 0.);
    // D6 reports the connected frame relative to the owner.
    let body = sim.world.state(sim.bodies[&body].handle)?;
    assert!(body.angular_velocity.x < 0.);
    assert!(body.angular_velocity.y.abs() < 1e-5 && body.angular_velocity.z.abs() < 1e-5);
    Ok(())
}

#[test]
#[ignore = "original Mono PhysicsModule with connectedAnchor"]
fn original_inactive_joint_anchor_and_manual_override() -> Result<()> {
    let mut p = Pair::new()?;
    let go = p.e.world()?.owner(p.a)?;
    {
        let mut w = p.e.world()?;
        w.go_mut(go)?.active_self = false;
        let tr = w.transform_of(w.owner(p.b)?)?;
        w.set_world_position(tr, Vec3::X)?;
    }
    p.set_vec(p.hinge, JOINT, "set_anchor", Vec3::Z)?;
    assert!(p.anchor()?.abs_diff_eq(Vec3::Z - Vec3::X, 1e-5));
    assert!(!with_joints(&p.e, &mut p.vm, |sim| Ok(sim
        .joints
        .contains_key(&p.hinge)))?);
    p.call(
        p.hinge,
        JOINT,
        "set_autoConfigureConnectedAnchor",
        &[Value::I32(0)],
    )?;
    p.set_vec(p.hinge, JOINT, "set_connectedAnchor", Vec3::Y)?;
    p.e.world()?.go_mut(go)?.active_self = true;
    p.set_vec(p.hinge, JOINT, "set_anchor", Vec3::NEG_Z)?;
    assert_eq!(p.anchor()?, Vec3::Y);
    let frame = with_joints(&p.e, &mut p.vm, |sim| Ok(sim.joints[&p.hinge].frames[1]))?;
    assert_eq!(frame.translation, Vec3::Y);
    Ok(())
}

#[test]
#[ignore = "original Mono PhysicsModule with Joint.enableCollision"]
fn original_connected_collisions_remain_separate_from_explicit_pair_filter() -> Result<()> {
    let mut p = Pair::new()?;
    let sphere = p.vm.find_type(p.ph, "UnityEngine.SphereCollider")?;
    let mut colliders = vec![];
    for id in [p.a, p.b] {
        let go = p.e.world()?.owner(id)?;
        let collider = add_component(&p.e, &mut p.vm, go, &sphere)?;
        props::update_fields(&p.e, collider, |f| {
            props::set_field(f, "m_Radius", Field::Float(0.5))
        })?;
        colliders.push(collider);
    }
    let (a, b) = (colliders[0], colliders[1]);
    let pair = ((a as u32).min(b as u32), (a as u32).max(b as u32));
    let touching = |p: &mut Pair| -> Result<bool> {
        super::super::simulate(&p.e, &mut p.vm, 0.02)?;
        let slot = lock(&p.e)?;
        let sim = slot.as_ref().unwrap();
        Ok(sim.world.touching().iter().any(|hit| hit.tags == pair))
    };
    p.call(p.hinge, JOINT, "set_enableCollision", &[Value::I32(0)])?;
    p.set_vec(p.b, OWNER, "set_position", Vec3::X * 0.95)?;
    assert!(!touching(&mut p)?);
    assert!(!pair_ignored(&p.e, a, b)?);
    ignore_collision(&p.e, a, b, true)?;
    p.call(p.hinge, JOINT, "set_enableCollision", &[Value::I32(1)])?;
    assert!(!touching(&mut p)?);
    assert!(pair_ignored(&p.e, a, b)?);
    ignore_collision(&p.e, a, b, false)?;
    p.set_vec(p.b, OWNER, "set_position", Vec3::X * 0.98)?;
    assert!(touching(&mut p)?);
    // Releasing the joint must not undo an unrelated IgnoreCollision.
    ignore_collision(&p.e, a, b, true)?;
    release_broken(&p.e, &mut p.vm, vec![(p.hinge, 25.)])?;
    assert!(pair_ignored(&p.e, a, b)?);
    Ok(())
}
