// SPDX-License-Identifier: MPL-2.0
use super::super::{candidates, legacy_candidates, particle_candidates};
use crate::managed::Value;
use crate::native::{
    bind::{self, particles::legacy, props},
    loader::ASSET_SCENE,
    session,
    world::{Component, Kind},
};
use crate::particles::{PARTICLE_SYSTEM, PARTICLE_SYSTEM_RENDERER};
use anyhow::Result;
use crysirror_dotnet::clr::Runtime;

#[test]
#[ignore = "requires UNITY_MODULES_2019 with mscorlib and UnityEngine.CoreModule"]
fn installed_candidate_order_keeps_live_filters_and_registration_order() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var("UNITY_MODULES_2019")?);
    let mut vm = Runtime::with_game_config(Default::default());
    vm.load_assembly(&std::fs::read(dir.join("mscorlib.dll"))?)?;
    let core = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine("2019.4.9f1", [320, 180]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Order", "Order.unity", 0);
    e.world()?.active_scene = scene;
    let parent = bind::core::create_game_object(&e, &mut vm, None, "Parent", false)?;
    let child = bind::core::create_game_object(&e, &mut vm, None, "Child", false)?;
    let peer = bind::core::create_game_object(&e, &mut vm, None, "Peer", false)?;
    let tr = e.world()?.transform_of(child)?;
    let root = e.world()?.transform_of(parent)?;
    e.world()?.set_parent(tr, Some(root), false)?;

    // Register native class tags with CoreModule Component wrappers. This
    // exercises World insertion even for historical classes absent in 2019.
    let ty = vm.find_type(core, "UnityEngine.Component")?;
    let attach = |vm: &mut Runtime, go, class, positive| -> Result<i32> {
        let wrapper = vm.new_object(&ty)?;
        let mut w = e.world()?;
        let id = w.allocate_id(positive);
        let component = Component {
            go,
            enabled: true,
            fields: Default::default(),
            file: None,
        };
        w.insert(
            vm,
            id,
            wrapper,
            class,
            ty.clone(),
            "Candidate".into(),
            Kind::Component(component),
        )?;
        w.go_mut(go)?.components.push(id);
        Ok(id)
    };
    let flag = |id, name: &str, value| {
        props::update_fields(&e, id, |fields| {
            props::set_field(fields, name, Value::Bool(value))
        })
    };
    let skin_ty = vm.find_type(core, "UnityEngine.SkinnedMeshRenderer")?;
    let mesh_ty = vm.find_type(core, "UnityEngine.MeshRenderer")?;
    let skin = bind::core::add_component(&e, &mut vm, child, &skin_ty)?;
    let mesh_emitter = attach(&mut vm, child, legacy::MESH_EMITTER, true)?;
    let first = attach(&mut vm, child, PARTICLE_SYSTEM, false)?;
    let mesh = bind::core::add_component(&e, &mut vm, peer, &mesh_ty)?;
    let peer_renderer = attach(&mut vm, peer, PARTICLE_SYSTEM_RENDERER, true)?;
    assert_eq!(candidates(&e)?, [(skin, 0), (mesh, 0)]);
    assert_eq!(legacy_candidates(&e)?, [(mesh_emitter, 0)]);
    assert!(particle_candidates(&e)?.is_empty());

    // Warm lists must pick up new classes and preserve registration order
    // across both signs of ID. Particle order follows systems, not renderers.
    let cloth = attach(&mut vm, child, 161, true)?;
    let ellipsoid = attach(&mut vm, peer, legacy::ELLIPSOID_EMITTER, false)?;
    let second = attach(&mut vm, peer, PARTICLE_SYSTEM, true)?;
    let child_renderer = attach(&mut vm, child, PARTICLE_SYSTEM_RENDERER, false)?;
    let all = |layer| -> Result<()> {
        assert_eq!(candidates(&e)?, [(skin, layer), (mesh, 0), (cloth, layer)]);
        assert_eq!(
            legacy_candidates(&e)?,
            [(mesh_emitter, layer), (ellipsoid, 0)]
        );
        assert_eq!(
            particle_candidates(&e)?,
            [(first, child_renderer, layer), (second, peer_renderer, 0)]
        );
        Ok(())
    };
    let only_peer = || -> Result<()> {
        assert_eq!(candidates(&e)?, [(mesh, 0)]);
        assert_eq!(legacy_candidates(&e)?, [(ellipsoid, 0)]);
        assert_eq!(particle_candidates(&e)?, [(second, peer_renderer, 0)]);
        Ok(())
    };
    all(0)?;
    e.world()?.go_mut(child)?.layer = 31;
    all(31)?;
    flag(mesh, "m_Enabled", false)?;
    flag(skin, "m_ForceRenderingOff", true)?;
    flag(peer_renderer, "m_Enabled", false)?;
    flag(child_renderer, "m_ForceRenderingOff", true)?;
    assert_eq!(candidates(&e)?, [(cloth, 31)]);
    assert!(particle_candidates(&e)?.is_empty());
    flag(mesh, "m_Enabled", true)?;
    flag(skin, "m_ForceRenderingOff", false)?;
    flag(peer_renderer, "m_Enabled", true)?;
    flag(child_renderer, "m_ForceRenderingOff", false)?;
    all(31)?;

    e.world()?.go_mut(parent)?.active_self = false;
    only_peer()?;
    e.world()?.set_parent(tr, None, false)?;
    all(31)?;
    e.world()?.set_parent(tr, Some(root), false)?;
    only_peer()?;
    e.world()?.go_mut(parent)?.active_self = true;
    all(31)?;
    e.world()?.set_scene_recursive(parent, ASSET_SCENE)?;
    only_peer()?;
    e.world()?.set_scene_recursive(parent, scene)?;
    all(31)?;

    for id in [skin, mesh_emitter, child_renderer, first] {
        let mut w = e.world()?;
        w.go_mut(child)?.components.retain(|&c| c != id);
        assert!(w.forget(&mut vm, id)?.is_some());
        drop(w);
        if id == child_renderer {
            assert_eq!(particle_candidates(&e)?, [(second, peer_renderer, 0)]);
        }
    }
    assert_eq!(candidates(&e)?, [(mesh, 0), (cloth, 31)]);
    assert_eq!(legacy_candidates(&e)?, [(ellipsoid, 0)]);
    assert_eq!(particle_candidates(&e)?, [(second, peer_renderer, 0)]);
    let third = attach(&mut vm, child, PARTICLE_SYSTEM, false)?;
    let new_renderer = attach(&mut vm, child, PARTICLE_SYSTEM_RENDERER, true)?;
    assert_eq!(
        particle_candidates(&e)?,
        [(second, peer_renderer, 0), (third, new_renderer, 31)]
    );
    Ok(())
}
