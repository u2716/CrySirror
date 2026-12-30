// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::native::{
    bind::{
        core::{add_component, create_game_object},
        physics::fixtures,
    },
    lifecycle,
};
use anyhow::Result;

const CONTACT: &str = "UnityEngine.ContactPoint";
const COLLISION: &str = "UnityEngine.Collision";

pub(super) fn setup() -> Result<(Shared, Runtime, usize, [i32; 3])> {
    let (e, mut vm, ph) = fixtures::scene()?;
    let rb = vm.find_type(ph, OWNER)?;
    let shape = vm.find_type(ph, "UnityEngine.BoxCollider")?;
    let go = create_game_object(&e, &mut vm, None, "moving", false)?;
    let body = add_component(&e, &mut vm, go, &rb)?;
    let first = add_component(&e, &mut vm, go, &shape)?;
    let go = create_game_object(&e, &mut vm, None, "static", false)?;
    let second = add_component(&e, &mut vm, go, &shape)?;
    Ok((e, vm, ph, [body, first, second]))
}

pub(super) fn event([body, first, second]: [i32; 3]) -> Event {
    Event {
        phase: ContactPhase::Enter,
        sensor: false,
        sides: [
            Side {
                collider: first,
                body: Some(body),
                linear: Vec3::X,
                angular: Vec3::Z,
            },
            Side {
                collider: second,
                body: None,
                linear: Vec3::ZERO,
                angular: Vec3::ZERO,
            },
        ],
        points: vec![ContactPoint {
            point: Vec3::Y,
            normal: Vec3::NEG_X,
            separation: -0.125,
            normal_impulse: 2.,
            tangent_impulse: 0.,
        }],
    }
}

#[test]
#[ignore = "original PhysicsModule with legacy Collision fields"]
fn collision_uses_live_collider_ids_and_a_lazy_snapshot() -> Result<()> {
    let (e, mut vm, ph, ids) = setup()?;
    let ev = event(ids);
    let collision = collision(&e, &mut vm, &ev, 1)?;
    let root = vm.root(collision)?;
    let object = Value::Object(root.object());
    let read = vm.find_method(ph, COLLISION, "get_contacts", 0)?;
    if vm.find_method(ph, COLLISION, "GetContact", 1).is_ok() {
        assert!(vm.get_field(root.object(), "m_LegacyContacts")?.is_null());
    }
    let array = vm
        .invoke(read.clone(), std::slice::from_ref(&object))?
        .unwrap();
    assert_eq!(vm.invoke(read, &[object])?, Some(array.clone()));
    let points = vm.array_values(&array)?;
    assert_eq!(points.len(), 1);
    let normal = get_field(&vm, &points[0], "m_Normal")?;
    assert_eq!(e.layouts.vec3(&mut vm, &normal)?, Vec3::X);
    let other = vm.find_method(ph, CONTACT, "get_otherCollider", 0)?;
    let value = vm.invoke(other.clone(), &points)?.unwrap();
    assert_eq!(e.world()?.id(&value)?, ids[1]);
    lifecycle::destroy_now(&e, &mut vm, ids[1])?;
    assert!(vm.invoke(other, &points)?.unwrap().is_null());
    let w = e.world()?;
    assert!(!live(&w, &ev));
    Ok(())
}

