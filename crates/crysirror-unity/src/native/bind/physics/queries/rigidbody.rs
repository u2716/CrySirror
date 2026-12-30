// SPDX-License-Identifier: MPL-2.0
//! Rigidbody sweeps use the compound's individual collider layers and
//! ignored pairs. The scene query decides which targets can be triggers.
use super::*;

struct Source {
    id: i32,
    mask: u32,
    shape: ShapeQuery,
}

fn source_layer(e: &Engine, id: i32) -> R<Option<u32>> {
    let w = e.world()?;
    let obj = w.obj(id)?;
    let crate::native::world::Kind::Component(c) = &obj.kind else {
        return Err(host("non-component in collider index"));
    };
    // A triangle mesh can be hit, but cannot be the moving shape.
    if !matches!(obj.class, 65 | 135 | 136)
        && !(obj.class == 64 && c.fields.bool("m_Convex") == Some(true))
    {
        return Ok(None);
    }
    Ok(Some(w.go(c.go)?.layer as u32))
}

pub(super) fn body_sweep(
    e: &Engine,
    vm: &mut Runtime,
    owner: i32,
    direction: Vec3,
    max: f32,
    triggers: bool,
) -> R<Vec<(i32, SurfaceHit)>> {
    if max.is_nan() || max < 0. || direction.try_normalize().is_none() {
        return Ok(Vec::new());
    }
    let mut own = Vec::new();
    let mut union = 0;
    for id in geometry::eligible(e, -1, true)? {
        if body::body_of(e, id)? != Some(owner) {
            continue;
        }
        let Some(layer) = source_layer(e, id)? else {
            continue;
        };
        let mask = body::collision_mask(e, layer)?;
        if mask != 0
            && let Some(shape) = geometry::placed(e, vm, id)?
        {
            own.push(Source { id, mask, shape });
            union |= mask;
        }
    }
    let mut hits = Vec::new();
    if own.is_empty() {
        return Ok(hits);
    }
    for target_id in geometry::eligible(e, union as i32, triggers)? {
        if body::body_of(e, target_id)? == Some(owner) {
            continue;
        }
        let bit = {
            let w = e.world()?;
            1u32 << w.go(w.owner(target_id)?)?.layer
        };
        // Delay mesh cooking until a source actually accepts this target.
        let mut target = None;
        let mut best: Option<SurfaceHit> = None;
        for source in &own {
            if source.mask & bit == 0 || body::pair_ignored(e, source.id, target_id)? {
                continue;
            }
            if target.is_none() {
                target = geometry::placed(e, vm, target_id)?;
            }
            let Some(shape) = &target else { break };
            if let Some(hit) = source
                .shape
                .sweep(direction, max, shape)
                .map_err(anyhow_err)?
                && best.as_ref().is_none_or(|b| hit.distance < b.distance)
            {
                best = Some(hit);
            }
        }
        if let Some(hit) = best {
            hits.push((target_id, hit));
        }
    }
    Ok(hits)
}

