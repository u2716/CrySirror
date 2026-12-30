// SPDX-License-Identifier: MPL-2.0
//! Request data becomes available before the delegate is called. Nested
//! waits publish synchronously, but leave callback delivery to the outer
//! drain so a new submission cannot jump ahead of an older ready callback.
use super::*;

pub(super) fn complete(e: &Engine, vm: &mut Runtime, only: Option<Handle>) -> R<()> {
    complete_with(e, vm, only, invoke)
}

fn complete_with(
    e: &Engine,
    vm: &mut Runtime,
    only: Option<Handle>,
    mut deliver: impl FnMut(&Engine, &mut Runtime, Handle, Arc<RootedObject>) -> R<()>,
) -> R<()> {
    let frame = e.clock()?.frame;
    {
        let mut q = requests(e)?;
        let Requests {
            live, callbacks, ..
        } = &mut *q;
        let mut publish = |h: Handle, r: &mut Request| -> R<()> {
            if r.completed.is_none() {
                r.publish(e, vm, frame)?;
                if let Some(root) = r.callback.take() {
                    callbacks.push_back((h, root));
                }
            }
            Ok(())
        };
        if let Some(h) = only {
            let Some(r) = live.get_mut(&h) else {
                return Ok(());
            };
            if r.completed.is_some() {
                return Ok(());
            }
            publish(h, r)?;
        } else {
            for (&h, r) in live.iter_mut() {
                publish(h, r)?;
            }
        }
        if q.delivering || q.callbacks.is_empty() {
            return Ok(());
        }
        q.delivering = true;
    }
    loop {
        let next = {
            let mut q = requests(e)?;
            let Some(next) = q.callbacks.pop_front() else {
                q.delivering = false;
                return Ok(());
            };
            next
        };
        // No request lock may cross the managed callback. On a host error
        // keep the remaining rooted callbacks for the next completion pass.
        if let Err(err) = deliver(e, vm, next.0, next.1) {
            requests(e)?.delivering = false;
            return Err(err);
        }
    }
}

fn invoke(e: &Engine, vm: &mut Runtime, h: Handle, root: Arc<RootedObject>) -> R<()> {
    let cb = Value::Object(root.object());
    let ty = e.managed_type(vm, types(e).1)?;
    let Value::Struct(mut req) = vm.default_value(&ty)? else {
        return Err(host("AsyncGPUReadbackRequest layout"));
    };
    let fields: Vec<_> = req.fields.iter().map(|(f, _)| f.clone()).collect();
    for f in fields {
        match vm.assembly(f.assembly)?.field(f.token)?.name.as_str() {
            "m_Ptr" => {
                req.fields.insert(f, Value::NativeInt(h.slot));
            }
            "m_Version" => {
                req.fields.insert(f, Value::I32(h.generation));
            }
            _ => {}
        }
    }
    let request = Value::Struct(req);
    crate::native::lifecycle::guarded(e, vm, "AsyncGPUReadback callback", |vm| {
        #[cfg(feature = "il2cpp-guest")]
        if crate::player_il2cpp::invoke_value_action(e, vm, &cb, &ty, &request)? {
            return Ok(None);
        }
        vm.call_delegate(cb.as_object()?, &[request])
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::session;

    // Root one object per submission. The drain below inspects its identity
    // without loading a player or needing a managed delegate assembly.
    fn enqueue(e: &Engine, vm: &mut Runtime, byte: u8) -> R<Handle> {
        let object = vm.string(&byte.to_string())?;
        let cb = Arc::new(vm.root(object)?);
        let mut r = stage(vm, Some(Source::Texture(vec![vec![byte]], [1, 1, 1])), None)?;
        r.callback = Some(cb);
        let mut q = requests(e)?;
        let h = q.issue()?;
        q.live.insert(h, r);
        Ok(h)
    }

    #[test]
    fn nested_wait_publishes_now_and_drains_ready_callbacks_once_in_order() -> anyhow::Result<()> {
        let e = session::empty_engine("", [16, 16]);
        let mut vm = Runtime::with_game_config(Default::default());
        let first = enqueue(&e, &mut vm, 1)?;
        let second = enqueue(&e, &mut vm, 2)?;
        let mut seen = Vec::new();
        let mut deferred = None;
        complete_with(&e, &mut vm, None, |e, vm, h, root| {
            let address = requests(e)?.live.get_mut(&h).unwrap().address(e, vm, 0)?;
            let byte = vm.read_native(address, 1)?[0];
            assert_eq!(
                crate::native::text(vm, &Value::Object(root.object()))?,
                byte.to_string()
            );
            seen.push(byte);
            if h == first {
                assert!(requests(e)?.live[&second].completed.is_some());
                let third = enqueue(e, vm, 3)?;
                complete(e, vm, Some(first))?;
                assert!(requests(e)?.live[&third].completed.is_none());
                complete(e, vm, None)?;
                assert!(requests(e)?.live[&third].completed.is_some());
                complete(e, vm, Some(third))?;
                deferred = Some(enqueue(e, vm, 4)?);
            }
            Ok(())
        })?;
        assert_eq!(seen, [1, 2, 3]);
        let last = deferred.unwrap();
        assert!(requests(&e)?.live[&last].completed.is_none());
        complete_with(&e, &mut vm, Some(last), |_, _, h, _| {
            assert_eq!(h, last);
            seen.push(4);
            Ok(())
        })?;
        complete(&e, &mut vm, None)?;
        assert_eq!(seen, [1, 2, 3, 4]);
        assert!(requests(&e)?.callbacks.is_empty());
        Ok(())
    }

    #[test]
    fn callback_failure_keeps_later_roots_and_releases_drain_ownership() -> anyhow::Result<()> {
        let e = session::empty_engine("", [16, 16]);
        let mut vm = Runtime::with_game_config(Default::default());
        let first = enqueue(&e, &mut vm, 7)?;
        let second = enqueue(&e, &mut vm, 8)?;
        let result = complete_with(&e, &mut vm, None, |_, _, h, _| {
            assert_eq!(h, first);
            Err(host("callback failed"))
        });
        assert!(result.is_err());
        assert!(!requests(&e)?.delivering);
        assert_eq!(requests(&e)?.callbacks.len(), 1);
        // A foreign wait must not drain another request's pending callback.
        complete(
            &e,
            &mut vm,
            Some(Handle {
                generation: 0,
                ..first
            }),
        )?;
        assert_eq!(requests(&e)?.callbacks.len(), 1);
        let mut seen = Vec::new();
        complete_with(&e, &mut vm, None, |_, _, h, _| {
            seen.push(h);
            Ok(())
        })?;
        assert_eq!(seen, [second]);
        Ok(())
    }
}
