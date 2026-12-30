// SPDX-License-Identifier: MPL-2.0
//! Scene handles and stream handles have independent lifetimes. Transform
//! ids are resolved at bind time. Component lookups can be prewarmed by
//! ResolveAll... or performed lazily at the first property access.
use super::*;
use crate::native::bind::{matches_static_icall, props::mono6::component_receiver};
use crysirror_dotnet::clr::{metadata::TypeSig, runtime::MethodKey};

pub(super) fn resolve(
    e: &Engine,
    vm: &mut Runtime,
    animator: i32,
    scene: bool,
    only: Option<usize>,
) -> R<()> {
    // Do not call into the world or the CLR while holding a job table lock.
    let Some((base, props)) = with(e, |s| {
        let b = s.animators.get(&animator)?;
        let base = b.base(scene);
        let list = if scene { &b.scene_props } else { &b.props };
        match only {
            Some(i) => Some((i, vec![b.property(scene, i)?.clone()])),
            None => Some((base, list.clone())),
        }
    })?
    else {
        return Ok(());
    };
    for (slot, prop) in props.iter().enumerate() {
        if prop.class == -1 {
            continue;
        }
        let resolved = if e.world()?.go(prop.go).is_ok() {
            component(e, vm, prop)?.map(|(id, _)| id)
        } else {
            None
        };
        with(e, |s| {
            let Some(b) = s.animators.get_mut(&animator) else {
                return;
            };
            let Some(i) = (base + slot).checked_sub(b.base(scene)) else {
                return;
            };
            let list = if scene {
                &mut b.scene_props
            } else {
                &mut b.props
            };
            if let Some(p) = list.get_mut(i) {
                p.resolved = resolved;
            }
        })?;
    }
    Ok(())
}

pub(super) fn resolve_stream_handle(
    e: &Engine,
    vm: &mut Runtime,
    args: &[Value],
    transform: bool,
) -> R<()> {
    let sid = handle_stream(vm, args)?;
    let animator = stream(e, sid, |s| s.animator)?;
    let i = handle_index(vm, &args[0])?;
    if !transform {
        resolve(e, vm, animator, false, Some(i))?;
    }
    let (version, local, target) = bindings(e, animator, |b| {
        let target = if transform {
            b.transform(false, i)
        } else {
            b.property(false, i).and_then(|p| {
                if p.class == -1 {
                    Some(p.go)
                } else {
                    p.resolved
                }
            })
        };
        (b.version, i.checked_sub(b.stream_base), target)
    })?;
    let valid = match target {
        Some(id) => e.world()?.objects.contains_key(&id),
        None => false,
    };
    let index = local.filter(|_| valid).map_or(-1, |i| i as i32);
    let field = if transform {
        "skeletonIndex"
    } else {
        "valueArrayIndex"
    };
    put_fields(
        vm,
        &args[0],
        &[
            (field, Value::I32(index)),
            (
                "m_AnimatorBindingsVersion",
                Value::I32(if valid { version as i32 } else { 1 }),
            ),
        ],
    )
}

