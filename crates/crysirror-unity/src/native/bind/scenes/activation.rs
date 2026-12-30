// SPDX-License-Identifier: MPL-2.0
//! Managed notifications for explicit selection and implicit load activation.
use super::{Engine, R, Runtime, host, invoke_scene_event, scene_value};

pub(super) fn live(e: &Engine, handle: i32) -> R<bool> {
    Ok(e.world()?
        .scene(handle)
        .is_some_and(|s| s.loaded && !s.retiring))
}

pub(super) fn begin(e: &Engine, handle: i32, announce: bool) -> R<()> {
    let mut w = e.world()?;
    let old = w.active_scene;
    let scene = w
        .scene_mut(handle)
        .ok_or_else(|| host("Scene load lost its handle"))?;
    scene.pending_active_from = (announce && old != handle).then_some(old);
    w.active_scene = handle;
    Ok(())
}

// Single can fail in an unload notification, before the pending scene
// becomes active. Keep any surviving explicit selection and never leave
// GetActiveScene pointing at a removed handle.
pub(super) fn failed_load(e: &Engine, handle: i32) -> R<()> {
    let mut w = e.world()?;
    w.scenes.retain(|s| s.handle != handle || s.loaded);
    if w.scene(w.active_scene).is_none() {
        let queue = e
            .scene_requests
            .lock()
            .map_err(|_| host("scene requests"))?;
        w.active_scene = w
            .scenes
            .iter()
            .find(|s| s.loaded && !s.retiring && !super::queued_unload(&queue, s.handle))
            .map_or(0, |s| s.handle);
    }
    Ok(())
}

pub(super) fn changed(e: &Engine, vm: &mut Runtime, old: i32, new: i32) -> R<()> {
    let args = vec![scene_value(e, vm, old)?, scene_value(e, vm, new)?];
    invoke_scene_event(e, vm, "Internal_ActiveSceneChanged", args)
}

pub(super) fn select(e: &Engine, vm: &mut Runtime, old: i32, new: i32) -> R<()> {
    {
        let mut w = e.world()?;
        // A script can switch away and back inside Awake or sceneLoaded.
        // Final handle equality cannot tell those two events from no change.
        if let Some(scene) = w.scene_mut(old) {
            scene.pending_active_from = None;
        }
        w.active_scene = new;
    }
    changed(e, vm, old, new)
}

pub(super) fn notify(e: &Engine, vm: &mut Runtime, handle: i32) -> R<()> {
    let previous = {
        let mut w = e.world()?;
        let active = w.active_scene == handle;
        let Some(scene) = w.scene_mut(handle) else {
            // A callback already unloaded or merged this instance.
            return Ok(());
        };
        scene
            .pending_active_from
            .take()
            .filter(|_| active && scene.loaded && !scene.retiring)
    };
    if let Some(old) = previous {
        changed(e, vm, old, handle)?;
    }
    Ok(())
}
