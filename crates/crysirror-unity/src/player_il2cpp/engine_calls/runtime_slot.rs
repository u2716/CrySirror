// SPDX-License-Identifier: MPL-2.0
//! Synchronous host -> guest -> host handoffs. Only the real runtime enters
//! the slot. An empty runtime occupies the caller's inaccessible &mut while
//! its domain is parked. Reuse those empty runtimes within this bridge.
use crysirror_dotnet::clr::{Runtime, RuntimeConfig};
use std::cell::RefCell;

#[derive(Default)]
pub(in crate::player_il2cpp) struct RuntimeSlot {
    parked: RefCell<Option<Runtime>>,
    spares: RefCell<Vec<Runtime>>,
}

// No RefCell borrow spans guest code. A handler may synchronously park
// the same domain again before returning it to the preceding guest frame.
pub(in crate::player_il2cpp) struct Parked<'a> {
    slot: &'a RuntimeSlot,
    caller: &'a mut Runtime,
}

/// A call that never crosses back into the engine should not copy an
/// entire CLR domain twice. Hold an exclusive borrow until the first import.
/// From then on the existing Parked guard restores it on every exit path.
pub(super) struct Handoff<'a> {
    slot: &'a RuntimeSlot,
    caller: Option<&'a mut Runtime>,
    guard: Option<Parked<'a>>,
}

impl Handoff<'_> {
    pub(super) fn enter_host(&mut self) -> bool {
        if let Some(caller) = self.caller.take() {
            self.guard = self.slot.park(caller);
            return self.guard.is_some();
        }
        true
    }
}

impl RuntimeSlot {
    pub(super) fn defer<'a>(&'a self, caller: Option<&'a mut Runtime>) -> Option<Handoff<'a>> {
        if caller.is_some() && self.parked.borrow().is_some() {
            return None;
        }
        Some(Handoff {
            slot: self,
            caller,
            guard: None,
        })
    }

    pub(in crate::player_il2cpp) fn park<'a>(
        &'a self,
        caller: &'a mut Runtime,
    ) -> Option<Parked<'a>> {
        let mut slot = self.parked.borrow_mut();
        if slot.is_some() {
            return None;
        }
        let spare = self
            .spares
            .borrow_mut()
            .pop()
            .unwrap_or_else(|| Runtime::with_game_config(RuntimeConfig::default()));
        *slot = Some(std::mem::replace(caller, spare));
        Some(Parked { slot: self, caller })
    }

    pub(super) fn with_host<T>(&self, call: impl FnOnce(&mut Runtime) -> T) -> Option<T> {
        struct Restore<'a>(&'a RuntimeSlot, Option<Runtime>);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                let mut parked = self.0.parked.borrow_mut();
                debug_assert!(parked.is_none());
                *parked = self.1.take();
            }
        }
        let domain = self.parked.take()?;
        let mut restore = Restore(self, Some(domain));
        Some(call(restore.1.as_mut().unwrap()))
    }
}

impl Drop for Parked<'_> {
    fn drop(&mut self) {
        let real = self
            .slot
            .parked
            .take()
            .expect("guest import returned without the CLR");
        let empty = std::mem::replace(self.caller, real);
        // Deep recursion can unwind to a much smaller steady-state depth.
        let mut spares = self.slot.spares.borrow_mut();
        if spares.len() < 4 {
            spares.push(empty);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_dotnet::clr::Value;

    fn runtime() -> Runtime {
        Runtime::with_game_config(Default::default())
    }

    #[test]
    fn import_free_calls_leave_runtime_in_place_and_callbacks_keep_one_lease() {
        let slot = RuntimeSlot::default();
        let mut caller = runtime();
        let initial = Value::Object(caller.string("initial").unwrap());
        let updated = Value::Object(caller.string("updated").unwrap());
        caller
            .set_app_domain_value("changes", initial.clone())
            .unwrap();
        {
            let _guest = slot.defer(Some(&mut caller)).unwrap();
            assert!(slot.with_host(|_| ()).is_none());
        }
        assert!(slot.spares.borrow().is_empty());
        {
            let mut outer = slot.defer(Some(&mut caller)).unwrap();
            assert!(outer.enter_host());
            assert!(slot.defer(Some(&mut runtime())).is_none());
            assert!(outer.enter_host());
            slot.with_host(|rt| {
                let mut inner = slot.defer(Some(rt)).unwrap();
                assert!(inner.enter_host());
                slot.with_host(|vm| {
                    assert_eq!(vm.app_domain_value("changes").unwrap(), initial);
                    vm.set_app_domain_value("changes", updated.clone()).unwrap();
                })
                .unwrap();
            })
            .unwrap();
            assert_eq!(slot.spares.borrow().len(), 1);
        }
        assert_eq!(caller.app_domain_value("changes").unwrap(), updated);
        assert_eq!(slot.spares.borrow().len(), 2);
    }

    #[test]
    fn nested_guest_returns_the_same_domain_through_errors_and_reuses_scratch() {
        let slot = RuntimeSlot::default();
        let mut vm = runtime();
        let marker = Value::Object(vm.string("outer").unwrap());
        vm.set_app_domain_value("marker", marker.clone()).unwrap();
        let mut other = runtime();
        for _ in 0..32 {
            let guard = slot.park(&mut vm).unwrap();
            assert!(slot.park(&mut other).is_none());
            let result = slot.with_host(|rt| {
                assert!(slot.with_host(|_| ()).is_none());
                let _nested = slot.park(rt).unwrap();
                slot.with_host(|rt| {
                    assert_eq!(rt.app_domain_value("marker").unwrap(), marker);
                    Err::<(), _>("managed exception")
                })
                .unwrap()
            });
            assert_eq!(result, Some(Err("managed exception")));
            drop(guard);
            assert_eq!(slot.spares.borrow().len(), 2);
            assert_eq!(vm.app_domain_value("marker").unwrap(), marker);
        }
        let _guard = slot.park(&mut other).unwrap();
        assert_eq!(slot.spares.borrow().len(), 1);
        assert_eq!(
            slot.with_host(|rt| rt.app_domain_value("marker").unwrap()),
            Some(Value::Null)
        );
    }

    #[test]
    #[cfg(panic = "unwind")]
    fn panic_in_nested_import_restores_both_owners() {
        let slot = RuntimeSlot::default();
        let mut vm = runtime();
        let marker = Value::Object(vm.string("live").unwrap());
        vm.set_app_domain_value("marker", marker.clone()).unwrap();
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _outer = slot.park(&mut vm).unwrap();
            slot.with_host(|rt| {
                let _inner = slot.park(rt).unwrap();
                slot.with_host(|_| panic!("host callback failed"));
            });
        }));
        assert!(failed.is_err());
        assert_eq!(vm.app_domain_value("marker").unwrap(), marker);
        assert!(slot.parked.borrow().is_none());
        assert_eq!(slot.spares.borrow().len(), 2);
    }
}
