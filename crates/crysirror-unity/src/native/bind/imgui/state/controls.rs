// SPDX-License-Identifier: MPL-2.0
//! GUI control ownership, keyboard traversal and the one-shot control name.
use super::{Engine, R, Runtime, Shared, Value, boolean, gui, host, on};
use crate::native::text;
use std::collections::HashMap;

const GUI: &str = "UnityEngine.GUI";
const UTIL: &str = "UnityEngine.GUIUtility";
pub(super) const PERMANENT_BASE: i32 = 0x4000_0000;

#[derive(Default)]
pub(super) struct Controls {
    next_name: String,
    names: HashMap<i32, String>,
    focusable: Vec<i32>,
    permanent_count: i32,
}

impl Controls {
    pub(super) fn begin_script(&mut self) {
        self.next_name.clear();
        self.names.clear();
        self.focusable.clear();
    }

    fn record(&mut self, id: i32, focusable: bool) {
        let name = std::mem::take(&mut self.next_name);
        let previous = self.names.insert(id, name);
        if previous.is_some() {
            // An owner may restart its ID scan within this frame.
            self.focusable.retain(|&other| other != id);
        }
        if focusable {
            self.focusable.push(id);
        }
    }

    pub(super) fn forget(&mut self, id: i32) {
        if self.names.remove(&id).is_some() {
            self.focusable.retain(|&other| other != id);
        }
    }

    fn permanent(&mut self) -> R<i32> {
        let next = self
            .permanent_count
            .checked_add(1)
            .and_then(|n| PERMANENT_BASE.checked_add(n))
            .ok_or_else(|| host("IMGUI permanent control ID exhausted"))?;
        self.permanent_count = next - PERMANENT_BASE;
        Ok(next)
    }

    fn owns(&self, id: i32) -> bool {
        self.names.contains_key(&id)
            || (id > PERMANENT_BASE && id - PERMANENT_BASE <= self.permanent_count)
    }

    fn named(&self, name: &str) -> Option<i32> {
        self.focusable
            .iter()
            .copied()
            .find(|id| self.names.get(id).is_some_and(|s| s == name))
    }
}

pub(super) fn allocate(e: &Engine, hint: i32, keyboard: bool) -> R<i32> {
    let mut g = gui(e)?;
    let id = if g.containers56.active() {
        g.containers56.allocate(hint)?
    } else {
        let script = g.script_id;
        let window = g.current_window.map(|(id, _)| id);
        g.containers56.allocate_script(script, window, hint)?
    };
    let focusable = keyboard && g.enabled;
    g.controls.record(id, focusable);
    Ok(id)
}

fn name(vm: &Runtime, v: &Value) -> R<String> {
    if v.is_null() {
        Ok(String::new())
    } else {
        text(vm, v)
    }
}

// IMGUIContainer forwards -1/-2 to its outer focus controller. Only that
// controller can decide to wrap back to the first or last control.
fn check_tab(e: &Engine, p: isize) -> R<i32> {
    let Some(backward) = super::super::event::take_tab(e, p)? else {
        return Ok(0);
    };
    let mut g = gui(e)?;
    let ids = &g.controls.focusable;
    let current = ids.iter().position(|&id| id == g.keyboard);
    let target = match (current, backward) {
        (Some(i), false) => ids.get(i + 1),
        (Some(i), true) => i.checked_sub(1).and_then(|i| ids.get(i)),
        (None, false) => ids.first(),
        (None, true) => ids.last(),
    };
    match target {
        Some(&id) => {
            g.keyboard = id;
            Ok(id)
        }
        None => Ok(if backward { -2 } else { -1 }),
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, UTIL, &["CheckForTabEvent"], 1, true, |e, vm, a| {
        let p = super::super::ptr(vm, &a[0])?;
        Ok(Some(Value::I32(check_tab(e, p)?)))
    });
    for (method, arity) in [
        ("GetControlID", 2),
        ("GetControlID_Injected", 3),
        ("INTERNAL_CALL_Internal_GetNextControlID2", 3),
    ] {
        on(vm, e, UTIL, &[method], arity, true, |e, _, a| {
            // FocusType.Keyboard = 1. The managed Native enum member is
            // obsolete and has Passive semantics.
            let id = allocate(e, a[0].as_i32()?, a[1].as_i32()? == 1)?;
            Ok(Some(Value::I32(id)))
        });
    }
    on(
        vm,
        e,
        UTIL,
        &["GetPermanentControlID"],
        0,
        true,
        |e, _, _| Ok(Some(Value::I32(gui(e)?.controls.permanent()?))),
    );
    on(vm, e, UTIL, &["OwnsId"], 1, true, |e, _, a| {
        Ok(boolean(gui(e)?.controls.owns(a[0].as_i32()?)))
    });
    on(
        vm,
        e,
        UTIL,
        &["HasFocusableControls"],
        0,
        true,
        |e, _, _| Ok(boolean(!gui(e)?.controls.focusable.is_empty())),
    );
    for (method, first) in [
        ("SetKeyboardControlToFirstControlId", true),
        ("SetKeyboardControlToLastControlId", false),
    ] {
        on(vm, e, UTIL, &[method], 0, true, move |e, _, _| {
            let mut g = gui(e)?;
            let ids = &g.controls.focusable;
            let id = if first { ids.first() } else { ids.last() };
            if let Some(&id) = id {
                g.keyboard = id;
            }
            Ok(None)
        });
    }
    on(vm, e, GUI, &["SetNextControlName"], 1, true, |e, vm, a| {
        gui(e)?.controls.next_name = name(vm, &a[0])?;
        Ok(None)
    });
    on(vm, e, GUI, &["FocusControl"], 1, true, |e, vm, a| {
        let name = name(vm, &a[0])?;
        let mut g = gui(e)?;
        if name.is_empty() {
            g.keyboard = 0;
        } else if let Some(id) = g.controls.named(&name) {
            g.keyboard = id;
        }
        Ok(None)
    });
    on(
        vm,
        e,
        GUI,
        &["GetNameOfFocusedControl"],
        0,
        true,
        |e, vm, _| {
            let g = gui(e)?;
            let name = g
                .controls
                .names
                .get(&g.keyboard)
                .cloned()
                .unwrap_or_default();
            drop(g);
            e.string(vm, &name)
        },
    );
}

