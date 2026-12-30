// SPDX-License-Identifier: MPL-2.0
//! Joint2D, Effector2D and ConstantForce2D properties as serialized state.
//!
//! Forces and contact effectors run in forces.rs. The planar constraints,
//! coupled loads and break callbacks are in fixed_joint.rs and its modules.
//! Per-contact material overrides require solver hooks in the shared backend.
use super::*;
use crate::native::bind::props::{self, P, table};

pub(super) fn warn_unsimulated(e: &Engine, class: &str) {
    static WARNED: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    let set = WARNED.get_or_init(Default::default);
    if set.lock().is_ok_and(|mut s| s.insert(class.to_owned())) {
        e.warn(format!("{class}: unsupported 2D joint configuration"));
    }
}

fn reaction(e: &Engine, a: &[Value], timed: bool) -> R<(Vec2, f32)> {
    let (id, class) = {
        let w = e.world()?;
        let id = w.id(&a[0])?;
        (id, w.obj(id)?.class)
    };
    if fixed_joint::SUPPORTED.contains(&class) {
        let dt = timed.then(|| f32_arg(&a[1])).transpose()?;
        if let Some(value) = fixed_joint::reaction(e, id, dt)? {
            return Ok(value);
        }
    } else {
        warn_unsimulated(e, "UnityEngine.Joint2D");
    }
    // No solver impulse before the first step or after disconnection.
    Ok((Vec2::ZERO, 0.))
}