#[test]
#[ignore = "original PhysicsModule exposing actor and shape callbacks"]
fn actor_and_shape_callbacks_check_identity_and_read_solver_motion() -> Result<()> {
    let (e, mut vm, ph, [body, first, second]) = setup()?;
    let actor = e.world()?.instance_id(body)?;
    let shape = e.world()?.instance_id(first)?;
    let go = e.world()?.owner(body)?;
    let tr = e.world()?.transform_of(go)?;
    let unrelated = e.world()?.instance_id(tr)?;
    for (method, id, expected) in [
        ("GetColliderByInstanceID", shape, Some(first)),
        ("GetColliderByInstanceID", actor, None),
        ("GetColliderByInstanceID", unrelated, None),
        ("GetBodyByInstanceID", actor, Some(body)),
        ("GetBodyByInstanceID", shape, None),
    ] {
        let found = vm
            .invoke_static(ph, PHYS, method, &[Value::I32(id)])?
            .unwrap();
        assert_eq!(e.world()?.try_id(&found), expected);
    }
    let receiver = e.world()?.wrapper(body)?;
    for (setter, getter, motion) in [
        ("set_velocity", "GetActorLinearVelocity", Vec3::Y * 3.),
        (
            "set_angularVelocity",
            "GetActorAngularVelocity",
            Vec3::X * -2.,
        ),
    ] {
        let set = vm.find_method(ph, OWNER, setter, 1)?;
        let vector = e.layouts.new_vec3(&mut vm, motion)?;
        vm.invoke(set, &[receiver.clone(), vector])?;
        for (id, expected) in [(actor, motion), (0, Vec3::ZERO)] {
            let value = vm
                .invoke_static(ph, PHYS, getter, &[Value::NativeInt(id as isize)])?
                .unwrap();
            assert_eq!(e.layouts.vec3(&mut vm, &value)?, expected);
        }
    }
    let ev = event([body, first, second]);
    lifecycle::destroy_now(&e, &mut vm, body)?;
    {
        let w = e.world()?;
        assert!(w.physics_colliders.contains(&first));
        assert!(!live(&w, &ev));
    }
    for (method, id, expected) in [
        ("ResolveActorToInstanceID", actor, 0),
        ("ResolveShapeToInstanceID", shape, shape),
        ("ResolveActorToInstanceID", shape, 0),
    ] {
        let raw = vm
            .invoke_static(ph, PHYS, method, &[Value::NativeInt(id as isize)])?
            .unwrap();
        assert_eq!(raw.as_i32()?, expected);
    }
    assert!(
        vm.invoke_static(
            ph,
            PHYS,
            "GetActorLinearVelocity",
            &[Value::NativeInt(actor as isize)]
        )
        .is_err()
    );
    Ok(())
}

#[test]
#[ignore = "original PhysicsModule with legacy Collision and ContactPoint.impulse"]
fn legacy_contact_impulses_sum_to_the_receiving_bodys_collision_impulse() -> Result<()> {
    let (e, mut vm, ph, ids) = setup()?;
    let mut ev = event(ids);
    ev.points.push(ContactPoint {
        point: Vec3::X,
        normal: Vec3::Y,
        separation: -0.0625,
        normal_impulse: 0.5,
        tangent_impulse: 0.,
    });
    let contacts = vm.find_method(ph, COLLISION, "get_contacts", 0)?;
    let impulse = vm.find_method(ph, CONTACT, "get_impulse", 0)?;
    let total = vm.find_method(ph, COLLISION, "get_impulse", 0)?;
    for (me, sign) in [(0, 1.), (1, -1.)] {
        let hit = collision(&e, &mut vm, &ev, me)?;
        let root = vm.root(hit)?;
        let object = Value::Object(root.object());
        let array = vm
            .invoke(contacts.clone(), std::slice::from_ref(&object))?
            .unwrap();
        let points = vm.array_values(&array)?;
        assert_eq!(points.len(), 2);
        let mut sum = Vec3::ZERO;
        for (p, expected) in points.into_iter().zip([Vec3::NEG_X * 2., Vec3::Y * 0.5]) {
            let value = vm.invoke(impulse.clone(), &[p])?.unwrap();
            let vector = e.layouts.vec3(&mut vm, &value)?;
            assert_eq!(vector, expected * sign);
            sum += vector;
        }
        let value = vm.invoke(total.clone(), &[object])?.unwrap();
        assert_eq!(sum, e.layouts.vec3(&mut vm, &value)?);
    }
    Ok(())
}
