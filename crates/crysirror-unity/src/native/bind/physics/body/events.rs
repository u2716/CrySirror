// SPDX-License-Identifier: MPL-2.0
//! `OnCollision*`/`OnTrigger*` for the 3D world. Releases from 2022.2 build
//! `Collision` in managed code (`Physics.OnSceneContact`) from native contact
//! records; older ones receive an object whose fields the engine fills.
use super::super::super::{contacts, extras::get_field, text::make_struct};
use super::super::{PHYS, SCENE, on};
use super::*;
mod associations;
mod extract;
mod stream;
#[cfg(test)]
mod tests;
use crysirror_dotnet::clr::{Value, value::{FieldHandle, ManagedByRef}};
use crysirror_physics::{ContactPhase, ContactPoint, Transition};

const CLASS_CONTROLLER: i32 = 143;
const HEADER: &str = "UnityEngine.ContactPairHeader";
const PAIR: &str = "UnityEngine.ContactPair";
const POINT: &str = "UnityEngine.ContactPairPoint";

/// One side of a contact: the collider, its rigidbody, and the motion of
/// that body before the solver ran.
#[derive(Clone, Copy)]
struct Side {
    collider: i32,
    body: Option<i32>,
    linear: Vec3,
    angular: Vec3,
}

pub(super) struct Event {
    phase: ContactPhase,
    sensor: bool,
    sides: [Side; 2],
    /// Normals point toward `sides[0]`.
    points: Vec<ContactPoint>,
}

/// Body velocities on entry to the solver, by body id.
pub(super) type Motion = BTreeMap<i32, (Vec3, Vec3)>;

fn names(sensor: bool) -> [&'static str; 3] {
    [ContactPhase::Enter, ContactPhase::Stay, ContactPhase::Exit].map(|p| contacts::message(p, sensor, false))
}

/// Character controllers enter triggers without any rigidbody in the scene.
pub(super) fn controllers_trigger(e: &Engine, vm: &mut Runtime) -> R<bool> {
    let any = {
        let w = e.world()?;
        w.physics_colliders.iter().any(|id| w.objects.get(id).is_some_and(|o| o.class == CLASS_CONTROLLER))
    };
    Ok(any && contacts::listening(e, vm, &names(true))?)
}

/// `Physics.ContactEvent` has subscribers.
fn contact_event(e: &Engine, vm: &mut Runtime) -> R<bool> {
    let Some(ty) = e.managed_type_if_loaded(vm, PHYS)? else { return Ok(false) };
    let assembly = vm.assembly(ty.assembly)?;
    let token = assembly
        .type_def(ty.token)?
        .fields
        .iter()
        .copied()
        .find(|&t| assembly.field(t).is_ok_and(|f| f.name == "ContactEvent"));
    let Some(token) = token else { return Ok(false) };
    let field = ManagedByRef::Static(FieldHandle::new(ty.assembly, token, ty).into());
    Ok(vm.read_byref(&field).is_ok_and(|v| !v.is_null()))
}

/// Classify this step's contacts and keep those a script can observe.
pub(super) fn collect(e: &Engine, vm: &mut Runtime, sim: &mut Dynamics, motion: &Motion) -> R<Vec<Event>> {
    let transitions = sim.contacts.advance(&sim.world);
    if transitions.is_empty() {
        return Ok(Vec::new());
    }
    let subscribed = contact_event(e, vm)?;
    let collisions = subscribed || contacts::listening(e, vm, &names(false))?;
    let triggers = contacts::listening(e, vm, &names(true))?;
    let mut out = Vec::new();
    for t in transitions {
        if !(if t.sensor { triggers } else { collisions }) {
            continue;
        }
        let Some(sides) = sides(e, sim, &t, motion)? else { continue };
        let name = contacts::message(t.phase, t.sensor, false);
        let mut wanted = subscribed && !t.sensor;
        for side in &sides {
            for go in targets(e, side, t.sensor)? {
                wanted = wanted || contacts::wanted(e, vm, go, name)?;
            }
        }
        if wanted {
            let points = t.shapes.iter().flat_map(|p| sim.world.contact_points(p)).collect();
            out.push(Event { phase: t.phase, sensor: t.sensor, sides, points });
        }
    }
    Ok(out)
}

