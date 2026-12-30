// SPDX-License-Identifier: MPL-2.0
//! CharacterController movement: collide-and-slide of the controller
//! capsule against the scene's eligible colliders. Each pass sweeps the
//! remaining motion, stops `skinWidth` short of the first contact and
//! slides along the contact plane (three passes, as PhysX's CCT recursion
//! depth). Contacts are classified Below/Sides/Above against `slopeLimit`.
#[path = "character_mono.rs"]
mod modern;
mod movement;
#[cfg(test)]
mod tests;

use super::*;
use crate::native::world::CharacterMotion;

const CC: &str = "UnityEngine.CharacterController";
const SIDES: i32 = 1;
const ABOVE: i32 = 2;
const BELOW: i32 = 4;

fn motion(e: &Engine, id: i32) -> R<CharacterMotion> {
    Ok(e.world()?.character_motion.get(&id).copied().unwrap_or_default())
}

// CharacterController.SimpleMove integrates speed and gravity over the
// same delta exposed by Time.deltaTime, including inside FixedUpdate.
fn delta(e: &Engine) -> R<f32> {
    let clock = e.clock()?;
    Ok(if clock.in_fixed { clock.fixed_delta } else { clock.delta })
}

fn move_controller(e: &Engine, vm: &mut Runtime, id: i32, motion: Vec3, minimum: Option<f32>) -> R<i32> {
    let minimum = match minimum {
        Some(min) => min,
        None => {
            let (enabled, min) = modern::control_settings(e, id)?;
            if !enabled {
                return Ok(0);
            }
            if !min.is_finite() {
                return Err(host("invalid CharacterController minMoveDistance"));
            }
            min.max(0.)
        }
    };
    let (own, tr, start) = {
        let w = e.world()?;
        let own = w.owner(id)?;
        let tr = w.transform_of(own)?;
        (own, tr, w.world_position(tr)?)
    };
    let (position, flags, touched) =
        movement::traverse(e, vm, id, own, tr, start, motion, minimum)?;
    let dt = delta(e)?.max(1e-6);
    let mut w = e.world()?;
    if position != start {
        w.set_world_position(tr, position)?;
    }
    w.character_motion.insert(id, CharacterMotion { flags, velocity: (position - start) / dt });
    drop(w);
    report_hits(e, vm, id, own, &touched)?;
    Ok(flags)
}

struct ControllerHit {
    collider: i32,
    point: Vec3,
    normal: Vec3,
    direction: Vec3,
    length: f32,
}

/// `OnControllerColliderHit` for the surfaces this move ran into.
fn report_hits(e: &Engine, vm: &mut Runtime, id: i32, go: i32, hits: &[ControllerHit]) -> R<()> {
    use crate::native::bind::contacts;
    const NAME: &str = "OnControllerColliderHit";
    if hits.is_empty() || !contacts::wanted(e, vm, go, NAME)? {
        return Ok(());
    }
    for hit in hits {
        if let Some(object) = hit_object(e, vm, id, hit)? {
            contacts::deliver(e, vm, go, NAME, &Value::Object(object.object()))?;
        }
    }
    Ok(())
}

fn hit_object(
    e: &Engine, vm: &mut Runtime, id: i32, hit: &ControllerHit,
) -> R<Option<crysirror_dotnet::clr::heap::RootedObject>> {
    // An earlier callback can remove either end of a later hit. Resolve
    // the wrappers at delivery and keep the new payload rooted throughout.
    let (controller, collider) = {
        let w = e.world()?;
        if !w.physics_colliders.contains(&id) || !w.physics_colliders.contains(&hit.collider) {
            return Ok(None);
        }
        (w.wrapper(id)?, w.wrapper(hit.collider)?)
    };
    let ty = e.managed_type(vm, "UnityEngine.ControllerColliderHit")?;
    let object = vm.new_object(&ty)?;
    let object = vm.root(object)?;
    vm.set_field(object.object(), "m_Controller", controller)?;
    vm.set_field(object.object(), "m_Collider", collider)?;
    for (name, v) in [("m_Point", hit.point), ("m_Normal", hit.normal), ("m_MoveDirection", hit.direction)] {
        let v = e.layouts.new_vec3(vm, v)?;
        vm.set_field(object.object(), name, v)?;
    }
    vm.set_field(object.object(), "m_MoveLength", Value::F32(hit.length))?;
    Ok(Some(object))
}

fn simple_move(e: &Engine, vm: &mut Runtime, id: i32, speed: Vec3, minimum: Option<f32>) -> R<bool> {
    let dt = delta(e)?;
    let previous = motion(e,id)?;
    let gravity = auto::physics_vec3(e, vm, "m_Gravity", Vec3::new(0.0, -9.81, 0.0))?;
    let vy = if previous.flags & BELOW != 0 { 0.0 } else { previous.velocity.y } + gravity.y * dt;
    let flags = move_controller(e,vm,id,Vec3::new(speed.x * dt, vy * dt, speed.z * dt),minimum)?;
    Ok(flags & BELOW != 0)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    modern::install(vm,e);
    on(vm, e, CC, &["Move_Injected"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let motion = e.layouts.vec3(vm, &a[1])?;
        Ok(Some(Value::I32(move_controller(e, vm, id, motion,None)?)))
    });
    on(vm, e, CC, &["INTERNAL_CALL_Move"], 2, true, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let motion = e.layouts.vec3(vm, &a[1])?;
        Ok(Some(Value::I32(move_controller(e, vm, id, motion,None)?)))
    });
    // SimpleMove: horizontal speed per second plus accumulated gravity.
    for (names, arity) in [(&["SimpleMove_Injected"][..], 1usize), (&["INTERNAL_CALL_SimpleMove"][..], 2)] {
        on(vm, e, CC, names, arity, arity == 2, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let speed = e.layouts.vec3(vm, &a[1])?;
            Ok(boolean(simple_move(e,vm,id,speed,None)?))
        });
    }
    on(vm, e, CC, &["get_isGrounded"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(motion(e,id)?.flags & BELOW != 0))
    });
    on(vm, e, CC, &["get_collisionFlags"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::I32(motion(e,id)?.flags)))
    });
    on(vm, e, CC, &["get_velocity_Injected", "INTERNAL_get_velocity"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let v = motion(e,id)?.velocity;
        e.layouts.put_vec3(vm, &a[1], v)?;
        Ok(None)
    });
}
