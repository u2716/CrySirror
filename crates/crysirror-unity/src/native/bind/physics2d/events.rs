// SPDX-License-Identifier: MPL-2.0
//! `OnCollision*2D`/`OnTrigger*2D`: contact changes of the planar world,
//! reported to the collider's object and to its rigidbody's.
use super::super::contacts;
use super::*;
use crysirror_physics::{ContactPhase, ContactPoint, ContactTracker};

#[derive(Clone, Copy)]
pub(super) struct Velocity {
    linear: Vec2,
    angular: f32,
    center: Vec2,
}

impl Velocity {
    fn at(self, point: Vec2) -> Vec2 {
        self.linear + self.angular * (point - self.center).perp()
    }
}

#[derive(Clone, Copy)]
struct Side {
    collider: i32,
    body: Option<i32>,
    motion: Option<Velocity>,
}

#[derive(Clone)]
pub(super) struct Event {
    phase: ContactPhase,
    pub(super) sensor: bool,
    sides: [Side; 2],
    /// Normals point toward `sides[0]`.
    pub(super) points: Arc<[ContactPoint]>,
}

pub(super) type Motion = BTreeMap<i32, Velocity>;

pub(super) fn motion(s: &Sim) -> R<Motion> {
    s.bodies
        .iter()
        .filter(|(_, b)| b.desc.kind != BodyKind::Fixed)
        .map(|(&id, b)| {
            let state = s.world.state(b.handle).map_err(anyhow_err)?;
            let center = s.world.center_of_mass(b.handle).map_err(anyhow_err)?.truncate();
            Ok((id, Velocity {
                linear: state.linear_velocity.truncate(),
                angular: state.angular_velocity.z,
                center,
            }))
        })
        .collect()
}

fn awake(s: &Sim, body: Option<i32>) -> R<bool> {
    match body.and_then(|b| s.bodies.get(&b)).filter(|b| b.desc.kind != BodyKind::Fixed) {
        Some(b) => Ok(!s.world.state(b.handle).map_err(anyhow_err)?.sleeping),
        None => Ok(false),
    }
}

// A collider can be disabled and re-enabled between two solver steps.
// Remember the broken lifetime so the tracker cannot turn a fresh Enter
// into a Stay. Keep only the ownership of the retired pair, never its points.
pub(super) fn retire_inactive(w: &World, s: &mut Sim) {
    let current = |side: &Side| {
        active_collider(w, side.collider)
            && side.body.is_none_or(|id| body_simulated(w, id))
            && w.owner(side.collider).and_then(|go| w.transform_of(go))
                .and_then(|tr| owning_body(w, tr)).is_ok_and(|body| body == side.body)
    };
    let mut retained: Option<Vec<Event>> = None;
    for (i, event) in s.last_contacts.iter().enumerate() {
        if event.sides.iter().all(&current) {
            if let Some(keep) = &mut retained {
                keep.push(event.clone());
            }
        } else {
            retained.get_or_insert_with(|| s.last_contacts[..i].to_vec());
            let tags = (event.collider(0) as u32, event.collider(1) as u32);
            s.retired_contacts.insert((tags, event.sensor), Event {
                phase: ContactPhase::Exit,
                points: Arc::from([]),
                ..event.clone()
            });
        }
    }
    if let Some(keep) = retained {
        s.last_contacts = keep.into();
    }
}

