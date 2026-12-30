// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{bind, session};
use anyhow::Context;
use std::{env, fs, path::PathBuf};

const POINT: &str = "UnityEngine.PointEffector2D";
const CIRCLE: &str = "UnityEngine.CircleCollider2D";
const COLLIDER: &str = "UnityEngine.Collider2D";
const JOINT: &str = "UnityEngine.Joint2D";
const FIXED: &str = "UnityEngine.FixedJoint2D";

struct Rig {
    vm: Runtime,
    e: Shared,
    asm: usize,
    core: usize,
}

impl Rig {
    fn open() -> anyhow::Result<Self> {
        let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
        let version = env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        for file in ["mscorlib.dll", "netstandard.dll"] {
            if dir.join(file).is_file() { vm.load_assembly(&fs::read(dir.join(file))?)?; }
        }
        let (core, asm) = if dir.join("UnityEngine.Physics2DModule.dll").is_file() {
            let core = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
            (core, vm.load_assembly(&fs::read(dir.join("UnityEngine.Physics2DModule.dll"))?)?)
        } else {
            let core = vm.load_assembly(&fs::read(dir.join("UnityEngine.dll"))?)?;
            (core, core)
        };
        let target = match env::var("UNITY_FRAMEWORK_TARGET").as_deref() {
            Ok("win64") => 19,
            Ok("linux64") | Err(env::VarError::NotPresent) => 24,
            _ => anyhow::bail!("expected win64 or linux64 Physics2D modules"),
        };
        let e = session::empty_engine_for_target(&version, [320, 180], Some(target));
        e.clock.lock().map_err(|_| anyhow::anyhow!("clock lock"))?.fixed_delta = 0.02;
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Forces", "Forces.unity", 0);
        e.world()?.active_scene = scene;
        Ok(Self { vm, e, asm, core })
    }

    fn add(&mut self, go: i32, name: &str) -> anyhow::Result<Value> {
        let ty = self.vm.find_type(self.asm, name)?;
        let id = bind::core::add_component(&self.e, &mut self.vm, go, &ty)?;
        Ok(self.e.world()?.wrapper(id)?)
    }

    fn object(&mut self, position: Vec2) -> anyhow::Result<i32> {
        let go = bind::core::create_game_object(&self.e, &mut self.vm, None, "Physics", false)?;
        let mut w = self.e.world()?;
        let tr = w.transform_of(go)?;
        w.set_world_position(tr, position.extend(0.))?;
        Ok(go)
    }

    fn body(&mut self, position: Vec2, mass: f64) -> anyhow::Result<(i32, Value)> {
        let go = self.object(position)?;
        let rb = self.add(go, RB)?;
        let id = self.e.world()?.id(&rb)?;
        bind::props::update_fields(&self.e, id, |f| {
            bind::props::set_field(f, "m_GravityScale", managed::Value::Float(0.));
            bind::props::set_field(f, "m_Mass", managed::Value::Float(mass));
        })?;
        self.add(go, CIRCLE)?;
        Ok((go, rb))
    }

    fn set(&mut self, ty: &str, name: &str, obj: &Value, arg: Value) -> anyhow::Result<()> {
        let asm = if ty == "UnityEngine.Behaviour" { self.core } else { self.asm };
        let method = self.vm.find_method(asm, ty, name, 1)?;
        assert_eq!(self.vm.invoke(method, &[obj.clone(), arg])?, None, "{ty}.{name}");
        Ok(())
    }

    fn read(&mut self, ty: &str, name: &str, obj: &Value) -> anyhow::Result<Vec2> {
        let method = self.vm.find_method(self.asm, ty, name, 0)?;
        let v = self.vm.invoke(method, &[obj.clone()])?.context("expected Vector2")?;
        Ok(self.e.layouts.vec2(&mut self.vm, &v)?)
    }

    fn velocity(&mut self, rb: &Value) -> anyhow::Result<Vec2> {
        let name = if self.vm.find_method(self.asm, RB, "get_linearVelocity", 0).is_ok() {
            "get_linearVelocity"
        } else {
            "get_velocity"
        };
        self.read(RB, name, rb)
    }

    fn scalar(&mut self, ty: &str, name: &str, obj: &Value) -> anyhow::Result<f32> {
        let method = self.vm.find_method(self.asm, ty, name, 0)?;
        let value = self.vm.invoke(method, &[obj.clone()])?.context("expected float")?;
        Ok(f32_arg(&value)?)
    }

    fn step(&mut self) -> anyhow::Result<()> {
        Ok(fixed(&self.e, &mut self.vm)?)
    }

    fn move_at(&mut self, rb: &Value, velocity: Vec2) -> anyhow::Result<()> {
        let name = if self.vm.find_method(self.asm, RB, "set_linearVelocity", 1).is_ok() {
            "set_linearVelocity"
        } else {
            "set_velocity"
        };
        let v = self.e.layouts.new_vec2(&mut self.vm, velocity)?;
        self.set(RB, name, rb, v)
    }
}