#[test]
fn focus_order_consumes_names_and_owns_only_allocated_ids() -> anyhow::Result<()> {
    let e = crate::native::session::empty_engine("", [320, 180]);
    let other = crate::native::session::empty_engine("", [320, 180]);
    let mut vm = Runtime::with_game_config(Default::default());
    install(&mut vm, &e);
    let call = |vm: &mut Runtime, owner: &str, name: &str, a: &[Value]| {
        let method = vm.named_callback(owner, name, a.len(), true).unwrap();
        method(vm, a)
    };
    let permanent = call(&mut vm, UTIL, "GetPermanentControlID", &[])?
        .unwrap()
        .as_i32()?;
    assert!(!gui(&other)?.controls.owns(permanent));
    let id = |vm: &mut Runtime, name: &str, focus: i32| -> R<i32> {
        let label = e.string(vm, name)?.unwrap();
        call(vm, GUI, "SetNextControlName", &[label])?;
        Ok(call(
            vm,
            UTIL,
            "GetControlID",
            &[Value::I32(7), Value::I32(focus)],
        )?
        .unwrap()
        .as_i32()?)
    };
    let passive = id(&mut vm, "passive", 2)?;
    assert_eq!(
        call(&mut vm, UTIL, "HasFocusableControls", &[])?,
        boolean(false)
    );
    assert_eq!(
        call(&mut vm, UTIL, "OwnsId", &[Value::I32(passive)])?,
        boolean(true)
    );
    let first = id(&mut vm, "first", 1)?;
    let last = id(&mut vm, "last", 1)?;
    gui(&e)?.enabled = false;
    id(&mut vm, "disabled", 1)?;
    assert_eq!(
        call(&mut vm, UTIL, "HasFocusableControls", &[])?,
        boolean(true)
    );
    call(&mut vm, UTIL, "SetKeyboardControlToLastControlId", &[])?;
    assert_eq!(gui(&e)?.keyboard, last);
    call(&mut vm, UTIL, "SetKeyboardControlToFirstControlId", &[])?;
    assert_eq!(gui(&e)?.keyboard, first);
    let label = e.string(&mut vm, "last")?.unwrap();
    call(&mut vm, GUI, "FocusControl", &[label])?;
    assert_eq!(gui(&e)?.keyboard, last);
    let focused = call(&mut vm, GUI, "GetNameOfFocusedControl", &[])?.unwrap();
    assert_eq!(text(&vm, &focused)?, "last");
    e.clock.lock().unwrap().frame += 1;
    assert!(!gui(&e)?.controls.owns(last));
    assert!(gui(&e)?.controls.owns(permanent));
    Ok(())
}

