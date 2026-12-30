// SPDX-License-Identifier: MPL-2.0
//! GUI.CallWindowDelegate owns the layout list, skin and managed callback.
//! The early ABI has no instance ID in either direction. Native forms
//! adapts the older Rect return to the trailing out parameter.
use super::super::{ptr, state::gui_clip};
use super::{Engine, R, Runtime, Shared, Value, boolean, draw, gui, on};
use crate::native::math::deref;

const GUI: &str = "UnityEngine.GUI";
const UTILITY: &str = "UnityEngine.GUIUtility";

#[derive(Clone, Copy)]
struct Window {
    modal: bool,
    owner: bool,
}

impl Window {
    fn client(self) -> usize {
        1 + usize::from(self.owner)
    }

    fn arity(self) -> usize {
        // clientRect, callback, title, style, skin, [forceRect], result
        self.client() + 6 + usize::from(!self.modal)
    }

    fn arguments(self, vm: &mut Runtime, a: &[Value], rect: [f32; 4]) -> R<Vec<Value>> {
        let i = self.client();
        let mut args = vec![a[i + 1].clone(), a[0].clone()];
        if self.owner {
            // An injected EntityId is byref, the delegate takes it by value.
            args.push(deref(vm, &a[1])?);
        }
        args.extend([
            a[i + 4].clone(),
            Value::I32(if self.modal { 1 } else { a[i + 5].as_i32()? }),
            Value::F32(rect[2]),
            Value::F32(rect[3]),
            a[i + 3].clone(),
        ]);
        Ok(args)
    }

    fn call(self, e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
        let i = self.client();
        let id = a[0].as_i32()?;
        let client = e.layouts.rect(vm, &a[i])?;
        let ty = e.managed_type(vm, GUI)?;
        let callback = vm.find_method(
            ty.assembly,
            GUI,
            "CallWindowDelegate",
            7 + usize::from(self.owner),
        )?;
        let (key, rect, start) = {
            let mut g = gui(e)?;
            let key = g.window_key(id);
            let rect = g.moved_windows.remove(&key).unwrap_or(client);
            g.windows.insert(key, rect);
            g.register_window(key, self.modal);
            (key, rect, g.draws.len())
        };
        if !a[i + 3].is_null() {
            let style = ptr(vm, &a[i + 3])?;
            draw::window_frame(e, vm, style, &a[i + 2], rect)?;
        }
        let args = self.arguments(vm, a, rect)?;
        let down = super::super::event::current_pointer(e)?.is_some()
            && super::super::event::current_type(e)? == 0;
        let depth = gui_clip::begin_window(e, rect)?;
        let previous = {
            let mut g = gui(e)?;
            let basis = g.point_matrix(true)
                * glam::Mat4::from_translation(glam::Vec3::new(-rect[0], -rect[1], 0.));
            g.window_basis(key, basis, down);
            g.current_window.replace((id, basis))
        };
        let result = vm.invoke(callback, &args);
        {
            let mut g = gui(e)?;
            g.current_window = previous;
            g.record_window(key, depth, start);
        }
        gui_clip::end_window(e, depth)?;
        result?;
        // Layout can change the bounds through Internal_MoveWindow.
        let updated = gui(e)?.windows[&key];
        e.layouts.put_rect(vm, &a[self.arity() - 1], updated)?;
        Ok(None)
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (names, modal, owner) in [
        (
            &[
                "Internal_DoWindow_Injected",
                "INTERNAL_CALL_Internal_DoWindow",
            ][..],
            false,
            true,
        ),
        (
            &[
                "Internal_DoModalWindow_Injected",
                "INTERNAL_CALL_Internal_DoModalWindow",
            ][..],
            true,
            true,
        ),
        (&["INTERNAL_CALL_DoWindow"][..], false, false),
        (&["INTERNAL_CALL_DoModalWindow"][..], true, false),
    ] {
        let window = Window { modal, owner };
        on(vm, e, GUI, names, window.arity(), true, move |e, vm, a| {
            window.call(e, vm, a)
        });
    }
    on(
        vm,
        e,
        UTILITY,
        &["get_hasModalWindow"],
        0,
        true,
        |e, _, _| Ok(boolean(gui(e)?.modal_window.is_some())),
    );
}

#[test]
fn early_window_calls_keep_skin_force_and_dimensions_in_delegate_order() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let mut a = vec![
        Value::I32(27),
        Value::Null,
        Value::I32(111),
        Value::I32(222),
        Value::I32(333),
        Value::I32(444),
        Value::I32(0),
        Value::Null,
    ];
    for owner in [false, true] {
        if owner {
            a.insert(1, Value::I32(99));
        }
        for modal in [false, true] {
            let window = Window { modal, owner };
            let mut operands = a.clone();
            if modal {
                operands.remove(operands.len() - 2);
            }
            assert_eq!(operands.len(), window.arity());
            let mut expected = vec![
                Value::I32(111),
                Value::I32(27),
                Value::I32(444),
                Value::I32(i32::from(modal)),
                Value::F32(80.),
                Value::F32(19.),
                Value::I32(333),
            ];
            if owner {
                expected.insert(2, Value::I32(99));
            }
            assert_eq!(
                window.arguments(&mut vm, &operands, [9., 10., 80., 19.])?,
                expected
            );
        }
    }
    Ok(())
}

#[test]
fn modal_and_mouse_use_are_scoped_to_the_player_frame() -> anyhow::Result<()> {
    let e = crate::native::session::empty_engine("", [120, 80]);
    let mut vm = Runtime::with_game_config(Default::default());
    super::super::state::install(&mut vm, &e);
    install(&mut vm, &e);
    let get = |vm: &mut Runtime, name: &str| {
        let method = vm.named_callback(UTILITY, name, 0, true).unwrap();
        method(vm, &[])
    };
    let set = vm
        .named_callback(UTILITY, "set_mouseUsed", 1, true)
        .unwrap();
    set(&mut vm, &[Value::I32(1)])?;
    gui(&e)?.modal_window = Some((0, 0));
    assert_eq!(get(&mut vm, "GetMouseUsed")?, boolean(true));
    assert_eq!(get(&mut vm, "get_hasModalWindow")?, boolean(true));
    e.clock.lock().unwrap().frame += 1;
    assert_eq!(get(&mut vm, "get_mouseUsed")?, boolean(false));
    assert_eq!(get(&mut vm, "get_hasModalWindow")?, boolean(false));
    Ok(())
}