#[test]
#[ignore = "original Mono PhysicsModule with QueryTriggerInteraction"]
fn compound_sweep_filters_each_source_before_selecting_the_nearest() -> anyhow::Result<()> {
    use crate::managed::Value as Field;
    use crate::native::{bind, bind::props};
    const RB: &str = "UnityEngine.Rigidbody";
    let (e, mut vm, ph) = fixtures::scene()?;
    let rigidbody = vm.find_type(ph, RB)?;
    let sphere = vm.find_type(ph, "UnityEngine.SphereCollider")?;
    let root = bind::core::create_game_object(&e, &mut vm, None, "root", false)?;
    let tr = e.world()?.transform_of(root)?;
    let owner = bind::core::add_component(&e, &mut vm, root, &rigidbody)?;
    let receiver = e.world()?.wrapper(owner)?;
    let insert = |vm: &mut Runtime, layer, x: f32, parent| -> anyhow::Result<i32> {
        let go = bind::core::create_game_object(&e, vm, None, "sphere", false)?;
        {
            let mut w = e.world()?;
            w.go_mut(go)?.layer = layer;
            let transform = w.transform_of(go)?;
            w.set_parent(transform, parent, false)?;
            w.set_local_position(transform, Vec3::X * x)?;
        }
        let id = bind::core::add_component(&e, vm, go, &sphere)?;
        props::update_fields(&e, id, |f| {
            props::set_field(f, "m_Radius", Field::Float(0.5))
        })?;
        Ok(id)
    };
    let far = insert(&mut vm, 3, 0., Some(tr))?;
    let near = insert(&mut vm, 4, 1., Some(tr))?;
    let target = insert(&mut vm, 5, 5., None)?;
    assert_eq!(body::body_of(&e, near)?, Some(owner));

    let sweep = vm.find_method(ph, RB, "SweepTestAll", 3)?;
    let cast = |vm: &mut Runtime, dir, max, qti| -> anyhow::Result<Option<f32>> {
        let dir = e.layouts.new_vec3(vm, dir)?;
        let array = vm
            .invoke(
                sweep.clone(),
                &[receiver.clone(), dir, Value::F32(max), Value::I32(qti)],
            )?
            .unwrap();
        let hits = vm.array_values(&array)?;
        if hits.is_empty() {
            return Ok(None);
        }
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        let identity = member(vm, hit, "m_Collider")?;
        assert_eq!(
            bind::entity_ids::decode(vm, &identity)?,
            e.world()?.instance_id(target)?
        );
        let point = member(vm, hit, "m_Point")?;
        assert!(e.layouts.vec3(vm, &point)?.abs_diff_eq(Vec3::X * 4.5, 1e-4));
        Ok(Some(member(vm, hit, "m_Distance")?.as_f32()?))
    };
    let mask = |vm: &mut Runtime, ignore| -> anyhow::Result<()> {
        vm.invoke_static(
            ph,
            PHYS,
            "IgnoreLayerCollision",
            &[Value::I32(4), Value::I32(5), Value::I32(ignore)],
        )?;
        Ok(())
    };
    let direction = Vec3::X * 2.;
    mask(&mut vm, 1)?;
    assert!((cast(&mut vm, direction, 10., 1)?.unwrap() - 4.).abs() < 1e-4);
    body::ignore_collision(&e, target, far, true)?;
    assert_eq!(cast(&mut vm, direction, 10., 1)?, None);
    body::ignore_collision(&e, far, target, false)?;
    mask(&mut vm, 0)?;
    assert!((cast(&mut vm, direction, 10., 1)?.unwrap() - 3.).abs() < 1e-4);
    let first = vm.find_method(ph, RB, "SweepTest", 3)?;
    let hit_ty = vm.find_type(ph, HIT)?;
    let blank = vm.default_value(&hit_ty)?;
    let out = Value::ByRef(ManagedByRef::Boxed(
        vm.box_value(blank, &hit_ty)?.as_object()?,
    ));
    let dir = e.layouts.new_vec3(&mut vm, direction)?;
    for (distance, expected) in [(10., true), (2., false)] {
        let flag = vm
            .invoke(
                first.clone(),
                &[
                    receiver.clone(),
                    dir.clone(),
                    out.clone(),
                    Value::F32(distance),
                ],
            )?
            .unwrap();
        assert_eq!(flag.as_i32()? != 0, expected);
        let identity = member(&vm, &out, "m_Collider")?;
        let id = bind::entity_ids::decode(&mut vm, &identity)?;
        assert_eq!(
            id,
            if expected {
                e.world()?.instance_id(target)?
            } else {
                0
            }
        );
    }
    assert_eq!(cast(&mut vm, Vec3::ZERO, 10., 1)?, None);
    assert_eq!(cast(&mut vm, direction, 2.9, 1)?, None);
    props::update_fields(&e, target, |f| {
        props::set_field(f, "m_IsTrigger", Field::Bool(true))
    })?;
    assert_eq!(cast(&mut vm, direction, 10., 1)?, None);
    assert!(cast(&mut vm, direction, 10., 2)?.is_some());
    props::update_fields(&e, owner, |f| {
        props::set_field(f, "m_DetectCollisions", Field::Bool(false))
    })?;
    assert_eq!(cast(&mut vm, direction, 10., 2)?, None);
    props::update_fields(&e, owner, |f| {
        props::set_field(f, "m_DetectCollisions", Field::Bool(true))
    })?;

    if e.managed_type_if_loaded(&vm, "UnityEngine.ClosestPointCommand")?
        .is_some()
    {
        closest_command(&e, &mut vm, target)?;
    }

    // Publishing is explicitly solver -> scene. A read of the Transform
    // during publication would accidentally import the unsynchronized edit.
    if let Ok(publish) = vm.find_method(ph, RB, "PublishTransform", 0) {
        let read = vm.find_method(ph, RB, "get_position", 0)?;
        let position = vm.invoke(read, std::slice::from_ref(&receiver))?.unwrap();
        assert_eq!(e.layouts.vec3(&mut vm, &position)?, Vec3::ZERO);
        e.world()?.set_world_position(tr, Vec3::Y)?;
        vm.invoke(publish, std::slice::from_ref(&receiver))?;
        assert_eq!(e.world()?.world_position(tr)?, Vec3::ZERO);
    }
    mass_frame(&e, &mut vm, receiver)?;
    Ok(())
}