#[derive(Clone, Copy)]
enum Action {
    Resolve(bool),
    Unbind(bool),
    UnbindBoth,
}
impl Action {
    fn apply(self, e: &Engine, vm: &mut Runtime, animator: i32) -> R<()> {
        if let Self::Resolve(scene) = self {
            return resolve(e, vm, animator, scene, None);
        }
        with(e, |state| {
            if let Some(b) = state.animators.get_mut(&animator) {
                if matches!(self, Self::Unbind(true) | Self::UnbindBoth) {
                    b.unbind(true);
                }
                if matches!(self, Self::Unbind(false) | Self::UnbindBoth) {
                    b.unbind(false);
                }
            }
        })
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared, ty: &str) {
    for (method, action) in [
        ("InternalResolveAllStreamHandles", Action::Resolve(false)),
        ("InternalResolveAllSceneHandles", Action::Resolve(true)),
        ("InternalUnbindAllStreamHandles", Action::Unbind(false)),
        ("InternalUnbindAllSceneHandles", Action::Unbind(true)),
        ("InternalUnbindAllHandles", Action::UnbindBoth),
    ] {
        on(vm, e, ty, &[method], 1, true, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            action.apply(e, vm, id)?;
            Ok(None)
        });
        let Some(asm) = super::super::parameters::animator_module(vm, e) else {
            continue;
        };
        let injected = format!("{method}_Injected");
        let Ok(owner) = vm.find_type(asm, ty) else {
            continue;
        };
        let Ok(animator) = vm.find_type(asm, "UnityEngine.Animator") else {
            continue;
        };
        let Ok(m) = vm.find_method(asm, ty, &injected, 1) else {
            continue;
        };
        if !vm
            .assembly(asm)
            .and_then(|a| a.method(m.token))
            .is_ok_and(|m| {
                m.owner == owner.token && matches_static_icall(m, &[TypeSig::I], &TypeSig::Void)
            })
            || vm.has_any_binding(ty, &injected, 1, true)
        {
            continue;
        }
        let e = e.clone();
        vm.bind(
            MethodKey::new(ty, &injected, &["System.IntPtr"], true),
            move |vm, a| {
                let [ptr] = a else {
                    return Err(host("expected an Animator pointer"));
                };
                let wrapper = component_receiver(&e, vm, &animator, 95, ptr)?;
                let id = e.world()?.id(&wrapper)?;
                action.apply(&e, vm, id)?;
                Ok(None)
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn property(go: i32) -> PropBind {
        PropBind {
            resolved: None,
            go,
            class: 4,
            property: "m_LocalPosition.x".into(),
            script: None,
            reference: false,
        }
    }

    #[test]
    fn unbinding_one_family_never_retargets_a_stale_index() -> anyhow::Result<()> {
        let mut b = Bindings {
            version: 2,
            transforms: vec![11, 12],
            scene_transforms: vec![13],
            props: vec![property(14)],
            scene_props: vec![property(15), property(16)],
            ..Default::default()
        };
        b.defaults.insert(
            11,
            Trs {
                position: Vec3::X,
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
                mask: 0,
            },
        );
        b.unbind(true);
        assert_eq!(b.version, 2);
        assert_eq!(b.transform(false, 1), Some(12));
        assert_eq!(b.defaults[&11].position, Vec3::X);
        assert_eq!(b.property(false, 0).unwrap().go, 14);
        b.scene_props.push(property(17));
        b.scene_transforms.push(18);
        assert!(b.property(true, 0).is_none());
        assert_eq!(b.transform(true, 0), None);
        let (_, scene) = b.handle(true, 0)?;
        assert_eq!(b.transform(true, scene as usize), Some(18));
        b.unbind(false);
        assert!(b.defaults.is_empty());
        assert_eq!(b.version, 3);
        b.transforms.push(19);
        b.props.push(property(20));
        let (_, stream) = b.handle(false, 0)?;
        assert_eq!(b.transform(false, 1), None);
        assert!(b.property(false, 0).is_none());
        assert_eq!(b.property(false, stream as usize).unwrap().go, 20);
        assert_eq!(b.property(true, scene as usize).unwrap().go, 17);
        Ok(())
    }
    #[test]
    #[ignore = "requires original 2019.2–2023.2 desktop Mono assemblies"]
    fn original_animator_job_handles_across_unbind_and_destroy() -> anyhow::Result<()> {
        use crate::native::{bind, session};
        use std::{env, fs, path::PathBuf};

        let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
        let version = env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        for file in [
            "mscorlib",
            "netstandard",
            "Unity.Scripting",
            "UnityEngine.SharedInternalsModule",
            "UnityEngine.ManagedKernelModule",
            "UnityEngine.ScriptingModule",
            "UnityEngine.CoreModule",
        ] {
            let p = dir.join(format!("{file}.dll"));
            if p.is_file() {
                vm.load_assembly(&fs::read(p)?)?;
            }
        }
        let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.AnimationModule.dll"))?)?;
        let target = bind::x64_framework_target()?;
        let e = session::empty_engine_for_target(&version, [64, 64], Some(target));
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Handles", "Handles.unity", 0);
        e.world()?.active_scene = scene;
        let go = bind::core::create_game_object(&e, &mut vm, None, "root", false)?;
        let ty = vm.find_type(asm, "UnityEngine.Animator")?;
        let owner = bind::core::add_component(&e, &mut vm, go, &ty)?;
        let t = e.world()?.transform_of(go)?;
        e.world()?.write_local_position(t, Vec3::X)?;
        let args = {
            let w = e.world()?;
            [w.wrapper(owner)?, w.wrapper(t)?]
        };
        let owner_args = std::slice::from_ref(&args[0]);
        let ns = if vm
            .find_type(asm, "UnityEngine.Animations.AnimatorJobExtensions")
            .is_ok()
        {
            "UnityEngine.Animations"
        } else {
            "UnityEngine.Experimental.Animations"
        };
        let ext = format!("{ns}.AnimatorJobExtensions");
        let sid = new_stream(&e, owner, 0.016)?;
        let bind_handle = |vm: &mut Runtime, name: &str| -> anyhow::Result<Value> {
            Ok(vm
                .invoke_static(asm, &ext, name, &args)?
                .expect("handle value"))
        };
        let animated = bind_handle(&mut vm, "BindStreamTransform")?;
        let scene = bind_handle(&mut vm, "BindSceneTransform")?;
        assert_eq!(bound_transform(&e, &vm, sid, &animated, false)?, t);
        assert_eq!(bound_transform(&e, &vm, sid, &scene, true)?, t);
        assert_eq!(bindings(&e, owner, |b| b.defaults[&t].position)?, Vec3::X);
        for name in ["ResolveAllStreamHandles", "ResolveAllSceneHandles"] {
            vm.invoke_static(asm, &ext, name, owner_args)?;
        }
        // Pass the original module's PropertyStreamHandle images through
        // its actual bulk-call ABI. Only lane zero has a prior writer.
        let util = format!("{ns}.AnimationStreamHandleUtility");
        let mut handles = Vec::new();
        let handle_ty = vm.find_type(asm, &format!("{ns}.PropertyStreamHandle"))?;
        for name in ["left", "right"] {
            let key = e.string(&mut vm, name)?.unwrap();
            let h = vm
                .invoke_static(
                    asm,
                    &ext,
                    "BindCustomStreamProperty",
                    &[args[0].clone(), key, Value::I32(5)],
                )?
                .unwrap();
            let bytes = vm.native_value_image(&handle_ty, &h)?;
            assert_eq!(bytes.len(), 16);
            handles.extend_from_slice(&bytes);
        }
        let hp = vm.allocate_domain_storage(32, 16)?;
        let dp = vm.allocate_domain_storage(8, 4)?;
        vm.write_native(hp, &handles)?;
        let live_stream = stream_value(&e, &mut vm, sid)?;
        let st = vm.find_type(asm, &format!("{ns}.AnimationStream"))?;
        let receiver = Value::ByRef(crysirror_dotnet::clr::value::ManagedByRef::Boxed(
            vm.box_value(live_stream, &st)?.as_object()?,
        ));
        let mut batch = [
            receiver,
            Value::NativeInt(hp as isize),
            Value::NativeInt(dp as isize),
            Value::I32(1),
            Value::I32(0),
        ];
        vm.write_native(dp, &7f32.to_le_bytes())?;
        vm.invoke_static(asm, &util, "WriteStreamFloatsInternal", &batch)?;
        batch[3] = Value::I32(2);
        for (mask, expected) in [(1, 7f32), (0, 3f32)] {
            batch[4] = Value::I32(mask);
            vm.write_native(dp, &3f32.to_le_bytes())?;
            vm.write_native(dp + 4, &4f32.to_le_bytes())?;
            vm.invoke_static(asm, &util, "WriteStreamFloatsInternal", &batch)?;
            vm.write_native(dp, &[0; 8])?;
            vm.invoke_static(asm, &util, "ReadStreamFloatsInternal", &batch[..4])?;
            assert_eq!(vm.read_native(dp, 4)?, expected.to_le_bytes());
            assert_eq!(vm.read_native(dp + 4, 4)?, 4f32.to_le_bytes());
        }
        vm.release_domain_storage(hp)?;
        vm.release_domain_storage(dp)?;
        let split = vm
            .find_method(asm, &ext, "UnbindAllStreamHandles", 1)
            .is_ok();
        if split {
            vm.invoke_static(asm, &ext, "UnbindAllStreamHandles", owner_args)?;
            assert_eq!(bound_transform(&e, &vm, sid, &scene, true)?, t);
        } else {
            vm.invoke_static(asm, &ext, "UnbindAllHandles", owner_args)?;
            assert!(bound_transform(&e, &vm, sid, &scene, true).is_err());
        }
        assert!(bound_transform(&e, &vm, sid, &animated, false).is_err());
        assert!(bindings(&e, owner, |b| b.defaults.is_empty())?);
        e.world()?.write_local_position(t, Vec3::Z)?;
        let next = bind_handle(&mut vm, "BindStreamTransform")?;
        assert_eq!(bindings(&e, owner, |b| b.defaults[&t].position)?, Vec3::Z);
        assert!(bound_transform(&e, &vm, sid, &animated, false).is_err());
        if split {
            vm.invoke_static(asm, &ext, "UnbindAllSceneHandles", owner_args)?;
            assert!(bound_transform(&e, &vm, sid, &scene, true).is_err());
        }
        assert_eq!(bound_transform(&e, &vm, sid, &next, false)?, t);
        collect_destroyed(&e)?;
        assert!(stream(&e, sid, |_| ()).is_ok());
        crate::native::lifecycle::destroy_now(&e, &mut vm, owner)?;
        collect_destroyed(&e)?;
        assert!(stream(&e, sid, |_| ()).is_err());
        assert!(with(&e, |s| s.animators.is_empty())?);
        Ok(())
    }
}