fn sides(e: &Engine, sim: &Dynamics, t: &Transition, motion: &Motion) -> R<Option<[Side; 2]>> {
    // A collider that left the simulation (destroyed, disabled or on a
    // deactivated object) sends no exit.
    if t.phase == ContactPhase::Exit && !(sim.world.has_tag(t.tags.0) && sim.world.has_tag(t.tags.1)) {
        return Ok(None);
    }
    let w = e.world()?;
    let side = |tag: u32, key: BodyKey| {
        let (collider, owner) = (tag as i32, key.id as i32);
        let (linear, angular) = motion.get(&owner).copied().unwrap_or_default();
        Side { collider, body: (owner != collider).then_some(owner), linear, angular }
    };
    let sides = [side(t.tags.0, t.keys.0), side(t.tags.1, t.keys.1)];
    if sides.iter().any(|s| !w.objects.contains_key(&s.collider)) {
        return Ok(None);
    }
    if t.sensor {
        // Two static colliders never raise trigger events.
        let moves = |s: &Side| s.body.is_some() || w.objects.get(&s.collider).is_some_and(|o| o.class == CLASS_CONTROLLER);
        return Ok(sides.iter().any(moves).then_some(sides));
    }
    if t.phase == ContactPhase::Stay {
        let mut awake = false;
        for key in [t.keys.0, t.keys.1] {
            if let Some(b) = sim.bodies.get(&(key.id as i32)).filter(|b| b.desc.kind == BodyKind::Dynamic) {
                awake |= !sim.world.state(b.handle).map_err(anyhow_err)?.sleeping;
            }
        }
        if !awake {
            return Ok(None);
        }
    }
    Ok(Some(sides))
}

/// GameObjects told about a contact of `side`: triggers reach the collider's
/// object and its rigidbody's; collisions the rigidbody's, if there is one.
fn targets(e: &Engine, side: &Side, sensor: bool) -> R<Vec<i32>> {
    let w = e.world()?;
    let mut out = Vec::with_capacity(2);
    if sensor || side.body.is_none() {
        out.push(w.owner(side.collider)?);
    }
    if let Some(body) = side.body {
        let go = w.owner(body)?;
        if !out.contains(&go) {
            out.push(go);
        }
    }
    Ok(out)
}

// An earlier trigger or collision callback can destroy the actor while
// leaving its child collider alive, or remove the collider alone.
fn live(w: &crate::native::world::World, event: &Event) -> bool {
    event.sides.iter().all(|side| {
        w.physics_colliders.contains(&side.collider)
            && side.body.is_none_or(|body| w.rigidbodies.contains(&body))
    })
}

pub(super) fn dispatch(e: &Engine, vm: &mut Runtime, events: Vec<Event>) -> R<()> {
    let native = e.managed_type_if_loaded(vm, HEADER)?.is_some();
    let (triggers, mut collisions): (Vec<_>, Vec<_>) = events.into_iter().partition(|ev| ev.sensor);
    for ev in &triggers {
        let name = contacts::message(ev.phase, true, false);
        for (me, other) in [(0, 1), (1, 0)] {
            let gone = { let w = e.world()?; !live(&w, ev) };
            if gone {
                break;
            }
            let arg = e.world()?.wrapper(ev.sides[other].collider)?;
            for go in targets(e, &ev.sides[me], true)? {
                let gone = { let w = e.world()?; !live(&w, ev) };
                if gone {
                    break;
                }
                contacts::deliver(e, vm, go, name, &arg)?;
            }
        }
    }
    {
        let w = e.world()?;
        collisions.retain(|event| live(&w, event));
    }
    if collisions.is_empty() {
        return Ok(());
    }
    if native {
        return stream::scene_contact(e, vm, collisions);
    }
    for ev in &collisions {
        let name = contacts::message(ev.phase, false, false);
        for me in [0, 1] {
            let gone = { let w = e.world()?; !live(&w, ev) };
            if gone {
                break;
            }
            for go in targets(e, &ev.sides[me], false)? {
                if contacts::wanted(e, vm, go, name)? {
                    let collision = collision(e, vm, ev, me)?;
                    let root = vm.root(collision)?;
                    contacts::deliver(e, vm, go, name, &Value::Object(root.object()))?;
                }
            }
        }
    }
    Ok(())
}

