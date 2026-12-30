// SPDX-License-Identifier: MPL-2.0
//! Scene queries over the live hierarchy. The original Scene.GetRootGameObjects
//! overloads handle list capacity, clearing and their own isLoaded checks.
use super::{Engine, R, Runtime, Shared, Value, handle::SCENE, host, scene_value};
use crate::native::{
    bind::{managed_utf16, matches_static_icall},
    world::{PERSISTENT_SCENE, SceneInfo, World},
};
use crysirror_dotnet::clr::{metadata::TypeSig, runtime::MethodKey};
use std::collections::HashSet;

// Resolve against live scene instances, in SceneManager order. A runtime
// scene or loaded bundle may have no BuildSettings entry at all.
pub(super) fn find(e: &Engine, name: &str, index: i32) -> R<Option<i32>> {
    let w = e.world()?;
    Ok(first_match(&w, name, index, |_| true))
}

pub(super) fn by_path(e: &Engine, path: &str) -> R<Option<i32>> {
    Ok(e.world()?
        .scenes
        .iter()
        .find(|s| !path.is_empty() && s.path.eq_ignore_ascii_case(path))
        .map(|s| s.handle))
}

// The public string overload and its native span leaf have different ABIs.
// Bind only the declared ManagedSpanWrapper& / Scene& signature, leaving
// managed string dispatch and other layouts to their own adapters.
pub(super) fn install_span_lookup(vm: &mut Runtime, e: &Shared, name: &str, by_path: bool) {
    const OWNER: &str = "UnityEngine.SceneManagement.SceneManager";
    let Some(module) = vm
        .assemblies()
        .find_map(|(id, asm)| (asm.name == "UnityEngine.CoreModule").then_some(id))
    else {
        return;
    };
    let Ok(method) = vm.find_method(module, OWNER, name, 2) else {
        return;
    };
    let Ok(scene) = vm.find_type(module, SCENE) else {
        return;
    };
    let Ok(native) = vm.assembly(module).and_then(|a| a.method(method.token)) else {
        return;
    };
    let Some(input) = native.signature.params.first().cloned() else {
        return;
    };
    let output = TypeSig::ByRef(Box::new(TypeSig::ValueType(scene.token)));
    if !matches_static_icall(native, &[input.clone(), output], &TypeSig::Void) {
        return;
    }
    let Some((_, span)) = managed_utf16::parameter(vm, module, &input) else {
        return;
    };
    let engine = e.clone();
    vm.bind(
        MethodKey::new(
            OWNER,
            name,
            &[&format!("{}&", managed_utf16::SPAN), &format!("{SCENE}&")],
            true,
        ),
        move |vm, args| {
            let [key, out @ Value::ByRef(result)] = args else {
                return Err(host("Scene lookup requires a string span and Scene output"));
            };
            managed_utf16::typed_referenced_value(vm, out, &scene)?;
            let key = managed_utf16::read(vm, key, &span, 32_768)?;
            let handle = match key.as_deref() {
                None | Some("") => None,
                Some(path) if by_path => self::by_path(&engine, path)?,
                Some(name) => find(&engine, name, -1)?,
            };
            let value = scene_value(&engine, vm, handle.unwrap_or(0))?;
            vm.write_byref(result, value)?;
            Ok(None)
        },
    );
}

// A queued unload is already excluded from Scene.isLoaded. Keep its handle
// queryable until sceneUnloaded, but resolve another unload against the next
// loaded instance, including additive copies with the same build index.
pub(super) fn unload_target(e: &Engine, name: &str, index: i32) -> R<Option<i32>> {
    let w = e.world()?;
    let queue = e
        .scene_requests
        .lock()
        .map_err(|_| host("scene requests"))?;
    Ok(first_match(&w, name, index, |s| {
        s.loaded && !s.retiring && !super::queued_unload(&queue, s.handle)
    }))
}

fn first_match(
    w: &World,
    name: &str,
    index: i32,
    eligible: impl Fn(&SceneInfo) -> bool,
) -> Option<i32> {
    let path = name.contains('/');
    let mut relative = None;
    for s in &w.scenes {
        let exact = if name.is_empty() {
            index >= 0 && s.build_index == index
        } else {
            s.name.eq_ignore_ascii_case(name) || s.path.eq_ignore_ascii_case(name)
        };
        if exact && eligible(s) {
            return Some(s.handle);
        }
        // Keep scanning for a full path even after an earlier relative match.
        if path
            && relative.is_none()
            && (crate::scene_utility::without_extension(&s.path).eq_ignore_ascii_case(name)
                || crate::scene_utility::relative_stem(&s.path).eq_ignore_ascii_case(name))
            && eligible(s)
        {
            relative = Some(s.handle);
        }
    }
    relative
}

fn roots(world: &World, scene: i32) -> Option<&[i32]> {
    if scene == PERSISTENT_SCENE {
        Some(&world.persistent_roots)
    } else {
        world.scene(scene).map(|s| s.roots.as_slice())
    }
}

pub(super) fn root_count(e: &Engine, scene: i32) -> R<i32> {
    // The public overload reads rootCount before it validates the handle.
    let world = e.world()?;
    i32::try_from(roots(&world, scene).map_or(0, <[i32]>::len))
        .map_err(|_| host("Scene root count exceeds Int32"))
}

pub(super) fn fill_roots(e: &Engine, vm: &mut Runtime, scene: i32, list: &Value) -> R<()> {
    let list = list.as_object()?;
    let game = e.managed_type(vm, "UnityEngine.GameObject")?;
    let values = {
        let world = e.world()?;
        let roots = roots(&world, scene).ok_or_else(|| host("Scene roots: unknown scene"))?;
        let mut seen = HashSet::with_capacity(roots.len());
        let mut values = Vec::with_capacity(roots.len());
        // Sibling moves and reparenting update this list in place. A missing
        // wrapper must fail the whole query, never shift the remaining indices.
        for &go in roots {
            let tr = world.tr(world.transform_of(go)?)?;
            if !seen.insert(go)
                || world.obj(go)?.ty != game
                || world.go(go)?.scene != scene
                || tr.go != go
                || tr.parent.is_some()
            {
                return Err(host("Scene roots: inconsistent root membership"));
            }
            values.push(world.wrapper(go)?);
        }
        values
    };
    vm.list_replace_reference_output(list, &game, values)
}

#[cfg(test)]
#[path = "queries_tests.rs"]
mod tests;
