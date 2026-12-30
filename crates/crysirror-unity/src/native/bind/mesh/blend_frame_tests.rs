// SPDX-License-Identifier: MPL-2.0
use super::*;
use glam::Vec3;

#[test]
#[ignore = "requires original 2019.4 or recent Mono Mesh BoneWeight1 APIs"]
fn original_mesh_variable_influences_quantize_and_reject_invalid_counts() -> anyhow::Result<()> {
    use crate::native::bind::extras::get_field;
    use anyhow::Context;
    let (mut vm, e, asm) = super::super::index_topology_tests::framework()?;
    let ty = vm.find_type(asm, M)?;
    let obj = Value::Object(vm.new_object(&ty)?);
    let _root = vm.root(obj.as_object()?)?;
    let ctor = vm.find_method(asm, M, ".ctor", 0)?;
    vm.invoke(ctor, std::slice::from_ref(&obj))?;
    let id = e.world()?.id(&obj)?;
    let vector = vm.find_type(asm, "UnityEngine.Vector3")?;
    let points = [Vec3::X, Vec3::Y].into_iter().map(|p| e.layouts.new_vec3(&mut vm, p))
        .collect::<R<Vec<_>>>()?;
    let vertices = Value::Object(vm.new_array(vector, points)?);
    let set = vm.find_method(asm, M, "set_vertices", 1)?;
    vm.invoke(set, &[obj.clone(), vertices])?;
    let counts = vm.allocate_domain_storage(2, 1)?;
    let records = vm.allocate_domain_storage(6 * 8, 4)?;
    let upload = vm.find_method(asm, M, "InternalSetBoneWeights", 4)?;
    let write = |vm: &mut Runtime, nv, nw| vm.invoke(upload.clone(), &[
        obj.clone(), Value::NativeInt(counts as isize), Value::I32(nv),
        Value::NativeInt(records as isize), Value::I32(nw),
    ]);
    let source = |row: [f32; 6]| {
        row.into_iter().zip([1i32, 2, 3, 4, 5, 42])
            .flat_map(|(w, j)| w.to_le_bytes().into_iter().chain(j.to_le_bytes()))
            .collect::<Vec<_>>()
    };
    let read = |vm: &mut Runtime, getter: &str, len: i32, stride: usize| -> anyhow::Result<Vec<u8>> {
        let method = vm.find_method(asm, M, getter, 0)?;
        let array = vm.invoke(method, std::slice::from_ref(&obj))?.context("Mesh weight array")?;
        assert_eq!(get_field(vm, &array, "m_Length")?.as_i32()?, len);
        let ptr = get_field(vm, &array, "m_Buffer")?.as_native_int()? as usize;
        Ok(vm.read_native(ptr, len as usize * stride)?)
    };
    vm.write_native(counts, &[5, 1])?;
    vm.write_native(records, &source([0.25, 0.25, 0.25, 0.125, 0.125, 1.]))?;
    write(&mut vm, 2, 6)?;
    // Independent rounding would total 65536. The last weight is clipped
    // to 8191, not the first weight reduced to 16383.
    let q = [16384u32, 16384, 16384, 8192, 8191, 65535];
    let expected = source(q.map(|v| v as f32 * (1. / 65535.)));
    assert_eq!(read(&mut vm, "GetBonesPerVertex", 2, 1)?, [5, 1]);
    assert_eq!(read(&mut vm, "GetAllBoneWeights", 6, 8)?, expected);
    let snapshot = mesh(&e, id)?;
    let skin = snapshot.skin.as_deref().context("Mesh weighted skin")?;
    assert_eq!(skin.joints, [[1, 2, 3, 4], [42, 0, 0, 0]]);
    assert!((skin.weights[0].iter().sum::<f32>() - 1.).abs() < 1e-6);
    assert_eq!(&skin.packed_weights[..3], &[3, 8, 9]);
    for (row, nv, nw) in [([5, 1], 1, 6), ([5, 1], 2, 5), ([6, 0], 2, 6)] {
        vm.write_native(counts, &row)?;
        write(&mut vm, nv, nw)?;
        assert_eq!(mesh(&e, id)?.revision, snapshot.revision);
    }
    vm.write_native(counts, &[5, 1])?;
    for row in [[0., 0., 0., 0., 0., 1.], [0.25, 0.5, 0.125, 0.0625, 0.0625, 1.]] {
        vm.write_native(records, &source(row))?;
        write(&mut vm, 2, 6)?;
        assert_eq!(mesh(&e, id)?.revision, snapshot.revision);
    }
    assert_eq!(read(&mut vm, "GetAllBoneWeights", 6, 8)?, expected);
    vm.write_native(counts, &[1, 1])?;
    vm.write_native(records, &source([1., 1., 0., 0., 0., 0.]))?;
    write(&mut vm, 2, 2)?;
    assert!(mesh(&e, id)?.skin.as_ref().unwrap().packed_weights.is_empty());
    assert_eq!(read(&mut vm, "GetBonesPerVertex", 2, 1)?, [1, 1]);
    assert_eq!(read(&mut vm, "GetAllBoneWeights", 2, 8)?, &source([1.; 6])[..16]);
    assert_eq!(&skin.packed_weights[..3], &[3, 8, 9]);
    vm.release_domain_storage(records)?;
    vm.release_domain_storage(counts)?;
    Ok(())
}