/// A `Collision` as seen by side `me` (releases before 2022.2).
fn collision(e: &Engine, vm: &mut Runtime, ev: &Event, me: usize) -> R<crysirror_dotnet::clr::ObjectRef> {
    let (this, other) = (ev.sides[me], ev.sides[1 - me]);
    let flip = if me == 0 { 1.0 } else { -1.0 };
    let (this_id, other_id) = {
        let w = e.world()?;
        (w.instance_id(this.collider)?, w.instance_id(other.collider)?)
    };
    let point_ty = e.managed_type(vm, "UnityEngine.ContactPoint")?;
    let (this_ref, other_ref) = { let w = e.world()?; (w.wrapper(this.collider)?, w.wrapper(other.collider)?) };
    let mut points = Vec::with_capacity(ev.points.len());
    let mut total = Vec3::ZERO;
    for p in &ev.points {
        let point = e.layouts.new_vec3(vm, p.point)?;
        let normal = e.layouts.new_vec3(vm, p.normal * flip)?;
        // Some legacy Collision layouts already expose ContactPoint.impulse.
        // Each point contributes to the receiving body's m_Impulse.
        let impulse = p.normal * (p.normal_impulse * flip);
        total += impulse;
        let impulse = e.layouts.new_vec3(vm, impulse)?;
        points.push(make_struct(e, vm, "UnityEngine.ContactPoint", &[
            ("m_Point", point),
            ("m_Normal", normal),
            ("m_Impulse", impulse),
            ("m_ThisColliderInstanceID", Value::I32(this_id)),
            ("m_OtherColliderInstanceID", Value::I32(other_id)),
            ("m_ThisColliderEntityId", Value::I32(this_id)),
            ("m_OtherColliderEntityId", Value::I32(other_id)),
            ("m_ThisCollider", this_ref.clone()),
            ("m_OtherCollider", other_ref.clone()),
            ("m_Separation", Value::F32(p.separation)),
        ])?);
    }
    let count = points.len() as i32;
    let array = {
        let array = vm.new_array(point_ty, points)?;
        vm.root(array)?
    };
    let ty = e.managed_type(vm, "UnityEngine.Collision")?;
    let object = {
        let object = vm.new_object(&ty)?;
        vm.root(object)?
    };
    let impulse = e.layouts.new_vec3(vm, total)?;
    let relative = e.layouts.new_vec3(vm, other.linear - this.linear)?;
    let body = e.world()?.wrapper_opt(other.body);
    let contacts = Value::Object(array.object());
    let fields: Vec<String> = vm
        .instance_fields(&ty)?
        .iter()
        .map(|f| Ok(vm.assembly(f.assembly)?.field(f.token)?.name.clone()))
        .collect::<R<_>>()?;
    for (name, value) in [
        ("m_Impulse", impulse),
        ("m_RelativeVelocity", relative),
        ("m_Rigidbody", body.clone()),
        ("m_Body", body),
        ("m_Collider", other_ref),
        ("m_ContactCount", Value::I32(count)),
        // GetContacts_Internal uses the backing array until get_contacts
        // materializes a separate m_LegacyContacts snapshot.
        ("m_Contacts", contacts.clone()),
        ("m_RecycledContacts", contacts.clone()),
        ("m_ReusedContacts", contacts),
    ] {
        if fields.iter().any(|f| f == name) {
            vm.set_field(object.object(), name, value)?;
        }
    }
    Ok(object.object())
}

/// An object id in the declared type of `field` (`int` or `EntityId`).
fn id_value(e: &Engine, vm: &mut Runtime, record: &str, field: &str, id: Option<i32>) -> R<Value> {
    let raw = match id {
        Some(id) => e.world()?.instance_id(id)?,
        None => 0,
    };
    let empty = make_struct(e, vm, record, &[])?;
    match get_field(vm, &empty, field)? {
        Value::Struct(s) => crate::native::bind::entity_ids::encode(vm, &s.ty, raw),
        Value::I32(_) => Ok(Value::I32(raw)),
        _ => Err(host(format!("unknown {record}.{field} representation"))),
    }
}

fn record(e: &Engine, vm: &mut Runtime, name: &str, values: &[(&str, Value)]) -> R<Vec<u8>> {
    let ty = e.managed_type(vm, name)?;
    let value = make_struct(e, vm, name, values)?;
    vm.native_value_image(&ty, &value)
}

const MODIFIED: &str = "UnityEngine.ModifiableContactPair";