#[cfg(test)]
fn closest_command(e: &Engine, vm: &mut Runtime, target: i32) -> anyhow::Result<()> {
    const COMMAND: &str = "UnityEngine.ClosestPointCommand";
    let ty = e.managed_type(vm, COMMAND)?;
    let id = if vm
        .find_method(ty.assembly, COMMAND, "get_colliderEntityId", 0)
        .is_ok()
    {
        "<colliderEntityId>k__BackingField"
    } else {
        "<colliderInstanceID>k__BackingField"
    };
    let point = e.layouts.new_vec3(vm, Vec3::X * 10.)?;
    let position = e.layouts.new_vec3(vm, Vec3::X * 2.)?;
    let rotation = e.layouts.new_quat(vm, glam::Quat::IDENTITY)?;
    let scale = e.layouts.new_vec3(vm, Vec3::new(4., 1., 1.))?;
    let instance = e.world()?.instance_id(target)?;
    let command = named(
        e,
        vm,
        COMMAND,
        &[
            ("<point>k__BackingField", point),
            (id, Value::I32(instance)),
            ("<position>k__BackingField", position),
            ("<rotation>k__BackingField", rotation),
            ("<scale>k__BackingField", scale),
        ],
    )?;
    let bytes = vm.native_value_image(&ty, &command)?;
    let src = vm.allocate_domain_storage(bytes.len(), 8)?;
    let dest = vm.allocate_domain_storage(16, 4)?;
    vm.write_native(src, &bytes)?;
    vm.write_native(dest, &[0xaa; 16])?;
    let boxed = |vm: &mut Runtime, name| -> anyhow::Result<Value> {
        let ty = e.managed_type(vm, name)?;
        let blank = vm.default_value(&ty)?;
        let id = vm.box_value(blank, &ty)?.as_object()?;
        Ok(Value::ByRef(ManagedByRef::Boxed(id)))
    };
    let parameters = boxed(
        vm,
        "Unity.Jobs.LowLevel.Unsafe.JobsUtility+JobScheduleParameters",
    )?;
    let handle = boxed(vm, "Unity.Jobs.JobHandle")?;
    vm.invoke_static(
        ty.assembly,
        COMMAND,
        "ScheduleClosestPointCommandBatch_Injected",
        &[
            parameters,
            Value::NativeInt(src as isize),
            Value::I32(1),
            Value::NativeInt(dest as isize),
            Value::I32(1),
            Value::I32(1),
            handle,
        ],
    )?;
    let result = vm.read_native(dest, 16)?;
    assert_eq!(batch::vec(&result, 0), Vec3::X * 4.);
    assert_eq!(&result[12..], &[0xaa; 4]);
    let live = geometry::placed(e, vm, target)?.unwrap();
    assert_eq!(live.closest_point(Vec3::X * 10.), Vec3::X * 5.5);
    Ok(())
}

#[cfg(test)]
fn mass_frame(e: &Engine, vm: &mut Runtime, receiver: Value) -> anyhow::Result<()> {
    const RB: &str = "UnityEngine.Rigidbody";
    let ty = e.managed_type(vm, RB)?;
    let call = |vm: &mut Runtime, name, args: &[Value]| -> anyhow::Result<Option<Value>> {
        let method = vm.find_method(ty.assembly, RB, name, args.len())?;
        let mut params = vec![receiver.clone()];
        params.extend_from_slice(args);
        Ok(vm.invoke(method, &params)?)
    };
    let read = |vm: &mut Runtime, name| -> anyhow::Result<Vec3> {
        let result = call(vm, name, &[])?.unwrap();
        Ok(e.layouts.vec3(vm, &result)?)
    };
    let set = |vm: &mut Runtime, name, vector| -> anyhow::Result<()> {
        let vector = e.layouts.new_vec3(vm, vector)?;
        call(vm, name, &[vector])?;
        Ok(())
    };
    let initial = read(vm, "get_centerOfMass")?;
    assert!(initial.abs_diff_eq(Vec3::X * 0.5, 1e-4));
    let rotation = e
        .layouts
        .new_quat(vm, glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2))?;
    call(vm, "set_rotation", &[rotation])?;
    set(vm, "set_position", Vec3::X * 3.)?;
    set(vm, "set_centerOfMass", Vec3::X * 2.)?;
    assert!(read(vm, "get_worldCenterOfMass")?.abs_diff_eq(Vec3::new(3., 2., 0.), 1e-4));
    set(vm, "set_angularVelocity", Vec3::Z)?;
    let origin = e.layouts.new_vec3(vm, Vec3::X * 3.)?;
    let velocity = call(vm, "GetPointVelocity", &[origin])?.unwrap();
    assert!(
        e.layouts
            .vec3(vm, &velocity)?
            .abs_diff_eq(Vec3::X * 2., 1e-4)
    );
    call(vm, "ResetCenterOfMass", &[])?;
    assert!(read(vm, "get_centerOfMass")?.abs_diff_eq(initial, 1e-4));

    let tensor = read(vm, "get_inertiaTensor")?;
    set(vm, "set_inertiaTensor", Vec3::new(7., 8., 9.))?;
    assert!(read(vm, "get_inertiaTensor")?.abs_diff_eq(Vec3::new(7., 8., 9.), 1e-4));
    call(vm, "ResetInertiaTensor", &[])?;
    let identity = e.layouts.new_quat(vm, glam::Quat::IDENTITY)?;
    call(vm, "set_inertiaTensorRotation", &[identity])?;
    assert!(read(vm, "get_inertiaTensor")?.abs_diff_eq(tensor, 1e-4));
    Ok(())
}
