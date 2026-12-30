// SPDX-License-Identifier: MPL-2.0
//! Exercise original Mesh CIL on both sides of the injected receiver change.
use super::*;
use crate::native::{bind, session};
use anyhow::Context;
use std::{env, fs, path::PathBuf};

const MESH: &str = "UnityEngine.Mesh";

#[test]
fn mesh_typed_uv_dimensions_do_not_survive_geometry_replacement() -> anyhow::Result<()> {
    let e = session::empty_engine("6000.7.0f1", [320, 180]);
    let mut m = MeshData { positions: vec![Vec3::Y], ..Default::default() };
    m.uv[7].push(Vec4::ZERO);
    e.gfx()?.store_mesh(1, m.clone());
    buffers::record_channel(&e, 1, 11, 0, 4, 1)?;
    update(&e, 1, MeshData::recalculate_bounds)?;
    assert_eq!(modern_vertex_layout::reported(&e, 1)?.strides[0], 12 + 16);
    e.gfx()?.store_mesh(1, m);
    assert!(modern_vertex_layout::reported(&e, 1).is_err());
    Ok(())
}

#[test]
#[ignore = "requires original Unity Mono player assemblies with VertexAttribute and array SetUVs"]
fn original_mesh_typed_uv_widths_survive_upload_and_list_readback() -> anyhow::Result<()> {
    let (mut vm, e, asm) = framework()?;
    let owner = vm.find_type(asm, MESH)?;
    let obj = Value::Object(vm.new_object(&owner)?);
    let _root = vm.root(obj.as_object()?)?;
    let ctor = vm.find_method(asm, MESH, ".ctor", 0)?;
    vm.invoke(ctor, std::slice::from_ref(&obj))?;
    let id = e.world()?.id(&obj)?;
    let v3 = vm.find_type(asm, "UnityEngine.Vector3")?;
    let points = [Vec3::X, Vec3::Y].map(|v| e.layouts.new_vec3(&mut vm, v))
        .into_iter().collect::<R<Vec<_>>>()?;
    let vertices = Value::Object(vm.new_array(v3, points)?);
    let set_vertices = vm.find_method(asm, MESH, "set_vertices", 1)?;
    vm.invoke(set_vertices, &[obj.clone(), vertices])?;
    let int = vm.builtin("System.Int32");
    let scalar = |vm: &mut Runtime, name: &str, i: i32| -> anyhow::Result<i32> {
        let method = vm.find_method(asm, MESH, name, 1)?;
        Ok(vm.invoke(method, &[obj.clone(), Value::I32(i)])?.context("Mesh scalar")?.as_i32()?)
    };
    let color_ty = vm.find_type(asm, "UnityEngine.Color32")?;
    let pixel = vm.native_value_from_image(&color_ty, &[33, 127, 28, 49])?;
    let colors = Value::Object(vm.new_array(color_ty, vec![pixel; 2])?);
    let set_colors = vm.find_method(asm, MESH, "set_colors32", 1)?;
    vm.invoke(set_colors, &[obj.clone(), colors])?;
    for width in [4usize, 3, 2] {
        let name = format!("UnityEngine.Vector{width}");
        let element = vm.find_type(asm, &name)?;
        let array = vm.sz_array_type(&element)?;
        let setter = vm.find_method_by_signature(&owner, "SetUVs",
            &[int.clone(), array, int.clone(), int.clone()])?;
        let mut list_ty = vm.builtin("System.Collections.Generic.List`1");
        list_ty.generic_args = vec![element.clone()].into();
        let seed = vm.default_value(&element)?;
        let list = vm.new_list(&list_ty, vec![seed; 5])?;
        let _list = vm.root(list)?;
        let (back, _) = vm.list_backing(list)?;
        let getter = vm.find_method_by_signature(&owner, "GetUVs", &[int.clone(), list_ty])?;
        for channel in 0..8 {
            let expected = [[channel as f32, -7., 3.5, 6.], [0.5, 0.25, 0., 0.]];
            let rows = [[999.; 4]].into_iter().chain(expected)
                .map(|v| e.layouts.make(&mut vm, &name, &v[..width])).collect::<R<Vec<_>>>()?;
            let data = Value::Object(vm.new_array(element.clone(), rows)?);
            vm.invoke(setter.clone(), &[obj.clone(), Value::I32(channel), data, Value::I32(1), Value::I32(2)])?;
            vm.invoke(getter.clone(), &[obj.clone(), Value::I32(channel), Value::Object(list)])?;
            assert_eq!(vm.list_backing(list)?, (back, 2));
            let got = vm.array_values(&Value::Object(back))?;
            for (row, want) in got[..2].iter().zip(expected) {
                assert_eq!(e.layouts.read(&mut vm, &name, row)?, &want[..width]);
            }
            assert_eq!(scalar(&mut vm, "GetVertexAttributeDimension", channel + 4)?, width as i32);
            assert_eq!(scalar(&mut vm, "GetVertexAttributeFormat", channel + 4)?, 0);
        }
        assert_eq!(scalar(&mut vm, "GetVertexAttributeFormat", 3)?, 2);
        let image = buffers::vertex_image(&e, id)?;
        assert_eq!(image.stride, 16 + 8 * width * 4);
        assert_eq!(&image.bytes[12..16], &[33, 127, 28, 49]);
        let offset = 16 + 7 * width * 4;
        let uv = image.bytes[offset..offset + width * 4].chunks_exact(4)
            .map(|v| f32::from_le_bytes(v.try_into().unwrap())).collect::<Vec<_>>();
        assert_eq!(uv, &[7., -7., 3.5, 6.][..width]);
    }
    Ok(())
}

