// SPDX-License-Identifier: MPL-2.0
//! Authored local frames preserve the zero angle when a motor or a limit
//! changes after the bodies have already moved.
use super::*;
use crysirror_physics::{AxisDrive, AxisJoint, AxisMotion, Motor};

pub(in super::super) const HINGE: i32 = 233;
pub(in super::super) const DISTANCE: i32 = 232;
pub(in super::super) const SPRING: i32 = 231;
pub(in super::super) const SLIDER: i32 = 234;
pub(in super::super) const WHEEL: i32 = 235;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Plan {
    Weld,
    SpringWeld { hz: f32, ratio: f32 },
    Load(Load),
    Span { distance: Option<f32>, ceiling: bool, hz: f32, ratio: f32 },
    Hinge { anchored: bool, limits: Option<[f32; 2]>, drive: Option<AxisDrive> },
    Slider { angle: Option<f32>, limits: Option<[f32; 2]>, drive: Option<AxisDrive> },
    Wheel { angle: f32, hz: f32, ratio: f32, drive: Option<AxisDrive> },
}

fn scalar(f: &managed::Fields, path: &str, default: f32) -> f32 {
    props::num(props::field(f, path)).map_or(default, |v| v as f32)
}

fn drive(f: &managed::Fields, angular: bool) -> Option<AxisDrive> {
    if !f.bool("m_UseMotor").unwrap_or(false) { return None; }
    let speed = scalar(f, "m_Motor.m_MotorSpeed", 0.);
    // The serialized nested field is MaximumMotorForce. The *managed*
    // JointMotor2D value instead calls that same second float MaximumMotorTorque.
    let max_force = scalar(f, "m_Motor.m_MaximumMotorForce",
        scalar(f, "m_Motor.m_MaximumMotorTorque", 10000.)).max(0.);
    (max_force > 0.).then_some(AxisDrive {
        acceleration: false,
        motor: Motor {
            target_velocity: if angular { speed.to_radians() } else { speed },
            target_position: 0., stiffness: 0., max_force,
            // Same finite velocity servo gain as the 3D hinge adapter.
            damping: 1e5,
        },
    })
}

fn spring(kg: [f32; 2], length: f32, hz: f32, ratio: f32) -> AxisDrive {
    // Box2D's b2LinearStiffness: static bodies contribute zero inverse mass.
    let [a, b] = kg;
    let mass = if a > 0. && b > 0. { a * b / (a + b) } else { a.max(b) };
    let omega = std::f32::consts::TAU * hz;
    let motor = Motor {
        target_position: length, target_velocity: 0.,
        stiffness: mass * omega * omega, damping: 2. * mass * ratio * omega,
        max_force: f32::MAX,
    };
    AxisDrive { motor, acceleration: false }
}