#[test]
#[ignore = "requires original Unity Mono assemblies with Physics2D.IgnoreCollision"]
fn original_physics2d_ignore_collision_expires_on_disable_and_trigger_recovers() -> anyhow::Result<()> {
    let mut r = Rig::open()?;
    let source = r.object(Vec2::ZERO)?;
    let trigger = r.add(source, CIRCLE)?;
    r.set(COLLIDER, "set_usedByEffector", &trigger, Value::I32(1))?;
    r.set(COLLIDER, "set_isTrigger", &trigger, Value::I32(1))?;
    let ef = r.add(source, POINT)?;
    r.set(POINT, "set_forceMagnitude", &ef, Value::F32(10.))?;
    let (go, body) = r.body(Vec2::X * 0.7, 1.)?;
    let other = {
        let w = r.e.world()?;
        let id = w.go(go)?.components.iter().find(|&&id| w.obj(id).is_ok_and(|o| o.class == 58));
        w.wrapper(*id.context("circle collider")?)?
    };
    let ignore = r.vm.find_method(r.asm, P2, "IgnoreCollision", 3)?;
    let query = r.vm.find_method(r.asm, P2, "GetIgnoreCollision", 2)?;
    let set = |r: &mut Rig| -> anyhow::Result<()> {
        assert_eq!(r.vm.invoke(ignore.clone(), &[trigger.clone(), other.clone(), Value::I32(1)])?, None);
        Ok(())
    };
    let get = |r: &mut Rig| -> anyhow::Result<bool> {
        Ok(r.vm.invoke(query.clone(), &[other.clone(), trigger.clone()])?.context("ignore flag")?.as_i32()? != 0)
    };
    set(&mut r)?;
    assert!(get(&mut r)?);
    r.step()?;
    assert_eq!(r.velocity(&body)?, Vec2::ZERO);
    r.set("UnityEngine.Behaviour", "set_enabled", &trigger, Value::I32(0))?;
    assert!(!get(&mut r)?);
    set(&mut r)?;
    r.set("UnityEngine.Behaviour", "set_enabled", &trigger, Value::I32(1))?;
    assert!(!get(&mut r)?);
    r.step()?;
    assert!(r.velocity(&body)?.distance(Vec2::X * 0.2) < 1e-4);
    set(&mut r)?;
    bind::core::set_active(&r.e, &mut r.vm, source, false)?;
    r.step()?;
    bind::core::set_active(&r.e, &mut r.vm, source, true)?;
    assert!(!get(&mut r)?);
    r.step()?;
    assert!(r.velocity(&body)?.distance(Vec2::X * 0.4) < 1e-4);
    // Neither GetIgnoreCollision nor the next simulation sees the
    // inactive interval. Both callbacks must invalidate the pair at once.
    set(&mut r)?;
    assert!(get(&mut r)?);
    r.set("UnityEngine.Behaviour", "set_enabled", &trigger, Value::I32(0))?;
    r.set("UnityEngine.Behaviour", "set_enabled", &trigger, Value::I32(1))?;
    assert!(!get(&mut r)?);
    set(&mut r)?;
    assert!(get(&mut r)?);
    bind::core::set_active(&r.e, &mut r.vm, source, false)?;
    bind::core::set_active(&r.e, &mut r.vm, source, true)?;
    assert!(!get(&mut r)?);
    // Reparenting between active objects preserves the pair. Dropping
    // activeInHierarchy under a disabled parent invalidates it, even if
    // the collider returns to its original parent within the same frame.
    let active = r.object(Vec2::ZERO)?;
    let inactive = r.object(Vec2::ZERO)?;
    bind::core::set_active(&r.e, &mut r.vm, inactive, false)?;
    let reparent = r.vm.find_method(r.core, "UnityEngine.Transform", "SetParent", 2)?;
    let attach = |r: &mut Rig, owner| -> anyhow::Result<()> {
        let (child, parent) = {
            let w = r.e.world()?;
            (w.wrapper(w.transform_of(source)?)?, w.wrapper(w.transform_of(owner)?)?)
        };
        assert_eq!(r.vm.invoke(reparent.clone(), &[child, parent, Value::I32(1)])?, None);
        Ok(())
    };
    set(&mut r)?;
    attach(&mut r, active)?;
    assert!(get(&mut r)?);
    attach(&mut r, inactive)?;
    assert!(!r.e.world()?.active_in_hierarchy(source));
    attach(&mut r, active)?;
    assert!(r.e.world()?.active_in_hierarchy(source));
    assert!(!get(&mut r)?);
    r.step()?;
    assert!(r.velocity(&body)?.distance(Vec2::X * 0.6) < 1e-4);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with PlatformEffector2D"]
fn original_physics2d_platform_effector_passes_then_catches_and_disables() -> anyhow::Result<()> {
    const PLATFORM: &str = "UnityEngine.PlatformEffector2D";
    const BOX: &str = "UnityEngine.BoxCollider2D";
    let mut r = Rig::open()?;
    let source = r.object(Vec2::ZERO)?;
    let slab = r.add(source, BOX)?;
    let size = r.e.layouts.new_vec2(&mut r.vm, Vec2::new(8., 1.))?;
    r.set(BOX, "set_size", &slab, size)?;
    r.set(COLLIDER, "set_usedByEffector", &slab, Value::I32(1))?;
    let ef = r.add(source, PLATFORM)?;
    r.set(PLATFORM, "set_surfaceArc", &ef, Value::F32(120.))?;
    r.set(PLATFORM, "set_useOneWay", &ef, Value::I32(1))?;
    let (_, lower) = r.body(Vec2::new(-2., -1.), 1.)?;
    let (_, upper) = r.body(Vec2::new(2., 1.), 1.)?;
    r.move_at(&lower, Vec2::Y * 4.)?;
    r.move_at(&upper, Vec2::NEG_Y * 4.)?;
    for _ in 0..30 { r.step()?; }
    let y = r.read(RB, "get_position", &lower)?.y;
    assert!(y > 1.2, "caught while rising at {y}");
    assert!(r.read(RB, "get_position", &upper)?.y > 0.9);
    r.move_at(&lower, Vec2::NEG_Y * 4.)?;
    for _ in 0..16 { r.step()?; }
    let y = r.read(RB, "get_position", &lower)?.y;
    assert!(y > 0.9 && y < 1.1, "missed landing at {y}");
    r.set(PLATFORM, "set_useOneWay", &ef, Value::I32(0))?;
    let (_, blocked) = r.body(Vec2::NEG_Y, 1.)?;
    r.move_at(&blocked, Vec2::Y * 4.)?;
    for _ in 0..12 { r.step()?; }
    assert!(r.read(RB, "get_position", &blocked)?.y < -0.9);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with SurfaceEffector2D"]
fn original_physics2d_surface_effector_speed_scale_and_contact_spin() -> anyhow::Result<()> {
    const BELT: &str = "UnityEngine.SurfaceEffector2D";
    const BOX: &str = "UnityEngine.BoxCollider2D";
    let mut r = Rig::open()?;
    let source = r.object(Vec2::ZERO)?;
    let slab = r.add(source, BOX)?;
    let size = r.e.layouts.new_vec2(&mut r.vm, Vec2::new(6., 1.))?;
    r.set(BOX, "set_size", &slab, size)?;
    r.set(COLLIDER, "set_usedByEffector", &slab, Value::I32(1))?;
    let ef = r.add(source, BELT)?;
    r.set(BELT, "set_speed", &ef, Value::F32(4.))?;
    r.set(BELT, "set_forceScale", &ef, Value::F32(0.5))?;
    r.set(BELT, "set_useContactForce", &ef, Value::I32(0))?;
    let (_, upper) = r.body(Vec2::Y, 2.)?;
    let (_, lower) = r.body(Vec2::NEG_Y, 1.)?;
    let (_, outside) = r.body(Vec2::Y * 3., 1.)?;
    r.step()?;
    assert!((r.velocity(&upper)?.x - 2.).abs() < 0.01);
    assert!((r.velocity(&lower)?.x + 2.).abs() < 0.01);
    assert!(r.scalar(RB, "get_angularVelocity", &upper)?.abs() < 0.1);
    assert_eq!(r.velocity(&outside)?, Vec2::ZERO);
    r.set(BELT, "set_forceScale", &ef, Value::F32(0.))?;
    r.step()?;
    assert!((r.velocity(&upper)?.x - 2.).abs() < 0.01);
    r.set(BELT, "set_forceScale", &ef, Value::F32(1.))?;
    r.set(BELT, "set_useContactForce", &ef, Value::I32(1))?;
    r.set(BELT, "set_speed", &ef, Value::F32(-1.))?;
    r.step()?;
    assert!(r.velocity(&upper)?.x < 0.);
    assert!(r.scalar(RB, "get_angularVelocity", &upper)? < -1.);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with BuoyancyEffector2D"]
fn original_physics2d_buoyancy_effector_surface_balance_and_flow() -> anyhow::Result<()> {
    const FLUID: &str = "UnityEngine.BuoyancyEffector2D";
    let mut r = Rig::open()?;
    let source = r.object(Vec2::new(0., 1.))?;
    let trigger = r.add(source, CIRCLE)?;
    r.set(CIRCLE, "set_radius", &trigger, Value::F32(6.))?;
    r.set(COLLIDER, "set_usedByEffector", &trigger, Value::I32(1))?;
    r.set(COLLIDER, "set_isTrigger", &trigger, Value::I32(1))?;
    let ef = r.add(source, FLUID)?;
    r.set(FLUID, "set_surfaceLevel", &ef, Value::F32(-1.))?;
    r.set(FLUID, "set_density", &ef, Value::F32(1.))?;
    let modern = r.vm.find_method(r.asm, FLUID, "set_linearDamping", 1).is_ok();
    let drag = if modern { "set_linearDamping" } else { "set_linearDrag" };
    r.set(FLUID, drag, &ef, Value::F32(0.))?;
    r.set(FLUID, "set_flowAngle", &ef, Value::F32(0.))?;
    r.set(FLUID, "set_flowMagnitude", &ef, Value::F32(-10.))?;
    let (_, wet) = r.body(Vec2::new(-2., -1.), 1.)?;
    let (_, half) = r.body(Vec2::ZERO, 1.)?;
    let (_, dry) = r.body(Vec2::new(2., 1.), 1.)?;
    for rb in [&wet, &half, &dry] {
        r.set(RB, "set_gravityScale", rb, Value::F32(1.))?;
    }
    r.step()?;
    let fall = r.velocity(&dry)?;
    assert!(fall.y < -0.18 && fall.x.abs() < 1e-5, "{fall:?}");
    let v = r.velocity(&wet)?;
    assert!(v.x < 0. && v.y.abs() < 1e-4, "{v:?}");
    let partial = r.velocity(&half)?;
    assert!(partial.x < 0. && (partial.y - fall.y * 0.5).abs() < 1e-4, "{partial:?}");
    assert!(r.scalar(RB, "get_angularVelocity", &wet)?.abs() < 1e-4);
    assert!(r.scalar(RB, "get_angularVelocity", &half)? < 0.);
    r.set(FLUID, "set_flowMagnitude", &ef, Value::F32(0.))?;
    r.set(FLUID, drag, &ef, Value::F32(8.))?;
    r.set(FLUID, "set_density", &ef, Value::F32(2.))?;
    r.step()?;
    let moved = r.velocity(&wet)?;
    assert!(moved.y > 0. && moved.x > v.x && moved.x < 0., "{moved:?}");
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with AreaEffector2D.useGlobalAngle"]
fn original_physics2d_area_effector_global_local_and_lever_arm() -> anyhow::Result<()> {
    const AREA: &str = "UnityEngine.AreaEffector2D";
    let mut r = Rig::open()?;
    let source = r.object(Vec2::X * 2.)?;
    {
        let mut w = r.e.world()?;
        let tr = w.transform_of(source)?;
        w.set_world_rotation(tr, Quat::from_rotation_z(std::f32::consts::FRAC_PI_2))?;
    }
    let trigger = r.add(source, CIRCLE)?;
    r.set(COLLIDER, "set_usedByEffector", &trigger, Value::I32(1))?;
    r.set(COLLIDER, "set_isTrigger", &trigger, Value::I32(1))?;
    let ef = r.add(source, AREA)?;
    r.set(AREA, "set_forceAngle", &ef, Value::F32(0.))?;
    r.set(AREA, "set_forceMagnitude", &ef, Value::F32(20.))?;
    let (go, rb) = r.body(Vec2::ZERO, 2.)?;
    let right = r.add(go, CIRCLE)?;
    let offset = r.e.layouts.new_vec2(&mut r.vm, Vec2::X * 2.)?;
    r.set(COLLIDER, "set_offset", &right, offset)?;
    // Only the right collider overlaps. A global force at the body centre
    // translates it, while a local force at the collider spins it as well.
    r.set(AREA, "set_useGlobalAngle", &ef, Value::I32(1))?;
    r.set(AREA, "set_forceTarget", &ef, Value::I32(0))?;
    r.step()?;
    assert!(r.velocity(&rb)?.distance(Vec2::X * 0.2) < 1e-4);
    assert!(r.scalar(RB, "get_angularVelocity", &rb)?.abs() < 1e-4);
    r.set(AREA, "set_useGlobalAngle", &ef, Value::I32(0))?;
    r.set(AREA, "set_forceTarget", &ef, Value::I32(1))?;
    r.step()?;
    let v = r.velocity(&rb)?;
    assert!(v.distance(Vec2::splat(0.2)) < 1e-4, "{v:?}");
    assert!(r.scalar(RB, "get_angularVelocity", &rb)? > 0.);
    r.set("UnityEngine.Behaviour", "set_enabled", &ef, Value::I32(0))?;
    r.step()?;
    assert!(r.velocity(&rb)?.distance(v) < 1e-4);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono Physics2D and Core modules or monolithic UnityEngine"]
fn original_physics2d_point_effector_force_selection_and_mask() -> anyhow::Result<()> {
    let mut r = Rig::open()?;
    let source = r.object(Vec2::new(10., 0.))?;
    let trigger = r.add(source, CIRCLE)?;
    let ef = r.add(source, POINT)?;
    let offset = r.e.layouts.new_vec2(&mut r.vm, Vec2::new(3., 0.))?;
    r.set(COLLIDER, "set_offset", &trigger, offset)?;
    r.set(CIRCLE, "set_radius", &trigger, Value::F32(6.))?;
    r.set(COLLIDER, "set_usedByEffector", &trigger, Value::I32(1))?;
    r.set(COLLIDER, "set_isTrigger", &trigger, Value::I32(1))?;
    r.set(POINT, "set_forceSource", &ef, Value::I32(1))?;
    r.set(POINT, "set_forceTarget", &ef, Value::I32(0))?;
    r.set(POINT, "set_forceMode", &ef, Value::I32(2))?;
    r.set(POINT, "set_distanceScale", &ef, Value::F32(0.5))?;
    r.set(POINT, "set_forceMagnitude", &ef, Value::F32(80.))?;
    let (_, body) = r.body(Vec2::new(13., 4.), 2.)?;
    let (_, outside) = r.body(Vec2::new(13., 8.), 2.)?;
    for _ in 0..3 { assert_eq!(r.velocity(&body)?, Vec2::ZERO); }
    r.step()?;
    // Four metres scaled to two, inverse-square force 80/4, mass 2, dt .02.
    let v = r.velocity(&body)?;
    assert!(v.distance(Vec2::Y * 0.2) < 1e-4, "radial velocity {v:?}");
    assert_eq!(r.velocity(&outside)?, Vec2::ZERO);
    r.set(POINT, "set_forceSource", &ef, Value::I32(0))?;
    r.set(POINT, "set_forceMode", &ef, Value::I32(0))?;
    r.set(POINT, "set_forceMagnitude", &ef, Value::F32(-50.))?;
    r.step()?;
    let attracted = r.velocity(&body)?;
    let delta = Vec2::new(3., 4. + v.y * 0.02);
    assert!(attracted.distance(v - delta.normalize() * 0.5) < 1e-4, "{attracted:?}");
    r.set("UnityEngine.Effector2D", "set_colliderMask", &ef, Value::I32(0))?;
    r.step()?;
    assert!(r.velocity(&body)?.distance(attracted) < 1e-5);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with Area and Point effectors"]
fn original_physics2d_effector_damping_adds_to_body_without_changing_properties() -> anyhow::Result<()> {
    for ty in ["UnityEngine.AreaEffector2D", POINT] {
        let mut r = Rig::open()?;
        let source = r.object(Vec2::ZERO)?;
        let trigger = r.add(source, CIRCLE)?;
        r.set(CIRCLE, "set_radius", &trigger, Value::F32(5.))?;
        r.set(COLLIDER, "set_usedByEffector", &trigger, Value::I32(1))?;
        r.set(COLLIDER, "set_isTrigger", &trigger, Value::I32(1))?;
        let ef = r.add(source, ty)?;
        // Unity 6000.0 renamed Rigidbody2D.drag ahead of Effector2D.
        let names = |owner| {
            if r.vm.find_method(r.asm, owner, "set_linearDamping", 1).is_ok() {
                ("set_linearDamping", "set_angularDamping", "get_linearDamping")
            } else {
                ("set_drag", "set_angularDrag", "get_drag")
            }
        };
        let (linear, angular, getter) = names(RB);
        let (ef_linear, ef_angular, _) = names(ty);
        r.set(ty, ef_linear, &ef, Value::F32(6.))?;
        r.set(ty, ef_angular, &ef, Value::F32(10.))?;
        let (_, light) = r.body(Vec2::NEG_Y * 2., 1.)?;
        let (_, heavy) = r.body(Vec2::Y * 2., 10.)?;
        let (_, control) = r.body(Vec2::Y * 10., 1.)?;
        for body in [&light, &heavy, &control] {
            let outside = body == &control;
            r.set(RB, linear, body, Value::F32(if outside { 8. } else { 2. }))?;
            r.set(RB, angular, body, Value::F32(if outside { 11. } else { 1. }))?;
            r.move_at(body, Vec2::X * 5.)?;
            r.set(RB, "set_angularVelocity", body, Value::F32(90.))?;
        }
        for _ in 0..3 { r.step()?; }
        let speed = r.velocity(&control)?.x;
        let spin = r.scalar(RB, "get_angularVelocity", &control)?;
        assert!(speed > 0. && speed < 4. && spin > 0. && spin < 75.);
        for body in [&light, &heavy] {
            assert!((r.velocity(body)?.x - speed).abs() < 1e-4);
            assert!((r.scalar(RB, "get_angularVelocity", body)? - spin).abs() < 1e-3);
            assert_eq!(r.scalar(RB, getter, body)?, 2.);
        }
        r.set("UnityEngine.Behaviour", "set_enabled", &ef, Value::I32(0))?;
        r.step()?;
        assert!(r.velocity(&light)?.x > r.velocity(&control)?.x);
        assert!(r.scalar(RB, "get_angularVelocity", &heavy)? > r.scalar(RB, "get_angularVelocity", &control)?);
    }
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with Area, Point and Buoyancy effectors"]
fn original_physics2d_signed_effector_variations() -> anyhow::Result<()> {
    const FLUID: &str = "UnityEngine.BuoyancyEffector2D";
    for ty in ["UnityEngine.AreaEffector2D", POINT, FLUID] {
        let mut r = Rig::open()?;
        let source = r.object(Vec2::ZERO)?;
        let trigger = r.add(source, CIRCLE)?;
        r.set(CIRCLE, "set_radius", &trigger, Value::F32(5.))?;
        r.set(COLLIDER, "set_usedByEffector", &trigger, Value::I32(1))?;
        r.set(COLLIDER, "set_isTrigger", &trigger, Value::I32(1))?;
        let ef = r.add(source, ty)?;
        let (magnitude, variation) = if ty == FLUID {
            r.set(ty, "set_surfaceLevel", &ef, Value::F32(2.))?;
            ("set_flowMagnitude", "set_flowVariation")
        } else {
            ("set_forceMagnitude", "set_forceVariation")
        };
        r.set(ty, magnitude, &ef, Value::F32(10.))?;
        let (_, body) = r.body(Vec2::X, 1.)?;
        for delta in [8., -8., 0.] {
            r.move_at(&body, Vec2::ZERO)?;
            r.set(ty, variation, &ef, Value::F32(delta))?;
            // The first sample of this engine random state is about 1/4.
            // A symmetric +/- distribution would invert both signs.
            let seed = [0, 1, 2, 0x20_0000];
            r.e.settings()?.random = seed;
            r.step()?;
            let speed = r.velocity(&body)?.x;
            let expected = (10. + delta * 0.25) * 0.02;
            assert!((speed - expected).abs() < 1e-4, "{ty} {delta}: {speed}");
            if delta == 0. { assert_eq!(r.e.settings()?.random, seed); }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with Physics2D.Simulate"]
fn original_physics2d_simulation_mode_fixed_update_script_and_legacy_alias() -> anyhow::Result<()> {
    let mut r = Rig::open()?;
    let modern = r.vm.find_method(r.asm, P2, "get_simulationMode", 0).is_ok();
    let (getter, setter) = if modern {
        ("get_simulationMode", "set_simulationMode")
    } else {
        ("get_autoSimulation", "set_autoSimulation")
    };
    let get = |r: &mut Rig, name: &str| -> anyhow::Result<i32> {
        let method = r.vm.find_method(r.asm, P2, name, 0)?;
        Ok(r.vm.invoke(method, &[])?.context("expected simulation setting")?.as_i32()?)
    };
    let set = |r: &mut Rig, name: &str, value| -> anyhow::Result<()> {
        let method = r.vm.find_method(r.asm, P2, name, 1)?;
        assert_eq!(r.vm.invoke(method, &[Value::I32(value)])?, None);
        Ok(())
    };
    let frame = |r: &mut Rig, dt| -> anyhow::Result<()> {
        r.e.clock.lock().map_err(|_| anyhow::anyhow!("clock lock"))?.delta = dt;
        bind::playerloop::native_step(&r.e, &mut r.vm, "Update", "ScriptRunBehaviourUpdate")?;
        Ok(())
    };
    let (_, body) = r.body(Vec2::ZERO, 1.)?;
    r.move_at(&body, Vec2::X)?;
    let position = |r: &mut Rig, expected: f32| -> anyhow::Result<()> {
        let x = r.read(RB, "get_position", &body)?.x;
        assert!((x - expected).abs() < 1e-4, "position {x}, expected {expected}");
        Ok(())
    };
    assert_eq!(get(&mut r, getter)?, if modern { 0 } else { 1 });
    r.step()?;
    frame(&mut r, 0.05)?;
    position(&mut r, 0.02)?;
    set(&mut r, setter, if modern { 2 } else { 0 })?;
    assert_eq!(get(&mut r, getter)?, if modern { 2 } else { 0 });
    r.step()?;
    frame(&mut r, 0.05)?;
    position(&mut r, 0.02)?;
    let explicit = r.vm.find_method(r.asm, P2, "Simulate", 1)?;
    let ok = r.vm.invoke(explicit, &[Value::F32(0.03)])?.context("Simulate result")?;
    assert_ne!(ok.as_i32()?, 0);
    position(&mut r, 0.05)?;
    if modern {
        set(&mut r, setter, 1)?;
        assert_eq!(auto::static_fields(&r.e, P2)?.0.int("m_SimulationMode"), Some(1));
        r.step()?;
        frame(&mut r, 0.)?;
        position(&mut r, 0.05)?;
        frame(&mut r, 0.05)?;
        position(&mut r, 0.1)?;
        if r.e.since(6000, 2) {
            // Both obsolete wrappers in 6000.2–7 have exactly newobj
            // NotSupportedException::.ctor(); throw. A MethodDef here
            // doesn't mean the old API can still change the simulation.
            for (name, args) in [
                ("get_autoSimulation", vec![]),
                ("set_autoSimulation", vec![Value::I32(0)]),
                ("set_autoSimulation", vec![Value::I32(1)]),
            ] {
                let method = r.vm.find_method(r.asm, P2, name, args.len())?;
                let err = r.vm.invoke(method, &args).expect_err("removed simulation alias");
                assert!(
                    matches!(&err, crysirror_dotnet::clr::Error::Managed { type_name, .. }
                        if type_name == "System.NotSupportedException"),
                    "{name}: {err}"
                );
                assert_eq!(get(&mut r, getter)?, 1);
                position(&mut r, 0.1)?;
            }
            set(&mut r, setter, 0)?;
            assert_eq!(get(&mut r, getter)?, 0);
        } else if r.vm.find_method(r.asm, P2, "get_autoSimulation", 0).is_ok() {
            // Exercise the original managed compatibility wrappers.
            assert_eq!(get(&mut r, "get_autoSimulation")?, 1);
            set(&mut r, "set_autoSimulation", 0)?;
            assert_eq!(get(&mut r, getter)?, 2);
            set(&mut r, "set_autoSimulation", 1)?;
            assert_eq!(get(&mut r, getter)?, 0);
        } else {
            set(&mut r, setter, 0)?;
        }
    } else {
        assert_eq!(auto::static_fields(&r.e, P2)?.0.bool("m_AutoSimulation"), Some(false));
        set(&mut r, setter, 1)?;
    }
    r.step()?;
    frame(&mut r, 0.05)?;
    position(&mut r, if modern { 0.12 } else { 0.07 })
}

#[test]
#[ignore = "requires original Unity Mono assemblies with Physics2D.Simulate"]
fn original_physics2d_force_uses_actual_step_and_impulse_does_not_scale() -> anyhow::Result<()> {
    let mut r = Rig::open()?;
    let (_, linear) = r.body(Vec2::ZERO, 2.)?;
    let (_, off_axis) = r.body(Vec2::Y * 4., 2.)?;
    let (_, torque) = r.body(Vec2::Y * 8., 2.)?;
    let (_, impulse) = r.body(Vec2::Y * 12., 2.)?;
    let add = r.vm.find_method(r.asm, RB, "AddForce", 2)?;
    let relative = r.vm.find_method(r.asm, RB, "AddRelativeForce", 2)?;
    let at = r.vm.find_method(r.asm, RB, "AddForceAtPosition", 3)?;
    let turn = r.vm.find_method(r.asm, RB, "AddTorque", 2)?;
    let step = r.vm.find_method(r.asm, P2, "Simulate", 1)?;
    let x = r.e.layouts.new_vec2(&mut r.vm, Vec2::X * 10.)?;
    let y = r.e.layouts.new_vec2(&mut r.vm, Vec2::Y * 5.)?;
    let j = r.e.layouts.new_vec2(&mut r.vm, Vec2::Y)?;
    r.vm.invoke(add.clone(), &[linear.clone(), x, Value::I32(0)])?;
    r.vm.invoke(relative, &[linear.clone(), y, Value::I32(0)])?;
    r.vm.invoke(add.clone(), &[linear.clone(), j, Value::I32(1)])?;
    // A 2 N force one metre above B's centre and a -2 Nm torque on C
    // must generate the same spin as a -0.08 Nms angular impulse on D.
    let f = r.e.layouts.new_vec2(&mut r.vm, Vec2::X * 2.)?;
    let p = r.e.layouts.new_vec2(&mut r.vm, Vec2::Y * 5.)?;
    r.vm.invoke(at, &[off_axis.clone(), f, p, Value::I32(0)])?;
    r.vm.invoke(turn.clone(), &[torque.clone(), Value::F32(-2.), Value::I32(0)])?;
    r.vm.invoke(turn, &[impulse.clone(), Value::F32(-0.08), Value::I32(1)])?;
    let ok = r.vm.invoke(step.clone(), &[Value::F32(0.04)])?.context("Simulate result")?;
    assert_ne!(ok.as_i32()?, 0);
    assert!(r.velocity(&linear)?.distance(Vec2::new(0.2, 0.6)) < 1e-4);
    assert!(r.velocity(&off_axis)?.distance(Vec2::X * 0.04) < 1e-4);
    let reference = r.scalar(RB, "get_angularVelocity", &impulse)?;
    assert!(reference < -1.);
    for body in [&off_axis, &torque] {
        assert!((r.scalar(RB, "get_angularVelocity", body)? - reference).abs() < 1e-3);
    }
    let ok = r.vm.invoke(step, &[Value::F32(0.01)])?.context("Simulate result")?;
    assert_ne!(ok.as_i32()?, 0);
    assert!(r.velocity(&linear)?.distance(Vec2::new(0.2, 0.6)) < 1e-4);
    if let Ok(mode) = r.vm.find_method(r.asm, P2, "set_simulationMode", 1) {
        r.vm.invoke(mode, &[Value::I32(1)])?;
        let x = r.e.layouts.new_vec2(&mut r.vm, Vec2::X * 10.)?;
        r.vm.invoke(add, &[linear.clone(), x, Value::I32(0)])?;
        for dt in [0., 0.05] {
            r.e.clock.lock().map_err(|_| anyhow::anyhow!("clock lock"))?.delta = dt;
            update(&r.e, &mut r.vm)?;
            assert!(r.velocity(&linear)?.distance(Vec2::new(0.2 + dt * 5., 0.6)) < 1e-4);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with Physics2D.Simulate"]
fn original_physics2d_manual_step_reactions_survive_body_queries() -> anyhow::Result<()> {
    const FRICTION: &str = "UnityEngine.FrictionJoint2D";
    let mut r = Rig::open()?;
    let (go, body) = r.body(Vec2::ZERO, 1.)?;
    let joint = r.add(go, FRICTION)?;
    r.set(FRICTION, "set_maxForce", &joint, Value::F32(10.))?;
    r.set(FRICTION, "set_maxTorque", &joint, Value::F32(0.5))?;
    r.move_at(&body, Vec2::X * 3.)?;
    r.set(RB, "set_angularVelocity", &body, Value::F32(180.))?;
    let step = r.vm.find_method(r.asm, P2, "Simulate", 1)?;
    let force = r.vm.find_method(r.asm, JOINT, "GetReactionForce", 1)?;
    let torque = r.vm.find_method(r.asm, JOINT, "GetReactionTorque", 1)?;
    let check = |r: &mut Rig, duration: f32, scale: f32| -> anyhow::Result<()> {
        let args = [joint.clone(), Value::F32(duration)];
        let f = r.vm.invoke(force.clone(), &args)?.context("expected force")?;
        let t = r.vm.invoke(torque.clone(), &args)?.context("expected torque")?;
        let f = r.e.layouts.vec2(&mut r.vm, &f)?;
        assert!(f.distance(Vec2::NEG_X * (10. * scale)) < 1e-4, "{duration}: {f:?}");
        assert!((f32_arg(&t)? + 0.5 * scale).abs() < 1e-4, "{duration}: {t:?}");
        Ok(())
    };
    let mut expected = 3.;
    for dt in [0.04, 0.01] {
        let ok = r.vm.invoke(step.clone(), &[Value::F32(dt)])?.context("expected Simulate result")?;
        assert_ne!(ok.as_i32()?, 0);
        check(&mut r, dt, 1.)?;
        expected -= 10. * dt;
        assert!((r.velocity(&body)?.x - expected).abs() < 1e-4);
        assert!(r.scalar(RB, "get_angularVelocity", &body)? > 0.);
        // Both observers sync the world through with_body. The force and
        // torque must still represent the same impulse over the supplied
        // duration, independent of the harness fixed delta of 0.02.
        check(&mut r, dt, 1.)?;
        check(&mut r, 0.02, dt / 0.02)?;
    }
    Ok(())
}

fn check_joint_break(with_listener: bool) -> anyhow::Result<()> {
    const FRICTION: &str = "UnityEngine.FrictionJoint2D";
    let mut r = Rig::open()?;
    let listener = if with_listener {
        let asm = r.vm.load_assembly(&fs::read(env::var("UNITY_JOINT_BREAK_PROBE")?)?)?;
        Some(r.vm.find_type(asm, "JointBreakProbe")?)
    } else {
        None
    };
    let configurable = r.vm.find_method(r.asm, JOINT, "set_breakAction", 1).is_ok();
    let mut cases = Vec::new();
    for action in if configurable { 0..=3 } else { 3..=3 } {
        let (go, body) = r.body(Vec2::new(0., action as f32 * 3.), 1.)?;
        let joint = r.add(go, FRICTION)?;
        let id = r.e.world()?.id(&joint)?;
        r.set(FRICTION, "set_maxForce", &joint, Value::F32(10.))?;
        r.set(JOINT, "set_breakForce", &joint, Value::F32(5.))?;
        if configurable {
            r.set(JOINT, "set_breakAction", &joint, Value::I32(action))?;
        }
        let probe = if let Some(ty) = &listener {
            let script = bind::core::add_component(&r.e, &mut r.vm, go, ty)?;
            Some(r.e.world()?.wrapper(script)?.as_object()?)
        } else {
            None
        };
        r.move_at(&body, Vec2::X * 3.)?;
        cases.push((action, id, body, joint, probe));
    }
    // Infinite linear threshold, negative torque alone must break.
    let (go, rotor) = r.body(Vec2::new(0., 15.), 1.)?;
    let turning = r.add(go, FRICTION)?;
    let turn_id = r.e.world()?.id(&turning)?;
    r.set(FRICTION, "set_maxTorque", &turning, Value::F32(1.))?;
    r.set(JOINT, "set_breakTorque", &turning, Value::F32(0.1))?;
    r.set(RB, "set_angularVelocity", &rotor, Value::F32(90.))?;
    r.step()?;
    assert!(!r.e.world()?.objects.contains_key(&turn_id));
    for (action, id, body, joint, probe) in &cases {
        let active = r.e.world()?.objects.get(id).map(|o| {
            let Kind::Component(c) = &o.kind else { panic!("joint component") };
            c.enabled
        });
        assert_eq!(active, (*action != 3).then_some(*action != 2), "action {action}");
        assert_eq!(sim(&r.e)?.as_ref().unwrap().fixed_joints.contains_key(id), *action < 2);
        assert!((r.velocity(body)?.x - 2.8).abs() < 1e-4);
        if *action < 2 {
            let force = r.read(JOINT, "get_reactionForce", joint)?;
            assert!(force.distance(-Vec2::X * 10.) < 1e-4, "{force:?}");
        }
        if let Some(probe) = probe {
            let calls = r.vm.get_field(*probe, "calls")?.as_i32()?;
            assert_eq!(calls, i32::from(*action != 0), "action {action}");
            if calls > 0 {
                assert_eq!(&r.vm.get_field(*probe, "seen")?, joint);
                assert_eq!(r.vm.get_field(*probe, "wasEnabled")?.as_i32()?, 1);
                assert!((f32_arg(&r.vm.get_field(*probe, "forceX")?)? + 10.).abs() < 1e-4);
            }
        }
    }
    r.step()?;
    for (action, _, body, _, _) in &cases {
        let expected = if *action < 2 { 2.6 } else { 2.8 };
        assert!((r.velocity(body)?.x - expected).abs() < 1e-4, "action {action}");
    }
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with FrictionJoint2D"]
fn original_physics2d_joint_break_actions() -> anyhow::Result<()> {
    check_joint_break(false)
}

#[test]
#[ignore = "requires UNITY_JOINT_BREAK_PROBE built from JointBreakProbe.cs against this Unity version"]
fn managed_joint_break_listener() -> anyhow::Result<()> {
    check_joint_break(true)
}

#[test]
#[ignore = "requires JointBreakAction2D and UNITY_JOINT_BREAK_PROBE built with redirect support"]
fn managed_joint_break_redirect_inside_callback() -> anyhow::Result<()> {
    const FRICTION: &str = "UnityEngine.FrictionJoint2D";
    let mut r = Rig::open()?;
    let asm = r.vm.load_assembly(&fs::read(env::var("UNITY_JOINT_BREAK_PROBE")?)?)?;
    let listener = r.vm.find_type(asm, "JointBreakRedirectProbe")?;
    let mut cases = Vec::new();
    for action in [2, 3] {
        let (go, body) = r.body(Vec2::Y * (action as f32 * 3.), 1.)?;
        let joint = r.add(go, FRICTION)?;
        let script = bind::core::add_component(&r.e, &mut r.vm, go, &listener)?;
        let probe = r.e.world()?.wrapper(script)?.as_object()?;
        r.set(JOINT, "set_breakAction", &joint, Value::I32(action))?;
        r.set(JOINT, "set_breakForce", &joint, Value::F32(5.))?;
        r.set(FRICTION, "set_maxForce", &joint, Value::F32(10.))?;
        r.move_at(&body, Vec2::X * 3.)?;
        cases.push((action, body, joint, probe));
    }
    r.step()?;
    r.step()?;
    for (action, body, joint, probe) in cases {
        assert_eq!(r.vm.get_field(probe, "calls")?.as_i32()?, 1);
        let method = r.vm.find_method(r.asm, JOINT, "get_breakAction", 0)?;
        let updated = r.vm.invoke(method, &[joint])?.context("expected breakAction")?.as_i32()?;
        assert_eq!(updated, if action == 3 { 2 } else { 0 });
        let expected = if action == 3 { 2.8 } else { 2.6 };
        assert!((r.velocity(&body)?.x - expected).abs() < 1e-4);
    }
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with RelativeJoint2D"]
fn original_physics2d_relative_joint_world_target_and_paired_reaction() -> anyhow::Result<()> {
    const RELATIVE: &str = "UnityEngine.RelativeJoint2D";
    let mut r = Rig::open()?;
    let (go, own) = r.body(Vec2::new(2., 4.), 1.)?;
    let (root, other) = r.body(Vec2::new(2., 1.), 1.)?;
    {
        let mut w = r.e.world()?;
        let tr = w.transform_of(root)?;
        w.set_world_rotation(tr, Quat::from_rotation_z(std::f32::consts::FRAC_PI_2))?;
    }
    let joint = r.add(go, RELATIVE)?;
    r.set(JOINT, "set_connectedBody", &joint, other.clone())?;
    r.set(RELATIVE, "set_autoConfigureOffset", &joint, Value::I32(1))?;
    r.step()?;
    let local = r.read(RELATIVE, "get_linearOffset", &joint)?;
    assert!(local.distance(Vec2::X * 3.) < 1e-4, "{local:?}");
    let angle = r.scalar(RELATIVE, "get_angularOffset", &joint)?;
    assert!((angle + 90.).abs() < 1e-3, "{angle}");
    let goal = r.read(RELATIVE, "get_target", &joint)?;
    assert!(goal.distance(Vec2::new(2., 4.)) < 1e-4, "target {goal:?}");
    r.set(RELATIVE, "set_autoConfigureOffset", &joint, Value::I32(0))?;
    let offset = r.e.layouts.new_vec2(&mut r.vm, Vec2::X * 2.)?;
    r.set(RELATIVE, "set_linearOffset", &joint, offset)?;
    r.set(RELATIVE, "set_maxForce", &joint, Value::F32(10.))?;
    r.set(RELATIVE, "set_maxTorque", &joint, Value::F32(0.))?;
    r.step()?;
    let velocity = r.velocity(&own)?;
    assert!(velocity.distance(Vec2::NEG_Y * 0.2) < 1e-4, "{velocity:?}");
    assert!((r.velocity(&other)? + velocity).length() < 1e-4);
    let moved = r.read(RELATIVE, "get_target", &joint)?;
    assert!((moved.y - 3.004).abs() < 1e-4, "target {moved:?}");
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with FrictionJoint2D and TargetJoint2D"]
fn original_physics2d_friction_joint_and_target_limit_diagonal_impulses() -> anyhow::Result<()> {
    const FRICTION: &str = "UnityEngine.FrictionJoint2D";
    const TARGET: &str = "UnityEngine.TargetJoint2D";
    let mut r = Rig::open()?;
    let (go, brake) = r.body(Vec2::ZERO, 2.)?;
    let friction = r.add(go, FRICTION)?;
    r.set(FRICTION, "set_maxForce", &friction, Value::F32(10.))?;
    r.set(FRICTION, "set_maxTorque", &friction, Value::F32(100.))?;
    r.move_at(&brake, Vec2::new(3., 4.))?;
    r.set(RB, "set_angularVelocity", &brake, Value::F32(90.))?;
    let (go, driven) = r.body(Vec2::new(10., 0.), 2.)?;
    let target = r.add(go, TARGET)?;
    r.set(TARGET, "set_autoConfigureTarget", &target, Value::I32(0))?;
    let goal = r.e.layouts.new_vec2(&mut r.vm, Vec2::new(13., 4.))?;
    r.set(TARGET, "set_target", &target, goal)?;
    r.set(TARGET, "set_frequency", &target, Value::F32(3.))?;
    r.set(TARGET, "set_maxForce", &target, Value::F32(10.))?;
    r.step()?;
    // 10 N * .02 s / 2 kg is 0.1 m/s along (3,4), not 0.1 per component.
    let delta = Vec2::new(0.06, 0.08);
    let slowed = r.velocity(&brake)?;
    assert!(slowed.distance(Vec2::new(3., 4.) - delta) < 1e-4, "{slowed:?}");
    assert!(r.scalar(RB, "get_angularVelocity", &brake)?.abs() < 0.01);
    let pulled = r.velocity(&driven)?;
    assert!(pulled.distance(delta) < 1e-4, "{pulled:?}");
    r.set(TARGET, "set_maxForce", &target, Value::F32(0.))?;
    r.set(FRICTION, "set_maxForce", &friction, Value::F32(0.))?;
    r.step()?;
    assert!(r.velocity(&brake)?.distance(slowed) < 1e-4);
    assert!(r.velocity(&driven)?.distance(pulled) < 1e-4);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with SliderJoint2D and WheelJoint2D"]
fn original_physics2d_slider_wheel_independent_translation_and_rotation() -> anyhow::Result<()> {
    const SLIDER: &str = "UnityEngine.SliderJoint2D";
    const WHEEL: &str = "UnityEngine.WheelJoint2D";
    let mut r = Rig::open()?;
    let (go, carriage) = r.body(Vec2::new(-3., 0.), 1.)?;
    let rail = r.add(go, SLIDER)?;
    r.set(SLIDER, "set_autoConfigureAngle", &rail, Value::I32(0))?;
    r.set(SLIDER, "set_angle", &rail, Value::F32(90.))?;
    let range = r.e.layouts.make(&mut r.vm, "UnityEngine.JointTranslationLimits2D", &[-0.5, 0.5])?;
    r.set(SLIDER, "set_limits", &rail, range)?;
    r.set(SLIDER, "set_useLimits", &rail, Value::I32(1))?;
    let drive = r.e.layouts.make(&mut r.vm, "UnityEngine.JointMotor2D", &[2., 1000.])?;
    r.set(SLIDER, "set_motor", &rail, drive)?;
    r.set(SLIDER, "set_useMotor", &rail, Value::I32(1))?;
    r.move_at(&carriage, Vec2::X * 4.)?;
    let (go, wheel) = r.body(Vec2::new(3., 0.), 1.)?;
    let axle = r.add(go, WHEEL)?;
    let suspension = r.e.layouts.make(&mut r.vm, "UnityEngine.JointSuspension2D", &[1., 2., 90.])?;
    r.set(WHEEL, "set_suspension", &axle, suspension)?;
    let spin = r.e.layouts.make(&mut r.vm, "UnityEngine.JointMotor2D", &[-90., 100.])?;
    r.set(WHEEL, "set_motor", &axle, spin)?;
    r.set(WHEEL, "set_useMotor", &axle, Value::I32(1))?;
    r.move_at(&wheel, Vec2::new(4., 3.))?;
    for _ in 0..4 { r.step()?; }
    let v = r.velocity(&carriage)?;
    assert!(v.distance(Vec2::Y * 2.) < 0.02, "rail {v:?}");
    assert!((r.scalar(SLIDER, "get_jointSpeed", &rail)? - 2.).abs() < 0.02);
    assert!((r.scalar(WHEEL, "get_jointSpeed", &axle)? + 90.).abs() < 1.);
    let lifted = r.scalar(WHEEL, "get_jointTranslation", &axle)?;
    assert!(lifted > 0.01, "suspension {lifted}");
    assert!(r.velocity(&wheel)?.x.abs() < 0.01);
    for _ in 0..36 { r.step()?; }
    let stopped = r.scalar(SLIDER, "get_jointTranslation", &rail)?;
    assert!((stopped - 0.5).abs() < 0.02, "rail stop {stopped}");
    assert!(r.scalar(WHEEL, "get_jointTranslation", &axle)?.abs() < lifted * 0.2);
    assert!(r.scalar(WHEEL, "get_jointAngle", &axle)? < -60.);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with DistanceJoint2D and SpringJoint2D"]
fn original_physics2d_distance_joint_slack_rod_and_spring() -> anyhow::Result<()> {
    const DISTANCE: &str = "UnityEngine.DistanceJoint2D";
    const SPRING: &str = "UnityEngine.SpringJoint2D";
    const ANCHOR: &str = "UnityEngine.AnchoredJoint2D";
    let mut r = Rig::open()?;
    let mut add = |ty: &str, y: f32| -> anyhow::Result<(Value, Value)> {
        let (go, body) = r.body(Vec2::new(3., y), 1.)?;
        let joint = r.add(go, ty)?;
        r.set(ANCHOR, "set_autoConfigureConnectedAnchor", &joint, Value::I32(0))?;
        let end = r.e.layouts.new_vec2(&mut r.vm, Vec2::new(0., y))?;
        r.set(ANCHOR, "set_connectedAnchor", &joint, end)?;
        r.set(ty, "set_autoConfigureDistance", &joint, Value::I32(1))?;
        Ok((body, joint))
    };
    let (rod_body, rod) = add(DISTANCE, 0.)?;
    let (tether_body, tether) = add(DISTANCE, 2.)?;
    let (spring_body, spring) = add(SPRING, 4.)?;
    r.set(DISTANCE, "set_maxDistanceOnly", &tether, Value::I32(1))?;
    r.set(SPRING, "set_autoConfigureDistance", &spring, Value::I32(0))?;
    r.set(SPRING, "set_distance", &spring, Value::F32(2.))?;
    r.set(SPRING, "set_frequency", &spring, Value::F32(2.))?;
    r.set(SPRING, "set_dampingRatio", &spring, Value::F32(1.))?;
    r.step()?;
    assert!((r.scalar(DISTANCE, "get_distance", &rod)? - 3.).abs() < 1e-4);
    assert!(r.velocity(&spring_body)?.x < 0.);
    for body in [&rod_body, &tether_body] { r.move_at(body, Vec2::NEG_X * 2.)?; }
    for _ in 0..10 { r.step()?; }
    assert!((r.read(RB, "get_position", &rod_body)?.x - 3.).abs() < 0.01);
    assert!((r.read(RB, "get_position", &tether_body)?.x - 2.6).abs() < 0.01);
    r.move_at(&tether_body, Vec2::X * 3.)?;
    for _ in 0..30 { r.step()?; }
    let returned = r.read(RB, "get_position", &tether_body)?;
    assert!((returned.x - 3.).abs() < 0.02, "{returned:?}");
    let relaxed = r.read(RB, "get_position", &spring_body)?;
    assert!((relaxed.x - 2.).abs() < 0.05, "{relaxed:?}");
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with HingeJoint2D"]
fn original_physics2d_hinge_joint_motor_limits_and_release() -> anyhow::Result<()> {
    const HINGE: &str = "UnityEngine.HingeJoint2D";
    let mut r = Rig::open()?;
    let pos = Vec2::new(3., 1.);
    let (go, body) = r.body(pos, 1.)?;
    {
        let mut w = r.e.world()?;
        let tr = w.transform_of(go)?;
        w.set_world_rotation(tr, Quat::from_rotation_z(30_f32.to_radians()))?;
    }
    let joint = r.add(go, HINGE)?;
    let motor = r.e.layouts.make(&mut r.vm, "UnityEngine.JointMotor2D", &[90., 100.])?;
    r.set(HINGE, "set_motor", &joint, motor)?;
    r.set(HINGE, "set_useMotor", &joint, Value::I32(1))?;
    r.move_at(&body, Vec2::X * 3.)?;
    for _ in 0..5 { r.step()?; }
    let speed = r.scalar(HINGE, "get_jointSpeed", &joint)?;
    let angle = r.scalar(HINGE, "get_jointAngle", &joint)?;
    assert!((speed - 90.).abs() < 1. && (angle - 9.).abs() < 1., "{speed}, {angle}");
    assert!((r.scalar(HINGE, "get_referenceAngle", &joint)? - 30.).abs() < 0.1);
    assert!(r.read(RB, "get_position", &body)?.distance(pos) < 0.01);
    // Changing the limits during playback must retain the original zero.
    let range = r.e.layouts.make(&mut r.vm, "UnityEngine.JointAngleLimits2D", &[-20., 15.])?;
    r.set(HINGE, "set_limits", &joint, range)?;
    r.set(HINGE, "set_useLimits", &joint, Value::I32(1))?;
    for _ in 0..15 { r.step()?; }
    let angle = r.scalar(HINGE, "get_jointAngle", &joint)?;
    assert!((angle - 15.).abs() < 1., "unbounded angle {angle}");
    r.set("UnityEngine.Behaviour", "set_enabled", &joint, Value::I32(0))?;
    r.move_at(&body, Vec2::X * 3.)?;
    for _ in 0..4 { r.step()?; }
    assert!(r.read(RB, "get_position", &body)?.x > pos.x + 0.2);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with FixedJoint2D"]
fn original_physics2d_fixed_joint_finite_frequency_and_weld_switch() -> anyhow::Result<()> {
    let mut r = Rig::open()?;
    let pos = Vec2::new(1., 3.);
    let (go, rb) = r.body(pos, 1.)?;
    let joint = r.add(go, FIXED)?;
    r.set(FIXED, "set_frequency", &joint, Value::F32(2.))?;
    r.set(FIXED, "set_dampingRatio", &joint, Value::F32(1.))?;
    r.move_at(&rb, Vec2::X * 4.)?;
    r.set(RB, "set_angularVelocity", &rb, Value::F32(180.))?;
    for _ in 0..4 { r.step()?; }
    let displaced = r.scalar(RB, "get_rotation", &rb)?;
    assert!(displaced > 0.2 && displaced < 14., "soft weld {displaced}");
    assert!(r.read(RB, "get_position", &rb)?.distance(pos) < 0.01);
    for _ in 0..42 { r.step()?; }
    assert!(r.scalar(RB, "get_rotation", &rb)?.abs() < 0.1);
    r.set(FIXED, "set_frequency", &joint, Value::F32(0.))?;
    r.set(RB, "set_angularVelocity", &rb, Value::F32(180.))?;
    for _ in 0..4 { r.step()?; }
    assert!(r.scalar(RB, "get_rotation", &rb)?.abs() < 0.1);
    assert!(r.read(RB, "get_position", &rb)?.distance(pos) < 0.01);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono assemblies with FixedJoint2D"]
fn original_physics2d_fixed_joint_reconnect_and_disable() -> anyhow::Result<()> {
    let mut r = Rig::open()?;
    let pos = Vec2::new(2., 3.);
    let (go, body) = r.body(pos, 1.)?;
    let (_, other) = r.body(Vec2::new(5., 3.), 1.)?;
    let joint = r.add(go, FIXED)?;
    r.set(FIXED, "set_frequency", &joint, Value::F32(0.))?;
    let anchor = "UnityEngine.AnchoredJoint2D";
    r.set(anchor, "set_autoConfigureConnectedAnchor", &joint, Value::I32(1))?;
    let push = r.add(go, "UnityEngine.ConstantForce2D")?;
    let force = r.e.layouts.new_vec2(&mut r.vm, Vec2::X * 10.)?;
    r.set("UnityEngine.ConstantForce2D", "set_force", &push, force)?;
    for _ in 0..8 { r.step()?; }
    assert!(r.read(anchor, "get_connectedAnchor", &joint)?.distance(pos) < 1e-4);
    assert!(r.velocity(&body)?.length() < 0.01);
    assert!(r.read(RB, "get_position", &body)?.distance(pos) < 0.01);
    r.set(JOINT, "set_connectedBody", &joint, other.clone())?;
    for _ in 0..8 { r.step()?; }
    let connected = r.read(anchor, "get_connectedAnchor", &joint)?;
    assert!(connected.distance(Vec2::new(-3., 0.)) < 0.01, "{connected:?}");
    let shared = r.velocity(&other)?;
    assert!(shared.distance(Vec2::X * 0.8) < 0.02, "shared {shared:?}");
    assert!(r.velocity(&body)?.distance(shared) < 0.02);
    r.set("UnityEngine.Behaviour", "set_enabled", &joint, Value::I32(0))?;
    for _ in 0..5 { r.step()?; }
    assert!(r.velocity(&other)?.distance(shared) < 0.02);
    assert!(r.velocity(&body)?.distance(shared + Vec2::X) < 0.02);
    Ok(())
}
