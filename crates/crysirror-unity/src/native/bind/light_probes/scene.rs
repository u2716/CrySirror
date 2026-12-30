// SPDX-License-Identifier: MPL-2.0
//! Scene-local LightProbes. Shared access follows the current scene PPtr.
//! Instantiated access publishes an editable copy in just that scene.
use super::{Engine, LP, R, Runtime, Shared, Value, auto, host, on, props};
use crate::native::{
    bind::{matches_static_icall, material, scenes::handle},
    lifecycle,
    world::Kind,
};
use crysirror_dotnet::clr::{metadata::TypeSig, runtime::MethodKey};

const SCENE: &str = "UnityEngine.SceneManagement.Scene";
const CLASS: i32 = 258;

fn asset(e: &Engine, vm: &mut Runtime, scene: i32, instantiate: bool) -> R<Option<i32>> {
    if !e.world()?.scene(scene).is_some_and(|s| s.loaded) {
        return Ok(None);
    }
    resolve(e, vm, scene, instantiate)
}

pub(super) fn resolve(
    e: &Engine,
    vm: &mut Runtime,
    scene: i32,
    instantiate: bool,
) -> R<Option<i32>> {
    let (ptr, file, owned) = auto::scene_probe(e, scene)?;
    let Some(ptr) = ptr.filter(|p| !p.is_null()) else {
        return Ok(None);
    };
    if ptr.file_id == props::INSTANCE_FILE {
        i32::try_from(ptr.path_id).map_err(|_| host("probe instance ID out of range"))?;
    }
    let value = props::resolve_pointer(e, vm, file, Some(ptr))?;
    let (ty, name, fields) = {
        let world = e.world()?;
        let Some(id) = world.try_id(&value) else {
            return Ok(None);
        };
        let object = world.obj(id)?;
        let Kind::Asset(source) = &object.kind else {
            return Err(host("expected a light probe asset"));
        };
        if object.class != CLASS {
            return Err(host("LightmapSettings references a non-probe asset"));
        }
        if !instantiate || owned {
            return Ok(Some(id));
        }
        let fields = source
            .fields
            .clone()
            .ok_or_else(|| host("light probe asset has no fields"))?;
        (object.ty.clone(), object.name.clone(), fields)
    };
    // A runtime copy has no source CAB identity. Its lifetime is independent
    // of the serialized asset and its subsequent coefficient edits.
    let wrapper = vm.new_object(&ty)?;
    let id = material::new_asset(e, vm, wrapper, CLASS, &name, fields)?;
    if let Err(err) = auto::publish_scene_probe(e, scene, ptr, id) {
        lifecycle::destroy_now(e, vm, id)?;
        return Err(err);
    }
    Ok(Some(id))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Ok(owner) = e.managed_type(vm, LP) else {
        return;
    };
    let asm = owner.assembly;
    let Ok(scene_type) = vm.find_type(asm, SCENE) else {
        return;
    };
    for (name, clone) in [
        ("GetSharedLightProbesForScene", false),
        ("GetInstantiatedLightProbesForScene", true),
    ] {
        let scene = scene_type.clone();
        on(vm, e, LP, &[name], 1, true, move |e, vm, args| {
            let handle = handle::scene_id(vm, &scene, &args[0])?;
            let id = asset(e, vm, handle, clone)?;
            Ok(Some(e.world()?.wrapper_opt(id)))
        });
        // The original wrapper calls UnmarshalUnityObject<LightProbes>
        // on a borrowed GCHandle. A world instance ID is not a GCHandle.
        let native = format!("{name}_Injected");
        let params = [TypeSig::ByRef(Box::new(TypeSig::ValueType(
            scene_type.token,
        )))];
        if props::mono6::conflicting_core_target(vm, e)
            || !vm
                .find_method(asm, LP, &native, 1)
                .and_then(|m| vm.assembly(asm)?.method(m.token))
                .is_ok_and(|m| {
                    m.owner == owner.token && matches_static_icall(m, &params, &TypeSig::I)
                })
        {
            continue;
        }
        let key = MethodKey::new(LP, &native, &["UnityEngine.SceneManagement.Scene&"], true);
        if vm.has_exact_binding(&key) {
            continue;
        }
        let scene = scene_type.clone();
        let engine = e.clone();
        vm.bind(key, move |vm, args| {
            let [arg @ Value::ByRef(_)] = args else {
                return Err(host("expected Scene& for light probes"));
            };
            let handle = handle::scene_id(vm, &scene, arg)?;
            let result = match asset(&engine, vm, handle, clone)? {
                Some(id) => engine.world()?.marshal_handle(vm, id)?,
                None => 0,
            };
            Ok(Some(Value::NativeInt(result)))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PPtr,
        managed::{Fields, Value as Field},
        native::session::empty_engine,
    };
    use crysirror_dotnet::clr::value::ManagedByRef;

    const SETTINGS: &str = "UnityEngine.LightmapSettings";
    fn ptr(id: i32) -> PPtr {
        PPtr {
            file_id: props::INSTANCE_FILE,
            path_id: id.into(),
        }
    }

    fn assign(e: &Engine, scene: i32, id: i32) -> R<()> {
        e.world()?.active_scene = scene;
        auto::store(e, SETTINGS, None, "m_LightProbes", Field::PPtr(ptr(id)))
    }

    #[test]
    fn publishing_checks_the_previous_pointer_and_retirement_waits_for_the_last_scene()
    -> anyhow::Result<()> {
        let e = empty_engine("", [32, 32]);
        let a = e.world()?.new_scene("A", "", 0);
        let b = e.world()?.new_scene("B", "", 1);
        assign(&e, a, 11)?;
        assign(&e, b, 22)?;
        assert!(auto::publish_scene_probe(&e, a, ptr(22), 33).is_err());
        assert_eq!(auto::scene_probe(&e, a)?, (Some(ptr(11)), None, false));
        auto::publish_scene_probe(&e, a, ptr(11), 33)?;
        assert_eq!(e.world()?.active_scene, b);
        assert_eq!(auto::scene_probe(&e, b)?, (Some(ptr(22)), None, false));
        assert_eq!(auto::scene_probe(&e, a)?, (Some(ptr(33)), None, true));
        assign(&e, b, 33)?;
        assert_eq!(auto::scene_probe(&e, b)?, (Some(ptr(33)), None, false));
        auto::release_scene(&e, a)?;
        assert!(e.schedule()?.destroy.is_empty());
        auto::release_scene(&e, b)?;
        auto::release_scene(&e, b)?;
        let due = e.schedule()?.destroy.clone();
        assert_eq!(due, vec![(33, e.clock()?.time)]);
        Ok(())
    }

    #[test]
    #[ignore = "requires the original CoreModule with GetInstantiatedLightProbesForScene"]
    fn installed_nonactive_scene_instantiates_once_and_does_not_mutate_shared_coefficients()
    -> anyhow::Result<()> {
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let mut vm = Runtime::with_game_config(Default::default());
        let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        let e = empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
        install(&mut vm, &e);
        let a = e.world()?.new_scene("A", "", 0);
        let b = e.world()?.new_scene("B", "", 1);
        let wrapper = vm.new_object(&vm.find_type(asm, LP)?)?;
        let row = |x| Field::Array(vec![Field::Floats(vec![x; 27])]);
        let fields = Fields(vec![("m_BakedCoefficients".into(), row(1.))]);
        let original = material::new_asset(&e, &mut vm, wrapper, CLASS, "Probes", fields)?;
        for scene in [a, b] {
            e.world()?.scene_mut(scene).unwrap().loaded = true;
            assign(&e, scene, original)?;
        }
        let ty = vm.find_type(asm, SCENE)?;
        let scene = handle::scene_value(&vm, ty.clone(), a)?;
        let array = vm.new_array(ty, vec![scene])?;
        let _root = vm.root(array)?;
        let arg = Value::ByRef(ManagedByRef::ArrayElement { array, index: 0 });
        let get = vm.find_method(asm, LP, "GetSharedLightProbesForScene_Injected", 1)?;
        let make = vm.find_method(asm, LP, "GetInstantiatedLightProbesForScene_Injected", 1)?;
        let run = |vm: &mut Runtime, m| -> R<isize> {
            vm.invoke(m, std::slice::from_ref(&arg))?
                .unwrap()
                .as_native_int()
        };
        let shared = run(&mut vm, get.clone())?;
        assert!(vm.gc_handle_targets(shared, wrapper));
        let new = run(&mut vm, make.clone())?;
        assert_ne!(new, shared);
        assert_eq!(run(&mut vm, make)?, new);
        assert_eq!(run(&mut vm, get)?, new);
        assert_eq!(e.world()?.active_scene, b);
        let id = asset(&e, &mut vm, a, false)?.unwrap();
        assert_eq!(asset(&e, &mut vm, b, false)?, Some(original));
        props::update_fields(&e, id, |f| {
            props::set_field(f, "m_BakedCoefficients", row(2.))
        })?;
        assert_eq!(super::super::probes(&e, id)?.coefficients, vec![[2.; 27]]);
        assert_eq!(
            super::super::probes(&e, original)?.coefficients,
            vec![[1.; 27]]
        );
        assign(&e, b, id)?;
        auto::release_scene(&e, a)?;
        lifecycle::run_destroys(&e, &mut vm)?;
        assert_eq!(asset(&e, &mut vm, b, false)?, Some(id));
        auto::release_scene(&e, b)?;
        lifecycle::run_destroys(&e, &mut vm)?;
        assert!(e.world()?.obj(id).is_err());
        assert!(vm.gc_handle_targets(shared, wrapper));
        Ok(())
    }
}