#[test]
fn tab_skips_passive_controls_and_reports_outer_focus_direction() -> anyhow::Result<()> {
    use super::super::event;
    let e = crate::native::session::empty_engine("", [320, 180]);
    {
        let mut bags = e.bags()?;
        bags.events.insert(1, Default::default());
        bags.current_event = 1;
    }
    let first = allocate(&e, 1, true)?;
    allocate(&e, 2, false)?;
    let last = allocate(&e, 3, true)?;
    let tab = |modifiers: &[i32]| -> R<i32> {
        e.input()?.keys = modifiers.iter().copied().collect();
        event::prime(
            &e,
            event::Delivery {
                raw_type: 4,
                key: 9,
                ..Default::default()
            },
            glam::Vec2::ZERO,
        )?;
        check_tab(&e, 1)
    };
    assert_eq!(tab(&[])?, first);
    assert_eq!(check_tab(&e, 1)?, 0);
    assert_eq!(tab(&[305])?, 0);
    assert_eq!(event::current_type(&e)?, 4);
    assert_eq!(tab(&[])?, last);
    assert_eq!(tab(&[])?, -1);
    assert_eq!(gui(&e)?.keyboard, last);
    assert_eq!(tab(&[304])?, first);
    assert_eq!(tab(&[303])?, -2);
    assert_eq!(gui(&e)?.keyboard, first);
    Ok(())
}

#[test]
fn reversed_repaint_order_and_window_scopes_keep_their_ids() -> anyhow::Result<()> {
    let e = crate::native::session::empty_engine("", [320, 180]);
    let script = |id| -> R<[i32; 3]> {
        gui(&e)?.begin_script(id);
        let first = allocate(&e, 42, true)?;
        gui(&e)?.current_window = Some((7, glam::Mat4::IDENTITY));
        let window = allocate(&e, 42, false)?;
        gui(&e)?.current_window = None;
        let last = allocate(&e, 42, true)?;
        Ok([first, window, last])
    };
    let a = script(1)?;
    let b = script(2)?;
    assert!(!a.iter().any(|id| b.contains(id)));
    assert_ne!(a[0], a[1]);
    assert_ne!(a[0], a[2]);
    assert_ne!(a[1], a[2]);
    gui(&e)?.hot = b[1];
    gui(&e)?.keyboard = a[2];
    gui(&e)?.begin_pass();
    assert_eq!(script(2)?, b);
    assert_eq!(script(1)?, a);
    assert_eq!(gui(&e)?.hot, b[1]);
    assert_eq!(gui(&e)?.keyboard, a[2]);
    assert!(!gui(&e)?.controls.owns(b[1]));
    assert!(gui(&e)?.controls.owns(a[2]));
    Ok(())
}

#[test]
fn button_uses_one_live_event_and_respects_the_scrolled_input_mask() -> anyhow::Result<()> {
    use super::super::event;
    use glam::Vec2;
    let e = crate::native::session::empty_engine("", [100, 80]);
    {
        let mut bags = e.bags()?;
        bags.events.insert(1, Default::default());
        bags.current_event = 1;
    }
    gui(&e)?.in_gui = true;
    let depth = super::gui_clip::begin_window(&e, [10., 10., 30., 20.])?;
    let press = |raw_type, x, key| -> R<bool> {
        event::prime(
            &e,
            event::Delivery {
                raw_type,
                key,
                ..Default::default()
            },
            Vec2::new(x, 4.),
        )?;
        super::click(&e, 9, [0., 0., 100., 80.])
    };
    assert!(!press(0, 31., 0)?);
    assert_eq!(gui(&e)?.hot, 0);
    assert!(!press(0, 8., 0)?);
    assert_eq!(gui(&e)?.hot, 9);
    assert_eq!(event::current_type(&e)?, 12);
    assert!(!press(8, 4., 0)?);
    assert!(!press(7, 4., 0)?);
    assert!(!press(3, 45., 0)?);
    assert_eq!(event::current_type(&e)?, 12);
    assert!(!press(1, 45., 0)?);
    assert_eq!(gui(&e)?.hot, 0);
    assert!(!gui(&e)?.changed);
    assert!(!press(0, 3., 0)?);
    assert!(press(1, 3., 0)?);
    assert!(!super::click(&e, 9, [0., 0., 100., 80.])?);
    assert!(gui(&e)?.changed);
    assert!(!press(4, 0., 13)?);
    gui(&e)?.keyboard = 9;
    for key in [13, 32, 271] {
        assert!(press(4, 0., key)?);
        assert_eq!(event::current_type(&e)?, 12);
    }
    assert!(!press(4, 0., 97)?);
    super::gui_clip::end_window(&e, depth)?;
    Ok(())
}
