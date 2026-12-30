// SPDX-License-Identifier: MPL-2.0
//! Conversion of the native contact stream for Collision.GetContacts.
use super::*;
use crate::native::math::{bool_arg, deref};
use crysirror_dotnet::clr::value::ObjectData;

const CONTACT: &str = "UnityEngine.ContactPoint";

fn extract(
    e: &Engine,
    vm: &mut Runtime,
    pair: &Value,
    flipped: bool,
    capacity: Option<usize>,
) -> R<Vec<Value>> {
    let count = get_field(vm, pair, "m_NbPoints")?.as_i32()? as u32 as usize;
    let count = capacity.map_or(count, |limit| count.min(limit));
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > crate::MAX_OBJECTS {
        return Err(host("excessive physics contact count"));
    }
    let start = get_field(vm, pair, "m_StartPtr")?.as_native_int()? as usize;
    let point_ty = e.managed_type(vm, POINT)?;
    let size = vm
        .unmanaged_size(&point_ty)?
        .filter(|&s| s > 0)
        .ok_or_else(|| host("contact point layout"))?;
    let bytes = count
        .checked_mul(size)
        .ok_or_else(|| host("contact stream size overflow"))?;
    vm.check_guest_range(start, bytes)?;
    let mut this = get_field(vm, pair, "m_ColliderID")?;
    let mut other = get_field(vm, pair, "m_OtherColliderID")?;
    if flipped {
        std::mem::swap(&mut this, &mut other);
    }

    let mut values = Vec::with_capacity(count);
    for i in 0..count {
        let image = vm.read_native(start + i * size, size)?;
        let p = vm.native_value_from_image(&point_ty, &image)?;
        // Collision.GetContact flips the normal and swaps the two
        // collider IDs. Its impulse is copied directly from the stream.
        let mut normal = get_field(vm, &p, "m_Normal")?;
        if flipped {
            let n = e.layouts.vec3(vm, &normal)?;
            normal = e.layouts.new_vec3(vm, -n)?;
        }
        let position = get_field(vm, &p, "m_Position")?;
        let impulse = get_field(vm, &p, "m_Impulse")?;
        let separation = get_field(vm, &p, "m_Separation")?;
        values.push(make_struct(
            e,
            vm,
            CONTACT,
            &[
                ("m_Point", position),
                ("m_Normal", normal),
                ("m_Impulse", impulse),
                ("m_ThisColliderInstanceID", this.clone()),
                ("m_OtherColliderInstanceID", other.clone()),
                ("m_ThisColliderEntityId", this.clone()),
                ("m_OtherColliderEntityId", other.clone()),
                ("m_Separation", separation),
            ],
        )?);
    }
    Ok(values)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (name, list) in [("ExtractContactsArray", false), ("ExtractContacts", true)] {
        on(vm, e, PAIR, &[name], 2, false, move |e, vm, a| {
            let flipped = bool_arg(&a[2])?;
            let own = deref(vm, &a[0])?;
            let output = deref(vm, &a[1])?;
            if list {
                let values = extract(e, vm, &own, flipped, None)?;
                let count = values.len();
                vm.list_assign(output.as_object()?, values)?;
                return Ok(Some(Value::I32(count as i32)));
            }
            let ObjectData::Array { elements, .. } = vm.heap.get(output.as_object()?)? else {
                return Err(host("contact destination must be an array"));
            };
            let capacity = elements.len();
            let values = extract(e, vm, &own, flipped, Some(capacity))?;
            crate::native::bind::physics::results(e, vm, CONTACT, values, Some(&output))
        });
    }
}