pub(super) fn framework() -> anyhow::Result<(Runtime, Shared, usize)> {
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let dir = PathBuf::from(env::var_os("UNITY_FRAMEWORK_DIR").context("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "mscorlib.dll",
        "netstandard.dll",
        "UnityEngine.ManagedKernelModule.dll",
        "UnityEngine.ScriptingModule.dll",
    ] {
        if dir.join(name).is_file() {
            vm.load_assembly(&fs::read(dir.join(name))?)?;
        }
    }
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version, [320, 180], Some(modern_mono::test_target()?));
    bind::install(&mut vm, &e);
    Ok((vm, e, asm))
}

#[test]
#[ignore = "requires original Unity Mono player assemblies"]
fn original_mesh_index_topologies_and_whole_triangle_replacement() -> anyhow::Result<()> {
    let (mut vm, e, asm) = framework()?;
    let version = &e.unity_version;
    let owner = vm.find_type(asm, MESH)?;
    let obj = Value::Object(vm.new_object(&owner)?);
    let _root = vm.root(obj.as_object()?)?;
    let ctor = vm.find_method(asm, MESH, ".ctor", 0)?;
    vm.invoke(ctor, std::slice::from_ref(&obj))?;
    let id = e.world()?.id(&obj)?;
    let vec3 = vm.find_type(asm, "UnityEngine.Vector3")?;
    let points = (0..8)
        .map(|i| e.layouts.new_vec3(&mut vm, Vec3::new(i as f32, (i & 1) as f32, 0.)))
        .collect::<R<Vec<_>>>()?;
    let vertices = Value::Object(vm.new_array(vec3, points)?);
    let set_vertices = vm.find_method(asm, MESH, "set_vertices", 1)?;
    vm.invoke(set_vertices, &[obj.clone(), vertices])?;
    let resize = vm.find_method(asm, MESH, "set_subMeshCount", 1)?;
    vm.invoke(resize, &[obj.clone(), Value::I32(2)])?;

    let int = vm.builtin("System.Int32");
    let boolean = vm.builtin("System.Boolean");
    let indices = vm.sz_array_type(&int)?;
    let topology = vm.find_type(asm, "UnityEngine.MeshTopology")?;
    let set = vm.find_method_by_signature(
        &owner, "SetIndices", &[indices, topology, int.clone(), boolean.clone(), int.clone()],
    )?;
    let get = vm.find_method_by_signature(&owner, "GetIndices", &[int.clone(), boolean.clone()])?;
    let triangles = vm.find_method_by_signature(&owner, "GetTriangles", &[int.clone(), boolean.clone()])?;
    let all = vm.find_method(asm, MESH, "get_triangles", 0)?;
    let replace = vm.find_method(asm, MESH, "set_triangles", 1)?;
    for method in [&set, &get, &all, &replace] {
        assert!(vm.assembly(asm)?.method(method.token)?.body.is_some());
    }
    let upload = |vm: &mut Runtime, sub, kind, base, data: &[i32]| {
        let values = data.iter().copied().map(Value::I32).collect();
        let input = Value::Object(vm.new_array(int.clone(), values)?);
        vm.invoke(set.clone(), &[
            obj.clone(), input, Value::I32(kind), Value::I32(sub), Value::I32(1), Value::I32(base),
        ])
    };
    let query = |vm: &mut Runtime, name: &str, sub| -> anyhow::Result<i32> {
        let method = vm.find_method(asm, MESH, name, 1)?;
        Ok(vm.invoke(method, &[obj.clone(), Value::I32(sub)])?.context("Mesh scalar")?.as_i32()?)
    };
    upload(&mut vm, 0, 0, 1, &[2, 0, 1])?;
    for (kind, raw) in [
        (2, &[3, 0, 1, 2][..]), // Quads
        (3, &[2, 1][..]),       // Lines
        (4, &[3, 2, 0][..]),    // LineStrip
        (5, &[1][..]),          // Points
        (0, &[2, 1, 0][..]),    // return to triangles
    ] {
        upload(&mut vm, 1, kind, 4, raw).with_context(|| format!("SetIndices topology {kind}"))?;
        assert_eq!(query(&mut vm, "GetTopology", 1)?, kind);
        assert_eq!(query(&mut vm, "GetIndexCount", 1)?, raw.len() as i32);
        assert_eq!(query(&mut vm, "GetIndexStart", 1)?, 3);
        assert_eq!(query(&mut vm, "GetBaseVertex", 1)?, 4);
        for apply in [0, 1] {
            let got = vm.invoke(get.clone(), &[obj.clone(), Value::I32(1), Value::I32(apply)])?
                .context("GetIndices")?;
            let expected = raw.iter().map(|i| Value::I32(*i + 4 * apply)).collect::<Vec<_>>();
            assert_eq!(vm.array_values(&got)?, expected, "{version} topology {kind}");
            let got = vm.invoke(triangles.clone(), &[obj.clone(), Value::I32(1), Value::I32(apply)])?
                .context("GetTriangles")?;
            let expected: &[i32] = match kind {
                0 => raw,
                2 => &[3, 0, 1, 3, 1, 2],
                _ => &[],
            };
            let expected = expected.iter().map(|i| Value::I32(*i + 4 * apply)).collect::<Vec<_>>();
            assert_eq!(vm.array_values(&got)?, expected, "{version} triangle conversion {kind}");
        }
        assert_eq!(mesh(&e, id)?.submeshes[0].indices, [2, 0, 1]);
    }
    if vm.has_any_binding(MESH, "SetIndicesImpl_Injected", 9, true)
        || vm.has_any_binding(MESH, "SetIndicesImpl_Injected", 10, true)
    {
        let revision = mesh(&e, id)?.revision;
        for (kind, data) in [(2, &[0, 1, 2][..]), (3, &[0][..]), (5, &[4][..])] {
            assert!(upload(&mut vm, 1, kind, 4, data).is_err());
            assert_eq!(mesh(&e, id)?.revision, revision);
        }
    }
    let actual = vm.invoke(all.clone(), std::slice::from_ref(&obj))?.context("mesh.triangles")?;
    assert_eq!(vm.array_values(&actual)?, [3, 1, 2, 6, 5, 4].map(Value::I32));

    let mut list_ty = vm.builtin("System.Collections.Generic.List`1");
    list_ty.generic_args = vec![int.clone()].into();
    let list = vm.new_list(&list_ty, vec![Value::I32(77); 12])?;
    let _list = vm.root(list)?;
    let fill = vm.find_method_by_signature(
        &owner, "GetTriangles", &[list_ty, int.clone(), boolean],
    )?;
    vm.invoke(fill.clone(), &[obj.clone(), Value::Object(list), Value::I32(1), Value::I32(1)])?;
    let (items, len) = vm.list_backing(list)?;
    assert_eq!(len, 3, "one triangle must resize the list to three indices");
    assert_eq!(&vm.array_values(&Value::Object(items))?[..len], &[6, 5, 4].map(Value::I32));

    upload(&mut vm, 1, 2, 4, &[3, 0, 1, 2, 1, 0, 3, 2])?;
    let both = vm.invoke(all.clone(), std::slice::from_ref(&obj))?.context("mesh.triangles with quads")?;
    assert_eq!(vm.array_values(&both)?, [3, 1, 2, 7, 4, 5, 7, 5, 6, 5, 4, 7, 5, 7, 6].map(Value::I32));
    // 2017.4 IL_0039 and 2018.2 IL_0038 size the List using the raw
    // GetIndexCount, unlike 2019.4 IL_003f's 3 * GetTrianglesCountImpl.
    // The native copy still writes the complete triangle stream into
    // the backing array (Win64 0x458c50 and 0x461889). Keep capacity >=12.
    let raw_count = vm.find_method(asm, MESH, "GetIndexCount", 1)?;
    let body = vm.assembly(asm)?.method(fill.token)?.body.as_ref().context("GetTriangles List CIL")?;
    let sizes_by_indices = body.code.windows(5)
        .any(|w| w[0] == 0x28 && w[1..] == raw_count.token.to_le_bytes());
    assert!(vm.array_values(&Value::Object(items))?.len() >= 12);
    vm.invoke(fill, &[obj.clone(), Value::Object(list), Value::I32(1), Value::I32(0)])?;
    let (items, len) = vm.list_backing(list)?;
    assert_eq!(len, if sizes_by_indices { 8 } else { 12 });
    assert_eq!(&vm.array_values(&Value::Object(items))?[..12],
        &[3, 0, 1, 3, 1, 2, 1, 0, 3, 1, 3, 2].map(Value::I32));

    let input = Value::Object(vm.new_array(int.clone(), [7, 6, 0].map(Value::I32).to_vec())?);
    vm.invoke(replace, &[obj.clone(), input])?;
    let count = vm.find_method(asm, MESH, "get_subMeshCount", 0)?;
    assert_eq!(vm.invoke(count, std::slice::from_ref(&obj))?, Some(Value::I32(1)));
    assert_eq!(query(&mut vm, "GetBaseVertex", 0)?, 0);
    let actual = vm.invoke(all, &[obj])?.context("replacement triangles")?;
    assert_eq!(vm.array_values(&actual)?, [7, 6, 0].map(Value::I32));
    Ok(())
}
