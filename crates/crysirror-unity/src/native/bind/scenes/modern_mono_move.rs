// SPDX-License-Identifier: MPL-2.0
//! Scene hierarchy transfers shared by the managed and pointer-based façades.
use super::handle::{SCENE, scene_id};
use super::{Engine, R, SceneAction, Shared};
use crate::native::{
    bind::{core::modern_gameobject_activation::game_object, props::mono6::matches_call},
    host,
    world::{Kind, World},
};
use crysirror_dotnet::clr::{
    Error, Runtime, TypeHandle, Value, metadata::TypeSig, runtime::MethodKey,
};
use std::collections::HashSet;

const OWNER: &str = "UnityEngine.SceneManagement.SceneManager";
const GAME: &str = "UnityEngine.GameObject";
const PUBLIC: &str = "MoveGameObjectToScene";
const IMPORT: &str = "MoveGameObjectToScene_Injected";
const PROFILES: [(&str, u128, u32, u32); 3] = [
    (
        "2023.2.22f1",
        0xc5c09f0e1d1bdf9f4c555dd4bccdd72c,
        10329,
        10377,
    ),
    (
        "6000.0.85f2",
        0x87c5c6478850618f431bae44afc2c449,
        10552,
        10600,
    ),
    (
        "6000.7.0f1",
        0x11e8b35fc869ae884484aa3113cf12a7,
        12113,
        12165,
    ),
];

fn argument(message: &'static str) -> Error {
    Error::Managed {
        type_name: "System.ArgumentException".into(),
        message: message.into(),
        stack_trace: vec![],
    }
}

pub(super) fn transfer(e: &Engine, go: i32, destination: i32) -> R<()> {
    let mut w = e.world()?;
    let queue = e
        .scene_requests
        .lock()
        .map_err(|_| host("scene requests"))?;
    let target = w
        .scene(destination)
        .ok_or_else(|| argument("Destination scene is not valid"))?;
    if target.retiring
        || queue
            .iter()
            .any(|r| matches!(r.action, SceneAction::Unload(id) if id == destination))
    {
        return Err(argument("Destination scene is being unloaded"));
    }
    if !target.loaded {
        // Expose no uncommitted ownership. A Scene with actual native
        // Loading state is distinct from our queued, not-yet-restored file.
        if queue
            .iter()
            .any(|r| matches!(r.action, SceneAction::Load { handle, .. } if handle == destination))
        {
            return Err(Error::Unsupported(
                "moving a root into a pending scene load".into(),
            ));
        }
        return Err(argument("Destination scene is not loaded"));
    }

    let source = w.go(go)?.scene;
    let transform = w.transform_of(go)?;
    if w.tr(transform)?.parent.is_some()
        || !w
            .roots_mut(source)
            .is_some_and(|xs| xs.iter().filter(|&&item| item == go).count() == 1)
    {
        return Err(argument("Gameobject is not a root in a scene"));
    }
    if source == destination {
        return Ok(());
    }
    transfer_roots(&mut w, source, destination, &[go], false)?;
    w.roots_mut(source)
        .expect("validated source")
        .retain(|&id| id != go);
    Ok(())
}

// Return the committed active-scene transition so the caller can notify
// managed subscribers after both locks and the source settings are released.
pub(super) fn merge(e: &Engine, source: i32, destination: i32) -> R<bool> {
    let mut w = e.world()?;
    let queue = e
        .scene_requests
        .lock()
        .map_err(|_| host("scene requests"))?;
    let valid = |id| {
        w.scene(id).is_some_and(|s| s.loaded && !s.retiring) && !super::queued_unload(&queue, id)
    };
    if source == destination || !valid(source) || !valid(destination) {
        return Err(argument("MergeScenes requires two different loaded scenes"));
    }
    let roots = w.roots(source);
    transfer_roots(&mut w, source, destination, &roots, true)?;
    w.scenes.retain(|s| s.handle != source);
    let activated = w.active_scene == source;
    if activated {
        w.active_scene = destination;
    }
    Ok(activated)
}