#[test]
fn mesh_blend_sparse_rows_obey_squared_threshold_and_channel_flags() {
    let tiny = [2e-6, 2e-6, 2e-6];
    let strong = [8e-6, 8e-6, 0.];
    let sparse = sparse_frame(
        vec![tiny, strong, tiny, [0.; 3]],
        &[tiny, tiny, tiny, tiny],
        &[[0.; 3], tiny, strong, [0.; 3]],
    );
    assert_eq!(sparse.len(), 2);
    assert_eq!(sparse[0].index, 1);
    assert_eq!(sparse[0].position, strong);
    assert_eq!(sparse[0].normal, [0.; 3]);
    assert_eq!(sparse[0].tangent, tiny);
    assert_eq!(sparse[1].index, 2);
    assert_eq!(sparse[1].position, tiny);
    assert_eq!(sparse[1].tangent, strong);
}

#[test]
#[ignore = "requires original Unity Mono player assemblies"]
fn original_mesh_blend_frames_validate_all_outputs_before_mutation() -> anyhow::Result<()> {
    let (mut vm, e, asm) = super::super::index_topology_tests::framework()?;
    let ty = vm.find_type(asm, M)?;
    let obj = Value::Object(vm.new_object(&ty)?);
    let _root = vm.root(obj.as_object()?)?;
    let ctor = vm.find_method(asm, M, ".ctor", 0)?;
    vm.invoke(ctor, std::slice::from_ref(&obj))?;
    let id = e.world()?.id(&obj)?;
    let vector = vm.find_type(asm, "UnityEngine.Vector3")?;
    let array = vm.sz_array_type(&vector)?;
    let string = vm.builtin("System.String");
    let single = vm.builtin("System.Single");
    let add = vm.find_method_by_signature(&ty, "AddBlendShapeFrame", &[
        string, single,
        array.clone(), array.clone(), array,
    ])?;
    let get = vm.find_method(asm, M, "GetBlendShapeFrameVertices", 5)?;
    let set = vm.find_method(asm, M, "set_vertices", 1)?;
    let vectors = |vm: &mut Runtime, rows: &[Vec3]| -> R<Value> {
        let rows = rows.iter().map(|&v| e.layouts.new_vec3(vm, v)).collect::<R<_>>()?;
        Ok(Value::Object(vm.new_array(vector.clone(), rows)?))
    };
    let vertices = vectors(&mut vm, &[Vec3::ZERO, Vec3::X, Vec3::Y])?;
    vm.invoke(set, &[obj.clone(), vertices])?;
    let label = Value::Object(vm.string("笑顔")?);
    let _label = vm.root(label.as_object()?)?;
    let pos = vectors(&mut vm, &[Vec3::ZERO, Vec3::X, Vec3::ZERO])?;
    let _pos = vm.root(pos.as_object()?)?;
    let normal = vectors(&mut vm, &[Vec3::Z, Vec3::ZERO, Vec3::ZERO])?;
    let _normal = vm.root(normal.as_object()?)?;
    let tangent = vectors(&mut vm, &[Vec3::ZERO, Vec3::ZERO, Vec3::Y])?;
    let _tangent = vm.root(tangent.as_object()?)?;
    let append = |vm: &mut Runtime, key: &Value, w, n: &Value, t: &Value| {
        vm.invoke(add.clone(), &[obj.clone(), key.clone(), Value::F32(w),
            pos.clone(), n.clone(), t.clone()])
    };
    append(&mut vm, &label, 25., &Value::Null, &Value::Null)?;
    append(&mut vm, &label, 100., &normal, &tangent)?;
    let revision = super::super::mesh(&e, id)?.revision;
    let expect_argument = |error: crysirror_dotnet::clr::Error, message: &str| {
        let text = error.to_string();
        assert!(text.contains("ArgumentException") && text.contains(message), "{text}");
    };
    expect_argument(append(&mut vm, &label, 100., &normal, &tangent).unwrap_err(), "greater than previous");
    let short = vectors(&mut vm, &[Vec3::X; 2])?;
    let _short = vm.root(short.as_object()?)?;
    expect_argument(append(&mut vm, &label, 120., &short, &Value::Null).unwrap_err(), "input arrays size");
    assert_eq!(super::super::mesh(&e, id)?.revision, revision);

    let sentinel = [Vec3::splat(7.); 3];
    let p = vectors(&mut vm, &sentinel)?;
    let _p = vm.root(p.as_object()?)?;
    let n = vectors(&mut vm, &sentinel)?;
    let _n = vm.root(n.as_object()?)?;
    let t = vectors(&mut vm, &sentinel)?;
    let _t = vm.root(t.as_object()?)?;
    let read = |vm: &mut Runtime, shape, frame, dest: &Value| {
        vm.invoke(get.clone(), &[obj.clone(), Value::I32(shape), Value::I32(frame),
            p.clone(), n.clone(), dest.clone()])
    };
    let long = vectors(&mut vm, &[Vec3::X; 4])?;
    let _long = vm.root(long.as_object()?)?;
    for wrong in [&short, &long] {
        expect_argument(read(&mut vm, 0, 1, wrong).unwrap_err(), "output arrays size");
    }
    expect_argument(read(&mut vm, -1, 1, &t).unwrap_err(), "shape index out of range");
    expect_argument(read(&mut vm, 0, 2, &t).unwrap_err(), "frame index out of range");
    let data = |vm: &mut Runtime, value: &Value| -> R<Vec<Vec3>> {
        vm.array_values(value)?.iter().map(|v| e.layouts.vec3(vm, v)).collect()
    };
    assert_eq!(data(&mut vm, &p)?, sentinel);
    assert_eq!(data(&mut vm, &n)?, sentinel);
    read(&mut vm, 0, 1, &t)?;
    assert_eq!(data(&mut vm, &p)?, [Vec3::ZERO, Vec3::X, Vec3::ZERO]);
    assert_eq!(data(&mut vm, &n)?, [Vec3::Z, Vec3::ZERO, Vec3::ZERO]);
    assert_eq!(data(&mut vm, &t)?, [Vec3::ZERO, Vec3::ZERO, Vec3::Y]);
    read(&mut vm, 0, 0, &t)?;
    assert_eq!(data(&mut vm, &n)?, [Vec3::ZERO; 3]);
    assert_eq!(data(&mut vm, &t)?, [Vec3::ZERO; 3]);
    let second = Value::Object(vm.string("other")?);
    append(&mut vm, &second, 1., &normal, &tangent)?;
    expect_argument(append(&mut vm, &label, 200., &normal, &tangent).unwrap_err(), "already exists");
    let clear = vm.find_method(asm, M, "ClearBlendShapes", 0)?;
    vm.invoke(clear, std::slice::from_ref(&obj))?;
    let count = vm.find_method(asm, M, "get_blendShapeCount", 0)?;
    assert_eq!(vm.invoke(count, &[obj])?, Some(Value::I32(0)));
    Ok(())
}