/// Force and torque about the world-space centre of mass over one step.
/// Instantaneous modes divide by the step. Velocity changes use the same
/// mass or world inertia as the solver when converted back to impulses.
pub(super) fn applied_load(
    effort: &Effort, center: Vec3, mass: f32, inertia: glam::Mat3, step: f32,
) -> (Vec3, Vec3) {
    let mut v = effort.vector;
    if matches!(effort.mode, 1 | 2) {
        v /= step;
    }
    if matches!(effort.mode, 2 | 5) {
        v = if effort.torque { inertia * v } else { mass * v };
    }
    if effort.torque {
        (Vec3::ZERO, v)
    } else {
        (v, effort.position.map_or(Vec3::ZERO, |point| (point - center).cross(v)))
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    associations::install(vm, e);
    // cooked::cook emits each submesh's triangles in source order.
    on(vm, e, MODIFIED, &["TranslateTriangleIndex"], 2, true, |_, _, a| Ok(Some(a[1].clone())));
    for (name, phase) in [
        ("SendOnCollisionEnter", ContactPhase::Enter),
        ("SendOnCollisionStay", ContactPhase::Stay),
        ("SendOnCollisionExit", ContactPhase::Exit),
    ] {
        on(vm, e, PHYS, &[name], 2, true, move |e, vm, a| {
            let go = {
                let w = e.world()?;
                match w.try_id(&a[0]) {
                    Some(id) => w.owner(id)?,
                    None => return Ok(None),
                }
            };
            contacts::deliver(e, vm, go, contacts::message(phase, false, false), &a[1])?;
            Ok(None)
        });
    }
    extract::install(vm, e);
    // Force queued since the last step (consumed by it), as a mean over `step`.
    for (names, torque) in [
        (["GetAccumulatedForce", "GetAccumulatedForce_Injected"], false),
        (["GetAccumulatedTorque", "GetAccumulatedTorque_Injected"], true),
    ] {
        on(vm, e, OWNER, &names, 2, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let step = crate::native::math::f32_arg(&a[1])?;
            if !step.is_finite() || step <= 0. {
                return Err(host("accumulated force requires a positive step"));
            }
            let total = access(e, vm, id, |w, b, pending| {
                let local = w.local_mass(b.handle).map_err(anyhow_err)?;
                let pose = w.state(b.handle).map_err(anyhow_err)?.pose;
                let center = pose.translation + pose.rotation * local.center;
                let axes = glam::Mat3::from_quat(pose.rotation * local.inertia_rotation);
                let inertia = axes * glam::Mat3::from_diagonal(local.inertia) * axes.transpose();
                Ok(pending.iter().filter(|(body, _)| *body == id).map(|(_, effort)| {
                    let (force, moment) = applied_load(effort, center, local.mass, inertia, step);
                    if torque { moment } else { force }
                }).sum::<Vec3>())
            })?;
            e.layouts.put_vec3(vm, &a[2], total)?;
            Ok(None)
        });
    }
}

#[test]
fn velocity_changes_and_lever_arms_use_world_mass_properties() {
    let inertia = glam::Mat3::from_diagonal(Vec3::new(2., 3., 5.));
    let mut v = Effort { vector: Vec3::Z, mode: 2, torque: true, position: None };
    assert_eq!(applied_load(&v, Vec3::X, 10., inertia, 0.5), (Vec3::ZERO, 10. * Vec3::Z));
    v.torque = false;
    v.position = Some(3. * Vec3::X);
    assert_eq!(applied_load(&v, Vec3::X, 10., inertia, 0.5), (20. * Vec3::Z, -40. * Vec3::Y));
    v.mode = 5;
    assert_eq!(applied_load(&v, Vec3::X, 10., inertia, 0.5), (10. * Vec3::Z, -20. * Vec3::Y));
}

#[test]
#[ignore = "2021.3 Linux Mono CoreModule and PhysicsModule"]
fn original_modifiable_pair_instance_ids() -> anyhow::Result<()> {
    use crate::native::bind::core::{add_component, create_game_object};
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.PhysicsModule.dll"))?)?;
    let e = crate::native::session::empty_engine_for_target(&version, [64, 64], Some(24));
    crate::native::bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Physics", "Physics.unity", 0);
    e.world()?.active_scene = scene;
    let mut create = |name, body| -> anyhow::Result<_> {
        let go = create_game_object(&e, &mut vm, None, name, false)?;
        let ty = vm.find_type(asm, if body { "UnityEngine.Rigidbody" } else { "UnityEngine.BoxCollider" })?;
        let component = add_component(&e, &mut vm, go, &ty)?;
        Ok(e.world()?.instance_id(component)?)
    };
    let body = create("actor", true)?;
    let first = create("first", false)?;
    let second = create("second", false)?;
    assert!(body != 0 && first != 0 && second != 0 && first != second);
    let pair = make_struct(&e, &mut vm, MODIFIED, &[
        ("actor", Value::NativeInt(body as isize)),
        ("otherActor", Value::NativeInt(0)),
        ("shape", Value::NativeInt(first as isize)),
        ("otherShape", Value::NativeInt(second as isize)),
    ])?;
    for (name, expected) in [
        ("get_colliderInstanceID", first),
        ("get_otherColliderInstanceID", second),
        ("get_bodyInstanceID", body),
        ("get_otherBodyInstanceID", 0),
    ] {
        let getter = vm.find_method(asm, MODIFIED, name, 0)?;
        assert_eq!(vm.invoke(getter, std::slice::from_ref(&pair))?, Some(Value::I32(expected)), "{name}");
    }
    Ok(())
}