impl Plan {
    pub(super) fn read(e: &Engine, class: i32, f: &managed::Fields) -> Option<Self> {
        match class {
            RELATIVE => Some(Self::Load(Load::Relative {
                angle: (!f.bool("m_AutoConfigureOffset").unwrap_or(true))
                    .then(|| scalar(f, "m_AngularOffset", 0.).to_radians()),
                correction: scalar(f, "m_CorrectionScale", 0.3).clamp(0., 1.),
                force: scalar(f, "m_MaxForce", 10000.).max(0.),
                torque: scalar(f, "m_MaxTorque", 10000.).max(0.),
            })),
            FRICTION => Some(Self::Load(Load::Friction {
                force: scalar(f, "m_MaxForce", 1.).max(0.),
                torque: scalar(f, "m_MaxTorque", 1.).max(0.),
            })),
            TARGET => Some(Self::Load(Load::Target {
                hz: scalar(f, "m_Frequency", 5.).clamp(0., 1e6),
                ratio: scalar(f, "m_DampingRatio", 1.).clamp(0., 1.),
                force: scalar(f, "m_MaxForce", 1000.).max(0.),
            })),
            SLIDER => {
                let limits = f.bool("m_UseLimits").unwrap_or(false).then(|| [
                    scalar(f, "m_TranslationLimits.m_LowerTranslation", 0.),
                    scalar(f, "m_TranslationLimits.m_UpperTranslation", 0.),
                ]);
                if limits.is_some_and(|[lo, hi]| lo > hi) {
                    joints::warn_unsimulated(e, "SliderJoint2D (invalid limits)");
                    return None;
                }
                Some(Self::Slider {
                    angle: (!f.bool("m_AutoConfigureAngle").unwrap_or(true))
                        .then(|| scalar(f, "m_Angle", 0.)),
                    limits, drive: drive(f, false),
                })
            }
            WHEEL => Some(Self::Wheel {
                angle: scalar(f, "m_Suspension.m_Angle", 90.),
                hz: scalar(f, "m_Suspension.m_Frequency", 2.).clamp(0., 1e6),
                ratio: scalar(f, "m_Suspension.m_DampingRatio", 0.7).clamp(0., 1.),
                drive: drive(f, true),
            }),
            DISTANCE | SPRING => Some(Self::Span {
                distance: (!f.bool("m_AutoConfigureDistance").unwrap_or(true))
                    .then(|| scalar(f, "m_Distance", 1.).max(0.)),
                ceiling: class == DISTANCE && f.bool("m_MaxDistanceOnly").unwrap_or(false),
                hz: if class == SPRING { scalar(f, "m_Frequency", 1.).clamp(0., 1e6) } else { 0. },
                ratio: scalar(f, "m_DampingRatio", 0.).clamp(0., 1.),
            }),
            CLASS if f.float("m_Frequency").unwrap_or(0.) == 0. => Some(Self::Weld),
            CLASS => Some(Self::SpringWeld {
                hz: scalar(f, "m_Frequency", 0.).clamp(0., 1e6),
                ratio: scalar(f, "m_DampingRatio", 0.).clamp(0., 1.),
            }),
            HINGE => {
                let limits = f.bool("m_UseLimits").unwrap_or(false).then(|| [
                    scalar(f, "m_AngleLimits.m_LowerAngle", 0.),
                    scalar(f, "m_AngleLimits.m_UpperAngle", 359.),
                ]);
                if limits.is_some_and(|[lo, hi]| lo > hi || lo < -180. || hi > 180.) {
                    joints::warn_unsimulated(e, "HingeJoint2D (wrapped or invalid angular limits)");
                    return None;
                }
                Some(Self::Hinge {
                    anchored: f.bool("m_UseConnectedAnchor").unwrap_or(true),
                    limits, drive: drive(f, true),
                })
            }
            _ => None,
        }
    }

    pub(super) fn axes(&self, weld: &JointDesc) -> Option<AxisJoint> {
        let JointDesc::Fixed { local_frame1, local_frame2, contacts_enabled } = *weld else {
            unreachable!("expected two local frames")
        };
        let mut joint = AxisJoint {
            frames: [local_frame2, local_frame1],
            contacts_enabled, ..Default::default()
        };
        match *self {
            Self::Weld => return None,
            // Preserve enabled collision filtering on the connected pair.
            // The actual, vector-capped constraint is solved in apply_loads.
            Self::Load(_) => joint.motion.fill(AxisMotion::Free),
            Self::Span { .. } | Self::Slider { .. } | Self::Wheel { .. } | Self::SpringWeld { .. } =>
                unreachable!("requires body-dependent settings"),
            Self::Hinge { anchored, limits, drive } => {
                // Use the solver's Z row directly. X/Y angular and Z linear
                // motion are already locked by the planar bodies. Rotating
                // a second set of locked rows into that singular subspace
                // leaves tiny nonzero Z Jacobians and spurious impulses.
                joint.motion[2..].fill(AxisMotion::Free);
                if !anchored { joint.motion[..2].fill(AxisMotion::Free); }
                joint.motion[5] = match limits {
                    None => AxisMotion::Free,
                    Some(degrees) => AxisMotion::Limited { range: degrees.map(f32::to_radians), spring: None },
                };
                joint.drives[5] = drive;
            }
        }
        Some(joint)
    }

