// SPDX-License-Identifier: MPL-2.0
//! An enabled Animator can leave and re-enter the hierarchy between two
//! evaluations. Release its cursor on the edge, before another callback
//! can sample it. Never evaluate or instantiate a controller on disable.
use super::{Engine, Kind, R, Runtime, loader, pose};
use crate::{managed::Fields, native::world::World};

pub(super) fn keep_state(fields: &Fields) -> bool {
    fields.bool("m_KeepAnimatorStateOnDisable")
        .or_else(|| fields.bool("m_KeepAnimatorControllerStateOnDisable"))
        .unwrap_or(false)
}

/// Capture the previously active subtree. A locally disabled descendant
/// must not receive a second reset when its ancestor becomes inactive.
pub(in crate::native::bind) fn active_subtree(w: &World, gos: &[i32]) -> R<Vec<i32>> {
    let mut ids = Vec::new();
    if let Some(&root) = gos.first()
        && w.go(root)?.scene != loader::ASSET_SCENE
    {
        for &go in gos {
            for &id in &w.go(go)?.components {
                if let Some(obj) = w.objects.get(&id)
                    && obj.class == 95
                    && matches!(&obj.kind, Kind::Component(c) if c.enabled)
                    && w.active_in_hierarchy(go)
                {
                    ids.push(id);
                }
            }
        }
    }
    Ok(ids)
}

pub(in crate::native::bind) fn on_disable(e: &Engine, vm: &mut Runtime, id: i32) -> R<()> {
    let (go, restore) = {
        let w = e.world()?;
        let Some(obj) = w.objects.get(&id) else { return Ok(()) };
        let Kind::Component(c) = &obj.kind else { return Ok(()) };
        // A previous animator's notification may have reactivated the owner.
        if (c.enabled && w.active_in_hierarchy(c.go)) || keep_state(&c.fields)
            || w.go(c.go)?.scene == loader::ASSET_SCENE
        {
            return Ok(());
        }
        (c.go, c.fields.bool("m_WriteDefaultValuesOnDisable").unwrap_or(false))
    };
    let old = {
        let mut animators = e.animators()?;
        animators.root_outputs.remove(&id);
        animators.instances.remove(&id)
    };
    if restore && let Some(instance) = old {
        // Apply only properties captured before the first sample. Disconnect
        // the old owner first: property changes may call back into this graph.
        let defaults = instance.mixer.bound_defaults(&instance.motion);
        pose::apply(e, vm, go, &instance.motion.script_types, &defaults)?;
    }
    Ok(())
}
