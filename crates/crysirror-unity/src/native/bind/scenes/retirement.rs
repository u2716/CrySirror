// SPDX-License-Identifier: MPL-2.0
//! Scene teardown across managed destruction callbacks.
use super::{Engine, R, host};

// Single loads do not enqueue per-scene unloads. Keep an independent guard
// even when the public isLoaded flag remains set through sceneUnloaded.
pub(super) fn during(e: &Engine, handle: i32, run: impl FnOnce() -> R<()>) -> R<()> {
    {
        let mut w = e.world()?;
        let Some(scene) = w.scene_mut(handle) else {
            // An earlier callback already unloaded or merged this instance.
            return Ok(());
        };
        if !scene.loaded || scene.retiring {
            return Ok(());
        }
        scene.retiring = true;
    }
    let result = run();
    if let Some(scene) = e.world()?.scene_mut(handle) {
        // A failed teardown must not leave a permanent in-progress flag.
        scene.retiring = false;
        if result.is_err() {
            scene.loaded = true;
        }
    }
    result
}

// OnDisable / OnDestroy may transfer another root (including its entire
// hierarchy) to a persistent or additive scene, or detach a new root. Read
// the live sibling order after each callback, without holding the world lock
// during managed execution. Never destroy an object solely by a saved ID.
pub(super) fn destroy_roots(
    e: &Engine,
    handle: i32,
    mut destroy: impl FnMut(i32) -> R<()>,
) -> R<()> {
    let mut retired = 0;
    loop {
        let root = {
            let w = e.world()?;
            let scene = w
                .scene(handle)
                .ok_or_else(|| host("Scene teardown lost its handle"))?;
            let Some(&go) = scene.roots.first() else {
                return Ok(());
            };
            let tr = w.tr(w.transform_of(go)?)?;
            if w.go(go)?.scene != handle || tr.go != go || tr.parent.is_some() {
                return Err(host("Scene teardown found an inconsistent root"));
            }
            go
        };
        // Callbacks can spawn another root on each destruction without
        // raising the live population. Bound the whole chain as well.
        if retired == crate::MAX_OBJECTS {
            return Err(crysirror_dotnet::clr::Error::ResourceLimit(
                "Unity scene destruction callback chain".into(),
            ));
        }
        destroy(root)?;
        retired += 1;
        if e.world()?
            .scene(handle)
            .is_some_and(|s| s.roots.first() == Some(&root))
        {
            return Err(host("Scene teardown did not detach the destroyed root"));
        }
    }
}
