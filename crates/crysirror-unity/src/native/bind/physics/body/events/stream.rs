// SPDX-License-Identifier: MPL-2.0
//! Physics.ReportContacts iterates body headers, then every collider
//! pair in that header. The point stream remains live through the callback.
use super::*;

struct Group {
    actors: [i32; 2],
    pairs: Vec<Event>,
}

fn groups(events: Vec<Event>) -> Vec<Group> {
    let mut indices = BTreeMap::new();
    let mut groups = Vec::new();
    for mut event in events {
        // A static collider has its own actor in the shared world even
        // though the corresponding managed body reference is null.
        let actors = event.sides.map(|s| s.body.unwrap_or(s.collider));
        let [a, b] = actors;
        let index = indices.entry((a.min(b), a.max(b))).or_insert_with(|| {
            groups.push(Group {
                actors,
                pairs: Vec::new(),
            });
            groups.len() - 1
        });
        let group = &mut groups[*index];
        if group.actors != actors {
            event.sides.swap(0, 1);
            for point in &mut event.points {
                point.normal = -point.normal;
            }
        }
        group.pairs.push(event);
    }
    groups
}

pub(super) fn scene_contact(e: &Engine, vm: &mut Runtime, events: Vec<Event>) -> R<()> {
    let groups = groups(events);
    let mut size = |name: &str| -> R<usize> {
        let ty = e.managed_type(vm, name)?;
        vm.unmanaged_size(&ty)?
            .filter(|&n| n > 0)
            .ok_or_else(|| host(format!("{name} layout")))
    };
    let sizes = [size(HEADER)?, size(PAIR)?, size(POINT)?];
    let (length, point_start) = layout(&groups, sizes)?;
    let base = vm.allocate_domain_storage(length, 16)?;
    let result = fill_records(e, vm, &groups, base, sizes, point_start).and_then(|()| {
        let physics = e.managed_type(vm, PHYS)?;
        let method = vm.find_method(physics.assembly, PHYS, "OnSceneContact", 3)?;
        let scene_ty = e.managed_type(vm, SCENE)?;
        let scene = vm.default_value(&scene_ty)?;
        let args = [
            scene,
            Value::NativeInt(base as isize),
            Value::I32(groups.len() as i32),
        ];
        crate::native::lifecycle::guarded(e, vm, "Physics.OnSceneContact", |vm| {
            vm.invoke(method, &args)
        })
    });
    vm.release_domain_storage(base)?;
    result.map(|_| ())
}

fn layout(groups: &[Group], [header, pair, point]: [usize; 3]) -> R<(usize, usize)> {
    let overflow = || host("contact stream size overflow");
    let mut bytes = groups.len().checked_mul(header).ok_or_else(overflow)?;
    let mut points = 0usize;
    for group in groups {
        let span = pair.checked_mul(group.pairs.len()).ok_or_else(overflow)?;
        bytes = bytes.checked_add(span).ok_or_else(overflow)?;
        for event in &group.pairs {
            let span = point.checked_mul(event.points.len()).ok_or_else(overflow)?;
            points = points.checked_add(span).ok_or_else(overflow)?;
        }
    }
    Ok((bytes.checked_add(points).ok_or_else(overflow)?, bytes))
}