pub(super) fn collect(e: &Engine, vm: &mut Runtime, s: &mut Sim, motion: &Motion) -> R<Vec<Event>> {
    let mut tracker: ContactTracker = std::mem::take(&mut s.contacts);
    let transitions = tracker.advance(&s.world);
    s.contacts = tracker;
    // Queries must see the same solved manifold as callbacks, including
    // sleeping contacts and pairs with no managed message listeners.
    let mut live = Vec::new();
    if transitions.is_empty() && s.retired_contacts.is_empty() {
        s.last_contacts = Arc::from([]);
        return Ok(Vec::new());
    }
    let names = |sensor| [ContactPhase::Enter, ContactPhase::Stay, ContactPhase::Exit].map(|p| contacts::message(p, sensor, true));
    let triggers = contacts::listening(e, vm, &names(true))?;
    let collisions = contacts::listening(e, vm, &names(false))?;
    let exits_on_disable = flag2d(e, "m_CallbacksOnDisable", true)?;
    let retired = std::mem::take(&mut s.retired_contacts);
    let mut changes = Vec::new();
    if exits_on_disable {
        changes.extend(retired.values().cloned());
    }
    for mut t in transitions {
        if t.phase == ContactPhase::Exit && !exits_on_disable && !(s.world.has_tag(t.tags.0) && s.world.has_tag(t.tags.1)) {
            continue;
        }
        if retired.contains_key(&(t.tags, t.sensor)) {
            if t.phase == ContactPhase::Exit {
                continue;
            }
            t.phase = ContactPhase::Enter;
        }
        let event = Event::from_transition(&s.world, &t, motion);
        if event.phase != ContactPhase::Exit {
            live.push(event.clone());
        }
        changes.push(event);
    }
    let mut out = Vec::new();
    for event in changes {
        let sides = event.sides;
        if !(if event.sensor { triggers } else { collisions }) {
            continue;
        }
        // Two static colliders never raise events, and sleeping bodies stop
        // reporting that they stay in contact.
        if sides.iter().all(|x| x.body.is_none())
            || event.phase == ContactPhase::Stay && !awake(s, sides[0].body)? && !awake(s, sides[1].body)?
        {
            continue;
        }
        let name = contacts::message(event.phase, event.sensor, true);
        let mut wanted = false;
        for side in &sides {
            for go in targets(e, side)? {
                wanted = wanted || contacts::wanted(e, vm, go, name)?;
            }
        }
        if wanted {
            out.push(event);
        }
    }
    s.last_contacts = live.into();
    Ok(out)
}

/// The planar contacts behind the points of extruded shapes: points that
/// differ only in depth are one contact carrying their summed impulse.
fn flatten(points: impl Iterator<Item = ContactPoint>) -> Vec<ContactPoint> {
    let mut out: Vec<ContactPoint> = Vec::new();
    for p in points {
        let normal = p.normal.truncate();
        if normal.length_squared() < 0.25 {
            continue;
        }
        let normal = normal.normalize();
        let same = |q: &&mut ContactPoint| {
            q.point.truncate().distance_squared(p.point.truncate()) < 1e-4 && q.normal.truncate().dot(normal) > 0.99
        };
        if let Some(q) = out.iter_mut().find(same) {
            q.normal_impulse += p.normal_impulse;
            q.tangent_impulse += p.tangent_impulse;
            q.separation = q.separation.min(p.separation);
        } else {
            out.push(ContactPoint { point: p.point.truncate().extend(0.0), normal: normal.extend(0.0), ..p });
        }
    }
    out
}

fn targets(e: &Engine, side: &Side) -> R<Vec<i32>> {
    let w = e.world()?;
    let mut out = Vec::with_capacity(2);
    for id in [Some(side.collider), side.body].into_iter().flatten() {
        if let Some(go) = w.objects.contains_key(&id).then(|| w.owner(id)).transpose()?
            && !out.contains(&go)
        {
            out.push(go);
        }
    }
    Ok(out)
}

pub(super) fn dispatch(e: &Engine, vm: &mut Runtime, events: Vec<Event>) -> R<()> {
    let (triggers, collisions): (Vec<_>, Vec<_>) = events.into_iter().partition(|ev| ev.sensor);
    for ev in triggers.iter().chain(&collisions) {
        let name = contacts::message(ev.phase, ev.sensor, true);
        for (me, other) in [(0, 1), (1, 0)] {
            for go in targets(e, &ev.sides[me])? {
                if !contacts::wanted(e, vm, go, name)? {
                    continue;
                }
                let arg = if ev.sensor {
                    e.world()?.wrapper_opt(Some(ev.sides[other].collider))
                } else {
                    collision(e, vm, ev, me)?
                };
                let root = match &arg {
                    Value::Object(o) => Some(vm.root(*o)?),
                    _ => None,
                };
                contacts::deliver(e, vm, go, name, &arg)?;
                drop(root);
            }
        }
    }
    Ok(())
}