/// Get/set a two- or three-float serialized struct (motors, limits,
/// suspension) as the managed struct `ty`.
fn struct_prop(vm: &mut Runtime, e: &Shared, owner: &'static str, prop: &'static str, ty: &'static str, fields: &'static [&'static str], defaults: &'static [f32]) {
    let get: &'static str = Box::leak(format!("get_{prop}_Injected").into_boxed_str());
    let set: &'static str = Box::leak(format!("set_{prop}_Injected").into_boxed_str());
    on(vm, e, owner, &[get], 1, false, move |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let values = fields.iter().zip(defaults).map(|(f, d)| props::get_num(e, id, f, f64::from(*d)).map(|v| v as f32)).collect::<R<Vec<_>>>()?;
        let v = e.layouts.make(vm, ty, &values)?;
        crate::native::math::put(vm, &a[1], v)?;
        Ok(None)
    });
    on(vm, e, owner, &[set], 1, false, move |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let values = e.layouts.read(vm, ty, &a[1])?;
        props::update_fields(e, id, |f| {
            for (path, v) in fields.iter().zip(values) {
                props::set_field(f, path, managed::Value::Float(f64::from(v)));
            }
        })?;
        Ok(None)
    });
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if e.unity_version.starts_with("5.0.") || e.unity_version.starts_with("5.1.") {
        props::table(vm,e,"UnityEngine.AreaEffector2D",&[("forceDirection","m_ForceAngle",P::Float(0.))]);
    }
    if e.unity_version.starts_with("5.0.") {
        props::table(vm,e,"UnityEngine.PlatformEffector2D",&[("sideAngleVariance","m_SideAngleVariance",P::Float(0.))]);
    }
    props::table(vm, e, "UnityEngine.Collider2D", &[
        ("usedByEffector", "m_UsedByEffector", P::Bool(false)),
        ("isTrigger", "m_IsTrigger", P::Bool(false)),
    ]);
    const INF: f32 = f32::INFINITY;
    // Use the component's actual module, as legacy drag accessors can
    // coexist with the new damping names (e.g. 6000.3.30f1).
    let damping = vm.assemblies().any(|(asm, a)| a.name == "UnityEngine.Physics2DModule"
        && vm.find_method(asm, "UnityEngine.PointEffector2D", "get_linearDamping", 0).is_ok());
    let drag = if damping { "m_LinearDamping" } else { "m_Drag" };
    let angular = if damping { "m_AngularDamping" } else { "m_AngularDrag" };
    let fluid = if damping { "m_LinearDamping" } else { "m_LinearDrag" };
    // Rigidbody2D already uses Damping in 6000.0, while both point and
    // area effectors there still expose drag. Pre-6 body drag is serialized
    // as m_LinearDrag, not the effector's m_Drag.
    let rb_damping = vm.assemblies().any(|(asm, a)| a.name == "UnityEngine.Physics2DModule"
        && vm.find_method(asm, RB, "get_linearDamping", 0).is_ok());
    let rb_linear = if rb_damping { "m_LinearDamping" } else { "m_LinearDrag" };
    let rb_angular = if rb_damping { "m_AngularDamping" } else { "m_AngularDrag" };
    let tables: &[(&'static str, &[(&'static str, &'static str, P)])] = &[
        (RB, &[
            ("drag", rb_linear, P::Float(0.0)),
            ("angularDrag", rb_angular, P::Float(0.05)),
            ("linearDamping", rb_linear, P::Float(0.0)),
            ("angularDamping", rb_angular, P::Float(0.05)),
        ]),
        ("UnityEngine.Joint2D", &[
            ("connectedBody", "m_ConnectedRigidBody", P::Object),
            ("enableCollision", "m_EnableCollision", P::Bool(false)),
            ("breakForce", "m_BreakForce", P::Float(INF)),
            ("breakTorque", "m_BreakTorque", P::Float(INF)),
            ("breakAction", "m_BreakAction", P::Int(3)),
        ]),
        ("UnityEngine.AnchoredJoint2D", &[
            ("anchor", "m_Anchor", P::Vec2([0.0, 0.0])),
            ("connectedAnchor", "m_ConnectedAnchor", P::Vec2([0.0, 0.0])),
            ("autoConfigureConnectedAnchor", "m_AutoConfigureConnectedAnchor", P::Bool(true)),
        ]),
        ("UnityEngine.DistanceJoint2D", &[
            ("autoConfigureDistance", "m_AutoConfigureDistance", P::Bool(true)),
            ("distance", "m_Distance", P::Float(1.0)),
            ("maxDistanceOnly", "m_MaxDistanceOnly", P::Bool(false)),
        ]),
        ("UnityEngine.FixedJoint2D", &[
            ("dampingRatio", "m_DampingRatio", P::Float(0.0)),
            ("frequency", "m_Frequency", P::Float(0.0)),
        ]),
        ("UnityEngine.FrictionJoint2D", &[
            ("maxForce", "m_MaxForce", P::Float(1.0)),
            ("maxTorque", "m_MaxTorque", P::Float(1.0)),
        ]),
        ("UnityEngine.HingeJoint2D", &[
            ("useMotor", "m_UseMotor", P::Bool(false)),
            ("useLimits", "m_UseLimits", P::Bool(false)),
        ]),
        ("UnityEngine.RelativeJoint2D", &[
            ("maxForce", "m_MaxForce", P::Float(10000.0)),
            ("maxTorque", "m_MaxTorque", P::Float(10000.0)),
            ("correctionScale", "m_CorrectionScale", P::Float(0.3)),
            ("autoConfigureOffset", "m_AutoConfigureOffset", P::Bool(true)),
            ("linearOffset", "m_LinearOffset", P::Vec2([0.0, 0.0])),
            ("angularOffset", "m_AngularOffset", P::Float(0.0)),
        ]),
        ("UnityEngine.SliderJoint2D", &[
            ("autoConfigureAngle", "m_AutoConfigureAngle", P::Bool(true)),
            ("angle", "m_Angle", P::Float(0.0)),
            ("useMotor", "m_UseMotor", P::Bool(false)),
            ("useLimits", "m_UseLimits", P::Bool(false)),
        ]),
        ("UnityEngine.SpringJoint2D", &[
            ("autoConfigureDistance", "m_AutoConfigureDistance", P::Bool(true)),
            ("distance", "m_Distance", P::Float(1.0)),
            ("dampingRatio", "m_DampingRatio", P::Float(0.0)),
            ("frequency", "m_Frequency", P::Float(1.0)),
        ]),
        ("UnityEngine.TargetJoint2D", &[
            ("anchor", "m_Anchor", P::Vec2([0.0, 0.0])),
            ("target", "m_Target", P::Vec2([0.0, 0.0])),
            ("autoConfigureTarget", "m_AutoConfigureTarget", P::Bool(true)),
            ("maxForce", "m_MaxForce", P::Float(1000.0)),
            ("dampingRatio", "m_DampingRatio", P::Float(1.0)),
            ("frequency", "m_Frequency", P::Float(5.0)),
        ]),
        ("UnityEngine.WheelJoint2D", &[("useMotor", "m_UseMotor", P::Bool(false))]),
        ("UnityEngine.Effector2D", &[
            ("useColliderMask", "m_UseColliderMask", P::Bool(true)),
            ("colliderMask", "m_ColliderMask", P::Mask(-1)),
        ]),
        ("UnityEngine.AreaEffector2D", &[
            ("forceAngle", "m_ForceAngle", P::Float(0.0)),
            ("useGlobalAngle", "m_UseGlobalAngle", P::Bool(false)),
            ("forceMagnitude", "m_ForceMagnitude", P::Float(0.0)),
            ("forceVariation", "m_ForceVariation", P::Float(0.0)),
            ("drag", drag, P::Float(0.0)),
            ("angularDrag", angular, P::Float(0.0)),
            ("linearDamping", drag, P::Float(0.0)),
            ("angularDamping", angular, P::Float(0.0)),
            ("forceTarget", "m_ForceTarget", P::Int(1)),
        ]),
        ("UnityEngine.BuoyancyEffector2D", &[
            ("surfaceLevel", "m_SurfaceLevel", P::Float(0.0)),
            ("density", "m_Density", P::Float(2.0)),
            ("linearDrag", fluid, P::Float(1.0)),
            ("drag", fluid, P::Float(1.0)),
            ("angularDrag", angular, P::Float(1.0)),
            ("linearDamping", fluid, P::Float(1.0)),
            ("angularDamping", angular, P::Float(1.0)),
            ("flowAngle", "m_FlowAngle", P::Float(0.0)),
            ("flowMagnitude", "m_FlowMagnitude", P::Float(0.0)),
            ("flowVariation", "m_FlowVariation", P::Float(0.0)),
        ]),
        ("UnityEngine.PlatformEffector2D", &[
            ("useOneWay", "m_UseOneWay", P::Bool(true)),
            ("useOneWayGrouping", "m_UseOneWayGrouping", P::Bool(false)),
            ("useSideFriction", "m_UseSideFriction", P::Bool(false)),
            ("useSideBounce", "m_UseSideBounce", P::Bool(false)),
            ("surfaceArc", "m_SurfaceArc", P::Float(180.0)),
            ("sideArc", "m_SideArc", P::Float(1.0)),
            ("rotationalOffset", "m_RotationalOffset", P::Float(0.0)),
        ]),
        ("UnityEngine.PointEffector2D", &[
            ("forceMagnitude", "m_ForceMagnitude", P::Float(0.0)),
            ("forceVariation", "m_ForceVariation", P::Float(0.0)),
            ("distanceScale", "m_DistanceScale", P::Float(1.0)),
            ("drag", drag, P::Float(0.0)),
            ("angularDrag", angular, P::Float(0.0)),
            ("linearDamping", drag, P::Float(0.0)),
            ("angularDamping", angular, P::Float(0.0)),
            ("forceSource", "m_ForceSource", P::Int(0)),
            ("forceTarget", "m_ForceTarget", P::Int(1)),
            ("forceMode", "m_ForceMode", P::Int(0)),
        ]),
        ("UnityEngine.SurfaceEffector2D", &[
            ("speed", "m_Speed", P::Float(0.0)),
            ("speedVariation", "m_SpeedVariation", P::Float(0.0)),
            ("forceScale", "m_ForceScale", P::Float(0.1)),
            ("useContactForce", "m_UseContactForce", P::Bool(false)),
            ("useFriction", "m_UseFriction", P::Bool(true)),
            ("useBounce", "m_UseBounce", P::Bool(false)),
        ]),
        ("UnityEngine.ConstantForce2D", &[
            ("force", "m_Force", P::Vec2([0.0, 0.0])),
            ("relativeForce", "m_RelativeForce", P::Vec2([0.0, 0.0])),
            ("torque", "m_Torque", P::Float(0.0)),
        ]),
    ];
    for (owner, props_) in tables {
        table(vm, e, owner, props_);
    }
    struct_prop(vm, e, "UnityEngine.HingeJoint2D", "motor", "UnityEngine.JointMotor2D", &["m_Motor.m_MotorSpeed", "m_Motor.m_MaximumMotorForce"], &[0.0, 10000.0]);
    struct_prop(vm, e, "UnityEngine.HingeJoint2D", "limits", "UnityEngine.JointAngleLimits2D", &["m_AngleLimits.m_LowerAngle", "m_AngleLimits.m_UpperAngle"], &[0.0, 359.0]);
    struct_prop(vm, e, "UnityEngine.SliderJoint2D", "motor", "UnityEngine.JointMotor2D", &["m_Motor.m_MotorSpeed", "m_Motor.m_MaximumMotorForce"], &[0.0, 10000.0]);
    struct_prop(vm, e, "UnityEngine.SliderJoint2D", "limits", "UnityEngine.JointTranslationLimits2D", &["m_TranslationLimits.m_LowerTranslation", "m_TranslationLimits.m_UpperTranslation"], &[0.0, 0.0]);
    struct_prop(vm, e, "UnityEngine.WheelJoint2D", "motor", "UnityEngine.JointMotor2D", &["m_Motor.m_MotorSpeed", "m_Motor.m_MaximumMotorForce"], &[0.0, 10000.0]);
    struct_prop(vm, e, "UnityEngine.WheelJoint2D", "suspension", "UnityEngine.JointSuspension2D", &["m_Suspension.m_DampingRatio", "m_Suspension.m_Frequency", "m_Suspension.m_Angle"], &[0.7, 2.0, 90.0]);

    // ---- Live joint readings ----
    on(vm, e, "UnityEngine.RelativeJoint2D", &["get_target_Injected"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let other = props::object_id(e, vm, id, "m_ConnectedRigidBody")?;
        let (position, angle) = match other {
            Some(body) => queries::body_pose(e, body)?,
            None => (Vec2::ZERO, 0.),
        };
        let offsets = props::get_floats(e, id, "m_LinearOffset", &[0., 0.])?;
        let target = position + Vec2::from_angle(angle).rotate(Vec2::from_slice(&offsets));
        e.layouts.put_vec2(vm, &a[1], target)?;
        Ok(None)
    });
    const J: &str = "UnityEngine.Joint2D";
    on(vm, e, J, &["get_attachedRigidbody"], 0, false, |e, _, a| {
        let w = e.world()?;
        let go = w.owner(w.id(&a[0])?)?;
        let body = w.go(go)?.components.iter().copied().find(|&c| w.obj(c).is_ok_and(|o| o.class == CLASS_RIGIDBODY_2D));
        Ok(Some(w.wrapper_opt(body)))
    });
    for (name, timed) in [("get_reactionForce_Injected", false), ("GetReactionForce_Injected", true)] {
        let out = 1 + usize::from(timed);
        on(vm, e, J, &[name], out, false, move |e, vm, a| {
            e.layouts.put_vec2(vm, &a[out], reaction(e, a, timed)?.0)?;
            Ok(None)
        });
    }
    for (name, timed) in [("get_reactionTorque", false), ("GetReactionTorque", true)] {
        on(vm, e, J, &[name], usize::from(timed), false, move |e, _, a| {
            Ok(Some(Value::F32(reaction(e, a, timed)?.1)))
        });
    }
    const HINGE: &str = "UnityEngine.HingeJoint2D";
    const SLIDER: &str = "UnityEngine.SliderJoint2D";
    const WHEEL: &str = "UnityEngine.WheelJoint2D";
    for owner in ["UnityEngine.FixedJoint2D", HINGE, SLIDER] {
        on(vm, e, owner, &["get_referenceAngle"], 0, false, |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(Some(Value::F32(fixed_joint::reference(e, id)?.unwrap_or_default())))
        });
    }
    for (owner, method, names) in [
        (HINGE, "GetMotorTorque", &["get_jointAngle", "get_jointSpeed", "get_limitState"][..]),
        (SLIDER, "GetMotorForce", &["get_jointTranslation", "get_jointSpeed", "get_limitState"][..]),
        (WHEEL, "GetMotorTorque", &["get_jointTranslation", "get_jointLinearSpeed", "get_jointAngle", "get_jointSpeed"][..]),
    ] {
        for &name in names {
            on(vm, e, owner, &[name], 0, false, move |e, _, a| {
                let id = e.world()?.id(&a[0])?;
                let (position, speed, limit) = fixed_joint::motion(e, id, name)?.unwrap_or_default();
                Ok(Some(match name {
                    "get_jointAngle" | "get_jointTranslation" => Value::F32(position),
                    "get_limitState" => Value::I32(limit),
                    _ => Value::F32(speed),
                }))
            });
        }
        on(vm, e, owner, &[method], 1, false, |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(Some(Value::F32(fixed_joint::effort(e, id, f32_arg(&a[1])?)?.unwrap_or_default())))
        });
    }
    // Effector capability flags by effector type: (requires a collider,
    // designed for trigger colliders, designed for non-trigger colliders).
    let flags = |e: &Engine, v: &Value| -> R<(bool, bool, bool)> {
        let w = e.world()?;
        let class = w.obj(w.id(v)?)?.class;
        // AreaEffector2D 249, PointEffector2D 250, BuoyancyEffector2D 253 act
        // on triggers; PlatformEffector2D 251 and SurfaceEffector2D 252 on
        // solid colliders.
        Ok(match class {
            251 | 252 => (true, false, true),
            _ => (true, true, false),
        })
    };
    on(vm, e, "UnityEngine.Effector2D", &["get_requiresCollider"], 0, false, move |e, _, a| Ok(boolean(flags(e, &a[0])?.0)));
    on(vm, e, "UnityEngine.Effector2D", &["get_designedForTrigger"], 0, false, move |e, _, a| Ok(boolean(flags(e, &a[0])?.1)));
    on(vm, e, "UnityEngine.Effector2D", &["get_designedForNonTrigger"], 0, false, move |e, _, a| Ok(boolean(flags(e, &a[0])?.2)));
}