fn fill_records(
    e: &Engine,
    vm: &mut Runtime,
    groups: &[Group],
    base: usize,
    [header, pair, point]: [usize; 3],
    point_start: usize,
) -> R<()> {
    let mut pair_at = base + groups.len() * header;
    let mut next = base + point_start;
    for (i, group) in groups.iter().enumerate() {
        let first_pair = pair_at;
        for ev in &group.pairs {
            let [a, b] = ev.sides;
            let mut bytes = Vec::with_capacity(ev.points.len() * point);
            let mut sum = Vec3::ZERO;
            for p in &ev.points {
                let impulse = p.normal * p.normal_impulse;
                sum += impulse;
                let position = e.layouts.new_vec3(vm, p.point)?;
                let normal = e.layouts.new_vec3(vm, p.normal)?;
                let impulse = e.layouts.new_vec3(vm, impulse)?;
                bytes.extend(record(
                    e,
                    vm,
                    POINT,
                    &[
                        ("m_Position", position),
                        ("m_Separation", Value::F32(p.separation)),
                        ("m_Normal", normal),
                        ("m_InternalFaceIndex0", Value::I32(-1)),
                        ("m_Impulse", impulse),
                        ("m_InternalFaceIndex1", Value::I32(-1)),
                    ],
                )?);
            }
            if !bytes.is_empty() {
                vm.write_native(next, &bytes)?;
            }
            let events_flag = match ev.phase {
                ContactPhase::Enter => 0x4,
                ContactPhase::Stay => 0x8,
                ContactPhase::Exit => 0x10,
            };
            let (first, second) = (
                id_value(e, vm, PAIR, "m_ColliderID", Some(a.collider))?,
                id_value(e, vm, PAIR, "m_OtherColliderID", Some(b.collider))?,
            );
            let sum = e.layouts.new_vec3(vm, sum)?;
            let bytes = record(
                e,
                vm,
                PAIR,
                &[
                    ("m_ColliderID", first),
                    ("m_OtherColliderID", second),
                    ("m_StartPtr", Value::NativeInt(next as isize)),
                    ("m_NbPoints", Value::I32(ev.points.len() as i32)),
                    (
                        "m_Flags",
                        Value::I32(if ev.points.is_empty() { 0 } else { 0x10 }),
                    ),
                    ("m_Events", Value::I32(events_flag)),
                    ("m_ImpulseSum", sum),
                ],
            )?;
            vm.write_native(pair_at, &bytes)?;
            next += ev.points.len() * point;
            pair_at += pair;
        }
        let [a, b] = group.pairs[0].sides;
        let (first, second) = (
            id_value(e, vm, HEADER, "m_BodyID", a.body)?,
            id_value(e, vm, HEADER, "m_OtherBodyID", b.body)?,
        );
        // `Collision.relativeVelocity` negates this for the unflipped side.
        let relative = e.layouts.new_vec3(vm, a.linear - b.linear)?;
        let mut velocity = [Value::Null, Value::Null, Value::Null, Value::Null];
        for (slot, v) in velocity
            .iter_mut()
            .zip([a.linear, a.angular, b.linear, b.angular])
        {
            *slot = e.layouts.new_vec3(vm, v)?;
        }
        let [this_linear, this_angular, other_linear, other_angular] = velocity;
        let bytes = record(
            e,
            vm,
            HEADER,
            &[
                ("m_BodyID", first),
                ("m_OtherBodyID", second),
                ("m_StartPtr", Value::NativeInt(first_pair as isize)),
                ("m_NbPairs", Value::I32(group.pairs.len() as i32)),
                ("m_RelativeVelocity", relative),
                ("m_ThisBodyLinearVelocity", this_linear),
                ("m_ThisBodyAngularVelocity", this_angular),
                ("m_OtherBodyLinearVelocity", other_linear),
                ("m_OtherBodyAngularVelocity", other_angular),
            ],
        )?;
        vm.write_native(base + i * header, &bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{event, setup};
    use super::*;

    #[test]
    fn group_preserves_body_order_and_keeps_distinct_static_actors() {
        let first = event([1, 10, 20]);
        let mut exchanged = event([1, 11, 20]);
        exchanged.sides.swap(0, 1);
        exchanged.points[0].normal = Vec3::X;
        let groups = groups(vec![first, event([1, 12, 21]), exchanged]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].pairs.len(), 2);
        assert_eq!(groups[0].pairs[1].sides[0].collider, 11);
        assert_eq!(groups[0].pairs[1].points[0].normal, Vec3::NEG_X);
        assert_eq!(groups[1].actors, [1, 21]);
        assert_eq!(layout(&groups, [8, 16, 32]).unwrap(), (160, 64));
        assert!(layout(&groups, [usize::MAX, 16, 32]).is_err());
    }

    #[test]
    #[ignore = "original PhysicsModule exposing ContactPairHeader and ContactPair"]
    fn original_contact_arrays_honor_capacity_flip_and_callback_lifetime() -> anyhow::Result<()> {
        let (e, mut vm, ph, ids) = setup()?;
        let mut ev = event(ids);
        let second = ContactPoint {
            point: Vec3::Z,
            ..ev.points[0]
        };
        ev.points.push(second);
        let groups = groups(vec![ev]);
        let mut size = |name| -> R<usize> {
            let ty = e.managed_type(&vm, name)?;
            vm.unmanaged_size(&ty)?
                .ok_or_else(|| host("contact layout"))
        };
        let sizes = [size(HEADER)?, size(PAIR)?, size(POINT)?];
        let (length, start) = layout(&groups, sizes)?;
        let base = vm.allocate_domain_storage(length, 16)?;
        fill_records(&e, &mut vm, &groups, base, sizes, start)?;
        let pair_ty = vm.find_type(ph, PAIR)?;
        let image = vm.read_native(base + sizes[0], sizes[1])?;
        let pair = vm.native_value_from_image(&pair_ty, &image)?;
        let method = vm.find_method(ph, PAIR, "ExtractContactsArray", 2)?;
        let contact = vm.find_type(ph, "UnityEngine.ContactPoint")?;
        let blank = vm.default_value(&contact)?;
        for (capacity, flipped) in [(0, false), (1, true), (3, false)] {
            let array =
                Value::Object(vm.new_array(contact.clone(), vec![blank.clone(); capacity])?);
            let count = vm
                .invoke(
                    method.clone(),
                    &[pair.clone(), array.clone(), Value::I32(i32::from(flipped))],
                )?
                .unwrap();
            assert_eq!(count.as_i32()?, capacity.min(2) as i32);
            let values = vm.array_values(&array)?;
            if capacity == 0 {
                continue;
            }
            let normal = get_field(&vm, &values[0], "m_Normal")?;
            let impulse = get_field(&vm, &values[0], "m_Impulse")?;
            let this = get_field(&vm, &values[0], "m_ThisColliderInstanceID")?;
            assert_eq!(
                e.layouts.vec3(&mut vm, &normal)?,
                if flipped { Vec3::X } else { Vec3::NEG_X }
            );
            assert_eq!(e.layouts.vec3(&mut vm, &impulse)?, Vec3::NEG_X * 2.);
            assert_eq!(
                this.as_i32()?,
                e.world()?.instance_id(ids[1 + usize::from(flipped)])?
            );
            if capacity > 2 {
                let position = get_field(&vm, &values[1], "m_Point")?;
                assert_eq!(e.layouts.vec3(&mut vm, &position)?, Vec3::Z);
                assert_eq!(values[2], blank);
            }
        }
        vm.release_domain_storage(base)?;
        let array = Value::Object(vm.new_array(contact, vec![blank.clone()])?);
        assert!(
            vm.invoke(method, &[pair, array.clone(), Value::I32(0)])
                .is_err()
        );
        assert_eq!(vm.array_values(&array)?, [blank]);
        Ok(())
    }
}
