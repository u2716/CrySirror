// SPDX-License-Identifier: MPL-2.0
//! Actor and shape references passed to managed physics callbacks.
use super::*;
use crate::native::{bind::entity_ids, world::World};

#[derive(Clone, Copy)]
enum Association {
    Shape,
    Actor,
}

impl Association {
    fn resolve(self, world: &World, instance: i32) -> Option<i32> {
        let generation = world.generation_from_instance_id(instance)?;
        let index = match self {
            Self::Shape => &world.physics_colliders,
            Self::Actor => &world.rigidbodies,
        };
        index.contains(&generation).then_some(generation)
    }

    // Only callback tokens produced by this adapter can be interpreted
    // as instance IDs. Never truncate a wide pointer into a live ID.
    fn token(self, world: &World, value: &Value) -> R<Option<i32>> {
        Ok(i32::try_from(value.as_native_int()?)
            .ok()
            .and_then(|id| self.resolve(world, id)))
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    use Association::{Actor, Shape};
    for (name, kind) in [
        ("GetColliderByInstanceID", Shape),
        ("GetBodyByInstanceID", Actor),
    ] {
        on(vm, e, PHYS, &[name], 1, true, move |e, vm, a| {
            let id = entity_ids::decode(vm, &a[0])?;
            let w = e.world()?;
            Ok(Some(w.wrapper_opt(kind.resolve(&w, id))))
        });
    }
    for (name, kind) in [
        ("ResolveShapeToCollider", Shape),
        ("ResolveActorToComponent", Actor),
    ] {
        on(vm, e, PHYS, &[name], 1, true, move |e, _, a| {
            let w = e.world()?;
            Ok(Some(w.wrapper_opt(kind.token(&w, &a[0])?)))
        });
    }
    // PhysicsManager::Resolve{Collider,Body}InstanceID (d407b0/d407c0)
    // returns the associated object's ID. Static actors can have no body.
    for (owner, name, kind) in [
        (PHYS, "ResolveShapeToInstanceID", Shape),
        (PHYS, "ResolveActorToInstanceID", Actor),
        (MODIFIED, "ResolveColliderInstanceID", Shape),
        (MODIFIED, "ResolveBodyInstanceID", Actor),
        (MODIFIED, "ResolveShapeToEntityId", Shape),
        (MODIFIED, "ResolveActorToEntityId", Actor),
    ] {
        on(vm, e, owner, &[name], 1, true, move |e, _, a| {
            let w = e.world()?;
            let id = match kind.token(&w, &a[0])? {
                Some(generation) => w.instance_id(generation)?,
                None => 0,
            };
            Ok(Some(Value::I32(id)))
        });
    }
    on(vm, e, PHYS, &["IsShapeTrigger"], 1, true, |e, _, a| {
        let id = {
            let w = e.world()?;
            Shape
                .token(&w, &a[0])?
                .ok_or_else(|| host("contact shape of a destroyed collider"))?
        };
        let trigger = crate::native::bind::props::get_num(e, id, "m_IsTrigger", 0.)? != 0.;
        Ok(crate::native::math::boolean(trigger))
    });
    for (name, angular) in [
        ("GetActorLinearVelocity_Injected", false),
        ("GetActorAngularVelocity_Injected", true),
    ] {
        for owner in [PHYS, MODIFIED] {
            on(vm, e, owner, &[name], 2, true, move |e, vm, a| {
                let actor = {
                    let w = e.world()?;
                    Actor.token(&w, &a[0])?
                };
                let velocity = if let Some(id) = actor {
                    // Installation of the articulation and rigidbody getters
                    // need not precede registration of these callbacks.
                    access(e, vm, id, |world, body, _| {
                        let state = world.state(body.handle).map_err(anyhow_err)?;
                        Ok(if angular {
                            state.angular_velocity
                        } else {
                            state.linear_velocity
                        })
                    })?
                } else if a[0].as_native_int()? == 0 {
                    // A static collider has no moving actor.
                    Vec3::ZERO
                } else {
                    return Err(host("unknown or expired contact actor"));
                };
                e.layouts.put_vec3(vm, &a[1], velocity)?;
                Ok(None)
            });
        }
    }
}
