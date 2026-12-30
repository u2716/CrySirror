// SPDX-License-Identifier: MPL-2.0
//! Collider.GetGeometry<T> uses a tagged union. Collider owns the getter
//! when the tag is separate. The extension layout includes it in T.
use super::*;
use crate::native::{bind::matches_static_icall, world::Kind};
use crysirror_dotnet::clr::TypeHandle;

const HOLDER: &str = "UnityEngine.LowLevelPhysics.GeometryHolder";
const EXT: &str = "UnityEngine.LowLevelPhysics.PhysXGeometryHolderExtension";

fn holder_size(vm: &mut Runtime, ty: &TypeHandle, extension: bool) -> R<usize> {
    let fields = vm.instance_fields(ty)?;
    let len = vm
        .unmanaged_size(ty)?
        .ok_or_else(|| host("non-blittable GeometryHolder"))?;
    let module = vm.assembly(ty.assembly)?;
    let field = |i: usize| module.field(fields[i].token);
    let layout = if extension {
        len == 48
            && fields.len() == 1
            && field(0)?.name == "m_Data"
            && matches!(field(0)?.ty, TypeSig::ValueType(_))
            && vm.field_native_offset(&fields[0])? == Some(0)
    } else {
        fields.len() == 5
            && field(0)?.name == "m_Type"
            && field(0)?.ty
                == TypeSig::ValueType(
                    vm.find_type(ty.assembly, "UnityEngine.LowLevelPhysics.GeometryType")?
                        .token,
                )
            && field(1)?.name == "m_DataStart"
            && field(1)?.ty == TypeSig::U4
            && field(2)?.ty == TypeSig::I
            && field(3)?.ty == TypeSig::I
            && field(4)?.name == "m_Blob"
            && matches!(field(4)?.ty, TypeSig::ValueType(_))
            && vm.field_native_offset(&fields[0])? == Some(0)
            && vm.field_native_offset(&fields[1])? == Some(4)
            && vm.field_native_offset(&fields[2])? == Some(8)
            && matches!(len, 40 | 48)
            && vm.field_native_offset(&fields[4])? == Some(len - 24)
    };
    layout
        .then_some(len)
        .ok_or_else(|| host("unsupported GeometryHolder layout"))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Ok(ty) = e.managed_type(vm, HOLDER) else {
        return;
    };
    let (owner, name, arity, is_static) = if vm
        .find_method(ty.assembly, EXT, "GetGeometryHolder", 1)
        .is_ok()
    {
        (EXT, "GetGeometryHolder", 1, true)
    } else {
        (COL, "get_GeometryHolder", 0, false)
    };
    let injected = format!("{name}_Injected");
    let args = [
        TypeSig::I,
        TypeSig::ByRef(Box::new(TypeSig::ValueType(ty.token))),
    ];
    if !vm
        .find_method(ty.assembly, owner, &injected, args.len())
        .and_then(|h| vm.assembly(ty.assembly)?.method(h.token))
        .is_ok_and(|m| matches_static_icall(m, &args, &TypeSig::Void))
    {
        return;
    }
    #[cfg(test)]
    super::super::inventory::accessor(
        vm,
        ty.assembly,
        owner,
        &injected,
        2,
        true,
        "primitive-geometry",
    );
    on(vm, e, owner, &[name], arity, is_static, move |e, vm, a| {
        let shape = {
            let w = e.world()?;
            let id = w.id(&a[0])?;
            let obj = w.obj(id)?;
            let Kind::Component(c) = &obj.kind else {
                return Err(host("Collider expected"));
            };
            if !c.fields.bool("m_Enabled").unwrap_or(c.enabled) || !w.active_in_hierarchy(c.go) {
                None
            } else if matches!(obj.class, 65 | 135 | 136 | 143) {
                let tr = w.transform_of(c.go)?;
                Some(
                    geometry::primitive_desc(
                        obj.class,
                        &c.fields,
                        w.world_matrix(tr)?,
                        w.world_rotation(tr)?,
                    )?
                    .0,
                )
            } else {
                return Err(host(format!(
                    "GeometryHolder: unsupported collider class {}",
                    obj.class
                )));
            }
        };
        let len = holder_size(vm, &ty, is_static)?;
        let mut bytes = vec![0u8; len];
        let (tag, data) = match shape {
            None => (-1i32, Vec3::ZERO),
            Some(Shape::Cuboid { half_extents }) => (3, half_extents),
            Some(Shape::Ball { radius }) => (0, Vec3::new(radius, 0., 0.)),
            Some(Shape::Capsule {
                radius,
                half_height,
            }) => (2, Vec3::new(radius, half_height, 0.)),
            _ => return Err(host("unsupported GeometryHolder shape")),
        };
        bytes[..4].copy_from_slice(&tag.to_le_bytes());
        for (word, n) in bytes[4..16].chunks_exact_mut(4).zip(data.to_array()) {
            word.copy_from_slice(&n.to_le_bytes());
        }
        Ok(Some(vm.native_value_from_image(&ty, &bytes).map_err(
            |err| host(format!("GeometryHolder decode ({len} bytes): {err}")),
        )?))
    });
}