    pub(super) fn span(self, weld: &JointDesc, offset: Vec2, length: f32, kg: [f32; 2]) -> AxisJoint {
        let Self::Span { ceiling, hz, ratio, .. } = self else { unreachable!() };
        let JointDesc::Fixed { local_frame1, local_frame2, contacts_enabled } = *weld else {
            unreachable!()
        };
        let mut joint = AxisJoint {
            frames: [local_frame2, local_frame1], contacts_enabled,
            motion: [AxisMotion::Free; 6], ..Default::default()
        };
        if length > 0. && ceiling {
            // A coupled radius can only pull; it must not resist slack.
            joint.motion[..2].fill(AxisMotion::Limited { range: [0., length], spring: None });
            joint.radial = true;
            return joint;
        }
        // Rapier 0.22's coupled rows do not implement a *lower* radius.
        // Resolve a bilateral distance along the instantaneous line of
        // centres instead. Both anchors remain free transversely and in
        // rotation. At zero rest length the two point coordinates coincide.
        let axes = if length == 0. { 2 } else { 1 };
        let n = offset.normalize_or(Vec2::X);
        joint.frames[0].rotation = Quat::from_rotation_z(n.y.atan2(n.x));
        if hz == 0. {
            joint.frames[0].translation += (n * length).extend(0.);
            joint.motion[..axes].fill(AxisMotion::Locked);
        } else {
            joint.drives[..axes].fill(Some(spring(kg, length, hz, ratio)));
        }
        joint
    }

    pub(super) fn track(self, weld: &JointDesc, local: Quat, kg: [f32; 2]) -> AxisJoint {
        let JointDesc::Fixed { local_frame1, local_frame2, contacts_enabled } = *weld else {
            unreachable!()
        };
        let mut joint = AxisJoint {
            frames: [local_frame2, local_frame1], contacts_enabled, ..Default::default()
        };
        joint.frames[0].rotation = local;
        joint.motion[2..5].fill(AxisMotion::Free);
        match self {
            Self::Slider { drive, limits, .. } => {
                // Preserve the initial relative rotation while sliding.
                joint.frames[1].rotation = local_frame2.rotation.inverse() * local;
                joint.motion[0] = match limits {
                    Some(range) => AxisMotion::Limited { range, spring: None },
                    None => AxisMotion::Free,
                };
                joint.drives[0] = drive;
            }
            Self::Wheel { drive, hz, ratio, .. } => {
                // Wheel reports actual relative angle, with independent
                // rotation and spring translation along the suspension.
                joint.frames[1].rotation = local;
                joint.motion[5] = AxisMotion::Free;
                joint.drives[5] = drive;
                if hz > 0. {
                    joint.motion[0] = AxisMotion::Free;
                    joint.drives[0] = Some(spring(kg, 0., hz, ratio));
                }
            }
            Self::SpringWeld { hz, ratio } => {
                // Box2D's soft weld keeps the point constraint rigid and
                // makes only relative angular motion compliant. The same
                // frequency conversion uses moments of inertia in place of kg.
                joint.frames[0].rotation = local_frame2.rotation;
                joint.motion[5] = AxisMotion::Free;
                joint.drives[5] = Some(spring(kg, 0., hz, ratio));
            }
            _ => unreachable!(),
        }
        joint
    }
}

fn limit_state(limits: Option<[f32; 2]>, x: f32) -> i32 {
    match limits {
        Some([lo, hi]) if lo == hi => 3,
        Some([lo, _]) if x <= lo => 1,
        Some([_, hi]) if x >= hi => 2,
        _ => 0,
    }
}

pub(in super::super) fn motion(e: &Engine, id: i32, name: &str) -> R<Option<(f32, f32, i32)>> {
    let slot = sim(e)?;
    let Some(s) = slot.as_ref() else { return Ok(None) };
    let Some(link) = s.fixed_joints.get(&id) else { return Ok(None) };
    let state = s.world.axis_joint_state(link.joint).map_err(anyhow_err)?;
    match link.plan {
        Plan::Slider { limits, .. } => {
            Ok(Some((state.position[0], state.velocity[0], limit_state(limits, state.position[0]))))
        }
        Plan::Wheel { .. } if matches!(name, "get_jointTranslation" | "get_jointLinearSpeed") =>
            Ok(Some((state.position[0], state.velocity[0], 0))),
        Plan::Wheel { .. } => Ok(Some((state.position[5].to_degrees(), state.velocity[5].to_degrees(), 0))),
        Plan::Hinge { limits, .. } => {
            let angle = state.position[5].to_degrees();
            Ok(Some((angle, state.velocity[5].to_degrees(), limit_state(limits, angle))))
        }
        _ => Ok(None),
    }
}