impl Event {
    pub(super) fn from_transition(world: &PhysicsWorld, t: &crysirror_physics::Transition, motion: &Motion) -> Self {
        let side = |tag: u32, key: BodyKey| {
            let (collider, owner) = (tag as i32, key.id as i32);
            Side { collider, body: (owner != collider).then_some(owner), motion: motion.get(&owner).copied() }
        };
        let sides = [side(t.tags.0, t.keys.0), side(t.tags.1, t.keys.1)];
        let points = flatten(t.shapes.iter().flat_map(|p| world.contact_points(p)));
        Self { phase: t.phase, sensor: t.sensor, sides, points: points.into() }
    }

    pub(super) fn collider(&self, side: usize) -> i32 {
        self.sides[side].collider
    }

    pub(super) fn normal(&self, me: usize, point: &ContactPoint) -> Vec2 {
        let n = point.normal.truncate();
        if me == 0 { n } else { -n }
    }

    pub(super) fn point(&self, e: &Engine, vm: &mut Runtime, me: usize, p: &ContactPoint) -> R<Value> {
        let (this, other) = (self.sides[me], self.sides[1 - me]);
        let point = p.point.truncate();
        let velocity = |side: Side| side.motion.map_or(Vec2::ZERO, |v| v.at(point));
        fill(e, vm, "UnityEngine.ContactPoint2D", vec![
            ("m_Point", Field::Vec2(point)),
            ("m_Normal", Field::Vec2(self.normal(me, p))),
            ("m_RelativeVelocity", Field::Vec2(velocity(other) - velocity(this))),
            ("m_Separation", Field::F32(p.separation)),
            ("m_NormalImpulse", Field::F32(p.normal_impulse)),
            ("m_TangentImpulse", Field::F32(p.tangent_impulse)),
            ("m_Collider", Field::Object(Some(other.collider))),
            ("m_OtherCollider", Field::Object(Some(this.collider))),
            ("m_Rigidbody", Field::Object(other.body)),
            ("m_OtherRigidbody", Field::Object(this.body)),
            ("m_Enabled", Field::Bool(true)),
        ])
    }
}

/// The `Collision2D` seen by side `me`: `collider` is the incoming one.
fn collision(e: &Engine, vm: &mut Runtime, ev: &Event, me: usize) -> R<Value> {
    const POINT: &str = "UnityEngine.ContactPoint2D";
    let (this, other) = (ev.sides[me], ev.sides[1 - me]);
    let linear = |side: Side| side.motion.map_or(Vec2::ZERO, |v| v.linear);
    let relative = linear(other) - linear(this);
    let points = ev.points.iter().map(|p| ev.point(e, vm, me, p)).collect::<R<Vec<_>>>()?;
    let count = points.len() as i32;
    let element = e.managed_type(vm, POINT)?;
    let array = vm.new_array(element, points)?;
    let array = vm.root(array)?;
    let ty = e.managed_type(vm, "UnityEngine.Collision2D")?;
    let object = vm.new_object(&ty)?;
    let object = vm.root(object)?;
    let mut fields = Vec::new();
    for f in vm.instance_fields(&ty)? {
        let def = vm.assembly(f.assembly)?.field(f.token)?;
        fields.push((def.name.clone(), f.assembly, def.ty.clone()));
    }
    for (name, assembly, sig) in fields {
        let value = match name.as_str() {
            "m_Collider" => reference(e, &sig, Some(other.collider))?,
            "m_OtherCollider" => reference(e, &sig, Some(this.collider))?,
            "m_Rigidbody" => reference(e, &sig, other.body)?,
            "m_OtherRigidbody" => reference(e, &sig, this.body)?,
            "m_RelativeVelocity" => e.layouts.new_vec2(vm, relative)?,
            "m_Enabled" => Value::I32(1),
            "m_ContactCount" => Value::I32(count),
            "m_LegacyContactArray" | "m_LegacyContacts" | "m_Contacts" => Value::Object(array.object()),
            _ => continue,
        };
        let value = crate::native::bind::entity_ids::typed(vm, assembly, &sig, value)?;
        vm.set_field(object.object(), &name, value)?;
    }
    Ok(Value::Object(object.object()))
}
