// SPDX-License-Identifier: MPL-2.0
//! Packed array element storage: scalar truncation, struct records and
//! range edits behave like the unpacked `Value` form.
use unity_clr::value::{Elements, FieldHandle, PackedKind, PackedLayout, PackedScalar, StructValue};
use unity_clr::value::{ManagedByRef, ObjectData, ObjectRef};
use unity_clr::{TypeHandle, Value};
use std::sync::Arc;


fn vector2() -> Arc<PackedLayout> {
    let ty = TypeHandle::new(3, 0x0200_0001);
    let f32_layout = Arc::new(PackedLayout::scalar(TypeHandle::builtin(12), PackedScalar::F32));
    let fields = (1..=2).map(|t| (FieldHandle::new(3, 0x0400_0000 + t, ty.clone()), (t as usize - 1) * 4, f32_layout.clone())).collect();
    Arc::new(PackedLayout { ty, size: 8, kind: PackedKind::Fields(fields) })
}

#[test]
fn packed_scalars_truncate_like_stelem_and_round_trip() {
    let byte = Arc::new(PackedLayout::scalar(TypeHandle::builtin(5), PackedScalar::U8));
    let mut e = Elements::zeroed(byte, 3).unwrap();
    e.set(0, Value::I32(300)).unwrap();
    e.set(2, Value::I32(-1)).unwrap();
    assert_eq!(e.to_vec(), [Value::I32(44), Value::I32(0), Value::I32(255)]);
    assert_eq!(e.bytes(), Some(&[44u8, 0, 255][..]));
    let float = Arc::new(PackedLayout::scalar(TypeHandle::builtin(12), PackedScalar::F32));
    let mut f = Elements::pack(float, &[Value::F64(0.5), Value::F32(2.)]).unwrap();
    assert_eq!(f.get(0), Some(Value::F32(0.5)));
    assert!(f.set(1, Value::Null).is_err());
    assert_eq!(f.get(2), None);
}

#[test]
fn packed_structs_rebuild_field_records_and_edit_ranges() {
    let layout = vector2();
    let make = |x: f32, y: f32| {
        let PackedKind::Fields(fields) = &layout.kind else { unreachable!() };
        let mut s = StructValue::new(layout.ty.clone());
        s.fields.insert(fields[0].0.clone(), Value::F32(x));
        s.fields.insert(fields[1].0.clone(), Value::F32(y));
        Value::Struct(Box::new(s))
    };
    let values = [make(1., 2.), make(3., 4.), make(5., 6.)];
    let mut e = Elements::pack(layout.clone(), &values).unwrap();
    assert_eq!(e.payload_bytes(), 24);
    assert_eq!(e.to_vec(), values);
    e.copy_within(0, 1, 2).unwrap();
    assert_eq!(e.to_vec(), [make(1., 2.), make(1., 2.), make(3., 4.)]);
    e.reverse(0, 3).unwrap();
    assert_eq!(e.first(), Some(make(3., 4.)));
    e.push(make(7., 8.)).unwrap();
    assert_eq!(e.remove(0).unwrap(), make(3., 4.));
    assert_eq!(e.last(), Some(make(7., 8.)));
    assert_eq!(e.len(), 3);
    // Packed and unpacked arrays with the same elements compare equal.
    assert_eq!(e, Elements::from(e.to_vec()));
}

#[test]
fn packed_reads_preserve_offsets_float_bits_and_field_identity() {
    let vector = vector2();
    let ty = TypeHandle::new(3, 0x0200_0002);
    let key = |token| FieldHandle::new(3, token, ty.clone());
    let first = key(5);
    let last = key(12);
    let scalar = Arc::new(PackedLayout::scalar(TypeHandle::builtin(12), PackedScalar::F32));
    let outer = PackedLayout {
        ty: ty.clone(),
        size: 16,
        kind: PackedKind::Fields(vec![
            (first.clone(), 8, vector),
            (last.clone(), 0, scalar.clone()),
        ]),
    };
    let bytes = [7.0f32.to_bits(), 0, 0x8000_0000, 0x7fc0_1234].map(u32::to_ne_bytes).concat();
    let Value::Struct(record) = outer.read(&bytes) else { unreachable!() };
    assert_eq!(record.fields.keys().collect::<Vec<_>>(), [&first, &last]);
    assert_eq!(record.fields[&last], Value::F32(7.0));
    let Value::Struct(inner) = &record.fields[&first] else { unreachable!() };
    let bits: Vec<_> = inner.fields.values().map(|v| v.as_f32().unwrap().to_bits()).collect();
    assert_eq!(bits, [0x8000_0000, 0x7fc0_1234]);

    // Equal tokens with different owners are distinct. Repeating an
    // identical handle overwrites its value without changing iteration order.
    let other = FieldHandle::new(3, first.token, TypeHandle::new(3, 0x0200_0003));
    let repeated = PackedLayout {
        ty,
        size: 16,
        kind: PackedKind::Fields(vec![
            (first.clone(), 4, scalar.clone()),
            (other.clone(), 8, scalar.clone()),
            (first.clone(), 0, scalar),
        ]),
    };
    let Value::Struct(record) = repeated.read(&bytes) else { unreachable!() };
    assert_eq!(record.fields.keys().collect::<Vec<_>>(), [&first, &other]);
    assert_eq!(record.fields[&first], Value::F32(7.0));
    assert_eq!(record.fields[&other].as_f32().unwrap().to_bits(), 0x8000_0000);
}

#[test]
fn packed_store_validates_actual_nested_references_in_visit_order() {
    let mut vm = unity_clr::Runtime::new();
    let layout = vector2();
    let array = vm.heap.allocate(ObjectData::Array {
        element_type: layout.ty.clone(),
        lengths: vec![1],
        lower_bounds: vec![0],
        elements: Elements::zeroed(layout.clone(), 1).unwrap(),
    }).unwrap();
    let address = ManagedByRef::ArrayElement { array, index: 0 };
    let original = vm.read_byref(&address).unwrap();
    original.visit_object_refs(|_| panic!("numeric vector reported an object"));
    let Value::Struct(mut record) = original.clone() else { unreachable!() };
    let PackedKind::Fields(fields) = &layout.kind else { unreachable!() };
    record.fields.insert(fields[0].0.clone(), Value::F32(5.0));
    let changed = Value::Struct(record.clone());
    vm.write_byref(&address, changed.clone()).unwrap();
    assert_eq!(vm.read_byref(&address).unwrap(), changed);

    // The packed destination would ignore these extra fields. The store
    // must still check their references before changing any bytes.
    let other = vm.heap.allocate(ObjectData::String(vec![65])).unwrap();
    let stale = ObjectRef { generation: array.generation.wrapping_add(1), ..array };
    let key = |token| FieldHandle::new(3, token, layout.ty.clone());
    let mut nested = StructValue::new(layout.ty.clone());
    nested.fields.insert(key(5), Value::Object(stale));
    nested.fields.insert(key(6), Value::ByRef(ManagedByRef::StructField {
        parent: Box::new(address.clone()),
        field: Arc::new(fields[0].0.clone()),
    }));
    record.fields.insert(fields[0].0.clone(), Value::F32(9.0));
    record.fields.insert(key(3), Value::Object(other));
    record.fields.insert(key(4), Value::Struct(Box::new(nested)));
    let invalid = Value::Struct(record);
    let mut owners = Vec::new();
    invalid.visit_object_refs(|owner| owners.push(owner));
    assert_eq!(owners, [array, stale, other]);
    assert!(vm.write_byref(&address, invalid).is_err());
    assert_eq!(vm.read_byref(&address).unwrap(), changed);
}