pub(in super::super) fn effort(e: &Engine, id: i32, dt: f32) -> R<Option<f32>> {
    let slot = sim(e)?;
    let Some(s) = slot.as_ref() else { return Ok(None) };
    let Some(link) = s.fixed_joints.get(&id) else { return Ok(None) };
    if !dt.is_finite() || dt <= 0. { return Err(host("Joint2D motor requires a positive timestep")); }
    let effort = s.world.axis_motor_efforts(link.joint).map_err(anyhow_err)?;
    let axis = match link.plan {
        Plan::Hinge { .. } => 5,
        Plan::Slider { .. } => 0,
        Plan::Wheel { .. } => 5,
        _ => return Ok(None),
    };
    Ok(Some(effort[axis] * s.world.fixed_dt() / dt))
}

#[test]
fn physics2d_distance_joint_rod_tether_and_reduced_mass() {
    let weld = JointDesc::Fixed {
        local_frame1: Pose::default(), local_frame2: Pose::default(), contacts_enabled: false,
    };
    let span = |ceiling, hz| Plan::Span {
        distance: Some(2.), ceiling, hz, ratio: 0.5,
    }.span(&weld, Vec2::Y * 3., 2., [2., 6.]);
    let rod = span(false, 0.);
    assert_eq!(rod.motion[0], AxisMotion::Locked);
    assert_eq!(rod.motion[1], AxisMotion::Free);
    assert_eq!(rod.frames[0].translation, 2. * Vec3::Y);
    let tether = span(true, 0.);
    assert!(tether.radial);
    assert_eq!(tether.motion[0], AxisMotion::Limited { range: [0., 2.], spring: None });
    let spring = span(false, 1.);
    let motor = spring.drives[0].unwrap().motor;
    let omega = std::f32::consts::TAU;
    assert!((motor.stiffness - 1.5 * omega * omega).abs() < 1e-5);
    assert!((motor.damping - 1.5 * omega).abs() < 1e-5);
    assert!(spring.drives[1].is_none());
}

#[test]
fn physics2d_hinge_joint_frames_limits_and_servo_units() {
    let mut f = managed::Fields::default();
    props::set_field(&mut f, "m_UseMotor", managed::Value::Bool(true));
    props::set_field(&mut f, "m_Motor.m_MotorSpeed", managed::Value::Float(90.));
    props::set_field(&mut f, "m_Motor.m_MaximumMotorForce", managed::Value::Float(42.));
    let limits = Some([-10., 35.]);
    let plan = Plan::Hinge { anchored: false, limits, drive: drive(&f, true) };
    let relative = Quat::from_rotation_z(0.7);
    let weld = JointDesc::Fixed {
        local_frame1: Pose::at(Vec3::X),
        local_frame2: Pose { translation: Vec3::Y, rotation: relative },
        contacts_enabled: true,
    };
    let joint = plan.axes(&weld).unwrap();
    assert!(joint.contacts_enabled);
    assert_eq!(joint.motion[..3], [AxisMotion::Free; 3]);
    assert_eq!(joint.motion[3..5], [AxisMotion::Free; 2]);
    assert!((joint.frames[1].rotation * Vec3::Z).distance(Vec3::Z) < 1e-5);
    assert!(joint.frames[0].rotation.dot(relative * joint.frames[1].rotation).abs() > 0.99999);
    let motor = joint.drives[5].unwrap().motor;
    assert!((motor.target_velocity - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
    assert_eq!(motor.max_force, 42.);
    assert_eq!(limit_state(limits, -10.), 1);
    assert_eq!(limit_state(limits, 0.), 0);
    assert_eq!(limit_state(limits, 35.), 2);
    assert_eq!(limit_state(Some([0., 0.]), 0.), 3);
}
