// SPDX-License-Identifier: MPL-2.0
//! Destruction callbacks can change membership before the actual release.
use super::{Engine, Error, Kind, R};
use crate::native::world::World;
use std::{cell::RefCell, collections::HashSet};

struct Frame {
    engine: *const Engine,
    root: i32,
    owner: i32,
    script: i32,
}

thread_local! {
    // Guest callbacks reenter on the calling thread. The engine address is
    // only an identity for the duration of the call and is never dereferenced.
    static CALLBACKS: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

fn contains(w: &World, root: i32, mut go: i32) -> R<bool> {
    while go != root {
        let Some(parent) = w.tr(w.transform_of(go)?)?.parent else {
            return Ok(false);
        };
        go = w.tr(parent)?.go;
    }
    Ok(true)
}

// A script may move its own still-live subtree during OnDisable. Check
// ownership before sending the next message or retiring script resources.
pub(super) fn detached(e: &Engine, script: i32) -> R<bool> {
    CALLBACKS.with(|stack| {
        let stack = stack.borrow();
        let Some(frame) = stack.last() else {
            return Ok(false);
        };
        if !std::ptr::eq(frame.engine, e) || frame.script != script || frame.owner == frame.root {
            return Ok(false);
        }
        let w = e.world()?;
        Ok(!contains(&w, frame.root, frame.owner)?)
    })
}

pub(super) fn in_callback(e: &Engine, id: i32) -> R<bool> {
    CALLBACKS.with(|stack| {
        let stack = stack.borrow();
        if stack.is_empty() {
            return Ok(false);
        }
        let w = e.world()?;
        for frame in stack.iter().rev() {
            if !std::ptr::eq(frame.engine, e) {
                continue;
            }
            if id == frame.script || id == frame.root {
                return Ok(true);
            }
            // An attempt to destroy an intermediate parent would enter
            // the same callback through that parent's subtree.
            if contains(&w, id, frame.owner)? {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

struct Callback;

impl Drop for Callback {
    fn drop(&mut self) {
        CALLBACKS.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

fn with_callback(e: &Engine, [root, owner, script]: [i32; 3], f: impl FnOnce() -> R<()>) -> R<()> {
    CALLBACKS.with(|stack| {
        stack.borrow_mut().push(Frame {
            engine: e,
            root,
            owner,
            script,
        })
    });
    let _scope = Callback;
    f()
}

// Keep the existing parent-first, component-list message order. Rebuild the
// remaining work only on a membership or parent change. Object IDs here are
// live generations, not the reusable instance IDs exposed to managed code.
pub(super) fn targets(e: &Engine, root: i32, mut destroy: impl FnMut(i32) -> R<()>) -> R<Vec<i32>> {
    let mut sent = HashSet::new();
    'refresh: loop {
        let (revision, targets, scripts) = {
            let w = e.world()?;
            if !w.objects.contains_key(&root) {
                return Ok(Vec::new());
            }
            let nodes = w.hierarchy(root);
            let mut targets = Vec::new();
            let mut scripts = Vec::new();
            for &go in &nodes {
                let components = &w.go(go)?.components;
                targets.extend_from_slice(components);
                for &id in components {
                    if !sent.contains(&id)
                        && matches!(w.objects.get(&id).map(|o| &o.kind), Some(Kind::Script(s)) if s.go == Some(go))
                    {
                        scripts.push((go, id));
                    }
                }
            }
            targets.extend(nodes);
            (w.hierarchy_revision(), targets, scripts)
        };
        for (go, script) in scripts {
            if !sent.insert(script) {
                continue;
            }
            if sent.len() > crate::MAX_OBJECTS {
                return Err(Error::ResourceLimit(
                    "Unity destruction callback chain".into(),
                ));
            }
            with_callback(e, [root, go, script], || destroy(script))?;
            if e.world()?.hierarchy_revision() != revision {
                continue 'refresh;
            }
        }
        return Ok(targets);
    }
}

#[cfg(test)]
#[path = "live_destruction_tests.rs"]
mod tests;