// Validate the entire forest before assigning the first destination. Keep
// hierarchy links, root order, managed wrappers and serialized sources.
fn transfer_roots(
    w: &mut World,
    source: i32,
    destination: i32,
    roots: &[i32],
    whole_scene: bool,
) -> R<()> {
    let mut pending = Vec::with_capacity(roots.len());
    for &go in roots.iter().rev() {
        pending.push((go, w.transform_of(go)?, None));
    }
    let mut checked = Vec::new();
    let mut visited = HashSet::new();
    while let Some((member, tr, parent)) = pending.pop() {
        let hierarchy = w.tr(tr)?;
        if !visited.insert(member)
            || w.transform_of(member)? != tr
            || w.go(member)?.scene != source
            || hierarchy.go != member
            || hierarchy.parent != parent
        {
            return Err(host("GameObject has inconsistent scene hierarchy"));
        }
        checked.push(member);
        for &child in hierarchy.children.iter().rev() {
            pending.push((w.tr(child)?.go, child, Some(tr)));
        }
    }
    if whole_scene {
        // Removing the handle must never strand a live GameObject that was
        // omitted from its source root list or a parent's child list.
        if w.objects.iter().any(|(id, object)| {
            matches!(&object.kind, Kind::GameObject(g) if g.scene == source && !visited.contains(id))
        }) {
            return Err(host("MergeScenes source contains unreachable GameObjects"));
        }
    } else if w.roots_mut(source).is_some_and(|list| {
        list.iter()
            .any(|id| visited.contains(id) && !roots.contains(id))
    }) {
        return Err(host("A moved descendant is also a source root"));
    }
    let target = w
        .scene(destination)
        .ok_or_else(|| argument("Destination scene is not valid"))?;
    for &go in &target.roots {
        let tr = w.tr(w.transform_of(go)?)?;
        if !visited.insert(go)
            || w.go(go)?.scene != destination
            || tr.go != go
            || tr.parent.is_some()
        {
            return Err(host("Destination scene has inconsistent root membership"));
        }
    }
    w.roots_mut(destination)
        .expect("validated destination")
        .try_reserve(roots.len())
        .map_err(|_| Error::ResourceLimit("moving scene roots".into()))?;
    for member in checked {
        w.place_game_object(member, destination)?;
    }
    w.roots_mut(destination)
        .expect("validated destination")
        .extend_from_slice(roots);
    Ok(())
}

fn original(vm: &Runtime, e: &Engine) -> Option<(TypeHandle, TypeHandle)> {
    let (_, mvid, public, imported) = *PROFILES.iter().find(|p| p.0 == e.unity_version)?;
    let data = e.bundles().ok()?.resource_file?;
    if e.files().ok()?.files.get(data)?.file.platform != 24 {
        return None;
    }
    let (module, assembly) = vm.assemblies().find(|(_, a)| {
        a.name == "UnityEngine.CoreModule" && u128::from_le_bytes(a.module_version_id) == mvid
    })?;
    let owner = vm.find_type(module, OWNER).ok()?;
    let game = vm.find_type(module, GAME).ok()?;
    let scene = vm.find_type(module, SCENE).ok()?;
    if [owner.assembly, game.assembly, scene.assembly] != [module; 3] {
        return None;
    }
    let public = assembly.method(0x0600_0000 | public).ok()?;
    let imported = assembly.method(0x0600_0000 | imported).ok()?;
    let mut last = vec![0x0f, 0x01, 0x28];
    last.extend(imported.token.to_le_bytes());
    last.push(0x2a);
    let sv = TypeSig::ValueType(scene.token);
    if [public.owner, imported.owner] != [owner.token; 2]
        || imported.name != IMPORT
        || imported.flags & 7 != 1
        || !matches_call(
            imported,
            &[TypeSig::I, TypeSig::ByRef(Box::new(sv.clone()))],
            &TypeSig::Void,
        )
        || public.name != PUBLIC
        || public.flags & 7 != 6
        || public.signature.has_this
        || public.signature.params != [TypeSig::Class(game.token), sv]
        || public.signature.return_type != TypeSig::Void
        || !public
            .body
            .as_ref()
            .is_some_and(|il| il.code.len() == 44 && il.code[36..] == last)
    {
        return None;
    }
    Some((game, scene))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Some((game, scene)) = original(vm, e) else {
        return;
    };
    let e = e.clone();
    // The old name/arity route expects a managed GameObject, and remains
    // available for that ABI. Only this original IntPtr/Scene& shape wins.
    vm.bind(
        MethodKey::new(
            OWNER,
            IMPORT,
            &["System.IntPtr", &format!("{SCENE}&")],
            true,
        ),
        move |vm, args| {
            let [input_game, input_scene @ Value::ByRef(_)] = args else {
                return Err(host("MoveGameObjectToScene requires IntPtr and Scene&"));
            };
            let destination = scene_id(vm, &scene, input_scene)?;
            let go = game_object(&e, vm, &game, input_game)?;
            transfer(&e, go, destination)?;
            Ok(None)
        },
    );
}

#[cfg(test)]
#[path = "modern_mono_move_tests.rs"]
mod tests;