#[test]
#[ignore = "original Mono PhysicsModule with Collider.GetGeometry"]
fn original_collider_geometry() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use anyhow::Context;
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for lib in [
        "Unity.Scripting",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.ScriptingModule",
        "UnityEngine.ManagedKernelModule",
        "UnityEngine.CoreModule",
    ] {
        let path = dir.join(format!("{lib}.dll"));
        if path.exists() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let ph = vm.load_assembly(&fs::read(dir.join("UnityEngine.PhysicsModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version, [160, 90], Some(24));
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Colliders", "colliders.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "actor", false)?;
    let tr = e.world()?.transform_of(go)?;
    e.world()?.tr_mut(tr)?.scale = Vec3::new(2., 4., 1.);
    let modern = vm.find_method(ph, EXT, "GetGeometryHolder", 1).is_ok();
    let getter = if modern {
        vm.find_method(ph, EXT, "GetGeometryHolder", 1)?
    } else {
        vm.find_method(ph, COL, "get_GeometryHolder", 0)?
    };
    let holder = vm.find_type(ph, HOLDER)?;
    for (name, tag, values) in [
        ("Box", 3i32, &[1f32, 2., 0.5][..]),
        ("Sphere", 0, &[2.][..]),
        ("Capsule", 2, &[1., 3.][..]),
    ] {
        let ty = vm.find_type(ph, &format!("UnityEngine.{name}Collider"))?;
        let id = bind::core::add_component(&e, &mut vm, go, &ty)
            .with_context(|| format!("attaching {name}"))?;
        let object = e.world()?.wrapper(id)?;
        let raw = vm
            .invoke(getter.clone(), std::slice::from_ref(&object))?
            .unwrap();
        let image = vm
            .native_value_image(&holder, &raw)
            .context("reading tagged geometry bytes")?;
        assert_eq!(&image[..4], &tag.to_le_bytes());
        let data: Vec<u8> = values.iter().flat_map(|n| n.to_le_bytes()).collect();
        assert_eq!(&image[4..4 + data.len()], data.as_slice(), "{name}");
        let mut get = vm.find_method(ph, COL, "GetGeometry", 0)?;
        let gt = vm.find_type(ph, &format!("UnityEngine.LowLevelPhysics.{name}Geometry"))?;
        get.method_args = vec![gt.clone()].into();
        let value = vm
            .invoke(get.clone(), std::slice::from_ref(&object))
            .with_context(|| format!("GetGeometry<{name}>"))?
            .unwrap();
        let bytes = vm
            .native_value_image(&gt, &value)
            .with_context(|| format!("reading GetGeometry<{name}> return {value:?}"))?;
        let start = if modern { 4 } else { 0 };
        assert_eq!(&bytes[start..start + data.len()], data.as_slice(), "{name}");
        let set = vm.find_method(ph, COL, "set_enabled", 1)?;
        vm.invoke(set, &[object.clone(), Value::I32(0)])
            .context("disabling shape")?;
        let raw = vm
            .invoke(getter.clone(), std::slice::from_ref(&object))?
            .unwrap();
        assert_eq!(
            &vm.native_value_image(&holder, &raw)?[..4],
            &(-1i32).to_le_bytes()
        );
        let err = vm.invoke(get, &[object]).unwrap_err().to_string();
        assert!(err.contains("InvalidOperationException"), "{err}");
    }
    Ok(())
}
