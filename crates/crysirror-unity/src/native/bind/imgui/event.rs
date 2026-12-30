// SPDX-License-Identifier: MPL-2.0
//! Owned IMGUI Event values. In the 2019.4.9f1 player, Internal_Create
//! (RVA 0x3af730) calls 0x76f9e0 to initialize an Ignore event, zero
//! the input fields and set the supplied display index.
use super::{Engine, R, Shared, host, new_ptr, on, ptr};
use crysirror_dotnet::clr::{Runtime, Value};
use glam::Vec2;

pub(super) mod queue;

#[derive(Default, Clone)]
pub(super) struct EventData {
    raw_type: i32,
    display_index: i32,
    button: i32,
    modifiers: i32,
    click_count: i32,
    character: u16,
    key_code: u16,
    pointer_type: i32,
    pressure: f32,
    command_name: String,
    mouse: Vec2,
    delta: Vec2,
}

impl EventData {
    fn new(display_index: i32) -> Self {
        Self {
            raw_type: 11,
            display_index,
            ..Default::default()
        }
    }
}

fn native_ptr(value: &Value) -> R<isize> {
    match value {
        Value::NativeInt(p) => Ok(*p),
        _ => Err(host("expected an IMGUI Event pointer")),
    }
}

fn access<T>(e: &Engine, p: isize, f: impl FnOnce(&mut EventData) -> T) -> R<T> {
    let mut b = e.bags()?;
    Ok(f(b
        .events
        .get_mut(&p)
        .ok_or_else(|| host("released IMGUI Event"))?))
}

pub(crate) fn destroy_event(e: &Engine, ptr: isize) -> R<()> {
    let mut bags = e.bags()?;
    bags.events.remove(&ptr);
    if bags.current_event == ptr {
        bags.current_event = 0;
    }
    Ok(())
}

fn allocate(e: &Engine, value: EventData) -> R<isize> {
    let p = new_ptr(e)?;
    e.bags()?.events.insert(p, value);
    Ok(p)
}

fn copy(e: &Engine, p: isize) -> R<EventData> {
    access(e, p, |v| v.clone())
}

const EVENT: &str = "UnityEngine.Event";

/// One IMGUI event delivered to the OnGUI passes.
#[derive(Clone, Copy, Default)]
pub(super) struct Delivery {
    pub raw_type: i32,
    pub button: i32,
    pub key: u16,
    pub character: u16,
    pub delta: Vec2,
}

impl Delivery {
    /// Unity KeyCode has adjacent right/left pairs. Both sides set the same
    /// EventModifiers bit, including on pointer events. A key pressed and
    /// released in one host frame may no longer be in the held set.
    pub(super) fn modifiers(self, e: &Engine) -> R<i32> {
        let input = e.input()?;
        let mut flags = 0;
        for (right, flag) in [(303, 1), (305, 2), (307, 4), (309, 8)] {
            if [right, right + 1].into_iter().any(|key| {
                if i32::from(self.key) == key && matches!(self.raw_type, 4 | 5) {
                    self.raw_type == 4
                } else {
                    input.keys.contains(&key)
                }
            }) {
                flags |= flag;
            }
        }
        // Numeric belongs to keypad events, FunctionKey to F1 through F15.
        // The host key set does not report the latched CapsLock state.
        if matches!(self.raw_type, 4 | 5) {
            match self.key {
                256..=272 => flags |= 16,
                282..=296 => flags |= 64,
                _ => {}
            }
        }
        Ok(flags)
    }
}

/// Fill the native current event (set by Internal_SetNativeEvent) for a pass.
pub(super) fn prime(e: &Engine, d: Delivery, mouse: Vec2) -> R<()> {
    let modifiers = d.modifiers(e)?;
    let p = e.bags()?.current_event;
    access(e, p, |v| {
        let display_index = v.display_index;
        *v = EventData {
            raw_type: d.raw_type,
            display_index,
            button: d.button,
            modifiers,
            click_count: i32::from(matches!(d.raw_type, 0 | 1)),
            character: d.character,
            key_code: d.key,
            mouse,
            delta: d.delta,
            ..Default::default()
        };
    })
}

pub(super) fn current_type(e: &Engine) -> R<i32> {
    let p = e.bags()?.current_event;
    access(e, p, |v| v.raw_type)
}

// GUI.DoControl accepts Space, Return and KeypadEnter without Shift,
// Control, Alt or Command. Lock modifiers do not prevent activation.
pub(super) fn activates_control(e: &Engine) -> R<bool> {
    let p = e.bags()?.current_event;
    access(e, p, |v| {
        matches!(v.key_code, 32 | 13 | 271) && v.modifiers & 15 == 0
    })
}

pub(super) fn use_current(e: &Engine) -> R<()> {
    let p = e.bags()?.current_event;
    access(e, p, |v| v.raw_type = 12)
}

// CheckForTabEvent takes a particular Event, which need not be the master.
// Shift reverses traversal. Alt, Control or Command leave shortcuts alone.
pub(super) fn take_tab(e: &Engine, p: isize) -> R<Option<bool>> {
    access(e, p, |v| {
        if v.raw_type != 4 || v.key_code != 9 || v.modifiers & 14 != 0 {
            return None;
        }
        v.raw_type = 12;
        Some(v.modifiers & 1 != 0)
    })
}

/// GUIClip changes the coordinate space of the live event only. A scroll
/// wheel reports ticks, whereas a pointer delta is a displacement vector.
pub(super) fn remap_pointer(e: &Engine, matrix: glam::Mat4) -> R<()> {
    let p = e.bags()?.current_event;
    if p == 0 {
        return Ok(());
    }
    access(e, p, |v| {
        v.mouse = matrix.transform_point3(v.mouse.extend(0.)).truncate();
        if v.raw_type != 6 {
            v.delta = matrix.transform_vector3(v.delta.extend(0.)).truncate();
        }
    })
}

pub(super) fn current_pointer(e: &Engine) -> R<Option<Vec2>> {
    let p = e.bags()?.current_event;
    if p == 0 {
        return Ok(None);
    }
    access(e, p, |v| Some(v.mouse))
}

fn resolved_type(e: &Engine, p: isize) -> R<i32> {
    let ty = access(e, p, |v| v.raw_type)?;
    if e.bags()?.current_event == p && !super::state::gui(e)?.accepts_event(ty) {
        return Ok(11);
    }
    Ok(ty)
}

fn type_for_control(e: &Engine, p: isize, id: i32) -> R<Option<Value>> {
    let ty = resolved_type(e, p)?;
    let g = super::state::gui(e)?;
    let hidden = match ty {
        0 | 1 | 3 => g.hot != 0 && g.hot != id,
        4 | 5 => g.keyboard != 0 && g.keyboard != id,
        _ => false,
    };
    Ok(Some(Value::I32(if hidden { 11 } else { ty })))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    const BINDINGS: &str = "UnityEngine.EventIMGUIBindings";
    let split = e.managed_type_if_loaded(vm, BINDINGS).ok().flatten().is_some();
    if split {
        on(vm, e, BINDINGS, &["SetNativeEvent"], 1, true, |e, _, a| {
            e.bags()?.current_event = native_ptr(&a[0])?;
            Ok(None)
        });
        on(vm, e, BINDINGS, &["ResolveType"], 1, true, |e, _, a| {
            Ok(Some(Value::I32(resolved_type(e, native_ptr(&a[0])?)?)))
        });
        on(vm, e, BINDINGS, &["ResolveTypeForControl"], 2, true, |e, _, a| {
            type_for_control(e, native_ptr(&a[0])?, a[1].as_i32()?)
        });
    }
    on(vm, e, EVENT, &["Internal_Create"], 1, true, |e, _, a| {
        Ok(Some(Value::NativeInt(allocate(
            e,
            EventData::new(a[0].as_i32()?),
        )?)))
    });
    on(vm, e, EVENT, &["Internal_SetNativeEvent"], 1, true, |e, _, a| {
        e.bags()?.current_event = native_ptr(&a[0])?;
        Ok(None)
    });
    on(vm, e, EVENT, &["Internal_Destroy"], 1, true, |e, _, a| {
        destroy_event(e, native_ptr(&a[0])?)?;
        Ok(None)
    });
    on(vm, e, EVENT, &["Internal_Copy"], 1, true, |e, _, a| {
        let data = copy(e, native_ptr(&a[0])?)?;
        Ok(Some(Value::NativeInt(allocate(e, data)?)))
    });
    on(vm, e, EVENT, &["CopyFromPtr"], 1, false, |e, vm, a| {
        let data = copy(e, native_ptr(&a[1])?)?;
        access(e, ptr(vm, &a[0])?, |v| *v = data)?;
        Ok(None)
    });
    // 2017.4 exposes these as instance internal calls on the wrapper.
    on(vm, e, EVENT, &["Init"], 1, false, |e, vm, a| {
        let p = allocate(e, EventData::new(a[1].as_i32()?))?;
        vm.set_field(a[0].as_object()?, "m_Ptr", Value::NativeInt(p))?;
        Ok(None)
    });
    on(vm, e, EVENT, &["InitCopy"], 1, false, |e, vm, a| {
        let data = copy(e, ptr(vm, &a[1])?)?;
        let p = allocate(e, data)?;
        vm.set_field(a[0].as_object()?, "m_Ptr", Value::NativeInt(p))?;
        Ok(None)
    });
    on(vm, e, EVENT, &["Cleanup"], 0, false, |e, vm, a| {
        let p = ptr(vm, &a[0])?;
        e.bags()?.events.remove(&p);
        vm.set_field(a[0].as_object()?, "m_Ptr", Value::NativeInt(0))?;
        Ok(None)
    });

    on(vm, e, EVENT, &["Internal_Use"], 0, false, |e, vm, a| {
        access(e, ptr(vm, &a[0])?, |v| v.raw_type = 12)?;
        Ok(None)
    });
    // get_type additionally consults the current GUI context; rawType is
    // the event payload itself. Setting type changes that payload directly.
    on(vm, e, EVENT, &["set_type"], 1, false, |e, vm, a| {
        let ty = a[1].as_i32()?;
        access(e, ptr(vm, &a[0])?, |v| v.raw_type = ty)?;
        Ok(None)
    });
    // Event.type; GetTypeForControl hides mouse events from controls other
    // than the hot control and keyboard events from unfocused controls.
    if !split {
        on(vm, e, EVENT, &["get_type"], 0, false, |e, vm, a| {
            let p = ptr(vm, &a[0])?;
            Ok(Some(Value::I32(resolved_type(e, p)?)))
        });
        on(vm, e, EVENT, &["GetTypeForControl"], 1, false, |e, vm, a| {
            type_for_control(e, ptr(vm, &a[0])?, a[1].as_i32()?)
        });
    }
    on(vm, e, EVENT, &["get_rawType"], 0, false, |e, vm, a| {
        Ok(Some(Value::I32(access(e, ptr(vm, &a[0])?, |v| {
            v.raw_type
        })?)))
    });
    macro_rules! integer {
        ($field:ident, $name:literal, $ty:ty) => {{
            on(
                vm,
                e,
                EVENT,
                &[concat!("get_", $name)],
                0,
                false,
                |e, vm, a| {
                    Ok(Some(Value::I32(access(e, ptr(vm, &a[0])?, |v| {
                        i32::from(v.$field)
                    })?)))
                },
            );
            on(
                vm,
                e,
                EVENT,
                &[concat!("set_", $name)],
                1,
                false,
                |e, vm, a| {
                    let n = a[1].as_i32()? as $ty;
                    access(e, ptr(vm, &a[0])?, |v| v.$field = n)?;
                    Ok(None)
                },
            );
        }};
    }
    integer!(display_index, "displayIndex", i32);
    integer!(button, "button", i32);
    integer!(modifiers, "modifiers", i32);
    integer!(click_count, "clickCount", i32);
    integer!(pointer_type, "pointerType", i32);
    integer!(character, "character", u16);
    integer!(key_code, "keyCode", u16);
    integer!(key_code, "Internal_keyCode", u16);
    on(vm, e, EVENT, &["get_commandName"], 0, false, |e, vm, a| {
        let name = access(e, ptr(vm, &a[0])?, |v| v.command_name.clone())?;
        e.string(vm, &name)
    });
    on(vm, e, EVENT, &["set_commandName"], 1, false, |e, vm, a| {
        let name = if a[1].is_null() { String::new() } else { crate::native::text(vm, &a[1])? };
        access(e, ptr(vm, &a[0])?, |v| v.command_name = name)?;
        Ok(None)
    });
    on(vm, e, EVENT, &["get_pressure"], 0, false, |e, vm, a| {
        Ok(Some(Value::F32(access(e, ptr(vm, &a[0])?, |v| {
            v.pressure
        })?)))
    });
    on(vm, e, EVENT, &["set_pressure"], 1, false, |e, vm, a| {
        let value = crate::native::math::f32_arg(&a[1])?;
        access(e, ptr(vm, &a[0])?, |v| v.pressure = value)?;
        Ok(None)
    });
    for (getter, old_getter, setter, old_setter, delta) in [
        (
            "get_mousePosition_Injected",
            "Internal_GetMousePosition",
            "set_mousePosition_Injected",
            "INTERNAL_CALL_Internal_SetMousePosition",
            false,
        ),
        (
            "get_delta_Injected",
            "Internal_GetMouseDelta",
            "set_delta_Injected",
            "INTERNAL_CALL_Internal_SetMouseDelta",
            true,
        ),
    ] {
        on(
            vm,
            e,
            EVENT,
            &[getter, old_getter],
            1,
            false,
            move |e, vm, a| {
                let value = access(
                    e,
                    ptr(vm, &a[0])?,
                    |v| if delta { v.delta } else { v.mouse },
                )?;
                e.layouts.put_vec2(vm, &a[1], value)?;
                Ok(None)
            },
        );
        let write = move |e: &Engine, vm: &mut Runtime, a: &[Value]| {
            let value = e.layouts.vec2(vm, &a[1])?;
            access(e, ptr(vm, &a[0])?, |v| {
                if delta {
                    v.delta = value
                } else {
                    v.mouse = value
                }
            })?;
            Ok(None)
        };
        on(vm, e, EVENT, &[setter], 1, false, write);
        on(vm, e, EVENT, &[old_setter], 2, true, write);
    }
}

#[test]
fn clip_projection_moves_points_and_vectors_but_preserves_wheel_ticks() -> anyhow::Result<()> {
    let e = crate::native::session::empty_engine("", [120, 80]);
    let p = allocate(&e, EventData::new(0))?;
    e.bags()?.current_event = p;
    let m = glam::Mat4::from_translation(glam::Vec3::new(20., 10., 0.))
        * glam::Mat4::from_scale(glam::Vec3::new(2., 4., 1.));
    for (raw_type, expected) in [(3, Vec2::new(2., 3.)), (6, Vec2::new(4., 12.))] {
        let mouse = Vec2::new(30., 34.);
        let delta = Vec2::new(4., 12.);
        prime(
            &e,
            Delivery {
                raw_type,
                delta,
                ..Default::default()
            },
            mouse,
        )?;
        remap_pointer(&e, m.inverse())?;
        assert_eq!(current_pointer(&e)?, Some(Vec2::new(5., 6.)));
        assert_eq!(copy(&e, p)?.delta, expected);
        remap_pointer(&e, m)?;
        assert_eq!(current_pointer(&e)?, Some(mouse));
        assert_eq!(copy(&e, p)?.delta, delta);
    }
    Ok(())
}

#[test]
fn delivered_modifiers_follow_held_keys_and_each_key_transition() -> anyhow::Result<()> {
    use crysirror_core::service::{InputFrame, buttons};
    let e = crate::native::session::empty_engine("", [100, 80]);
    let p = allocate(&e, EventData::new(0))?;
    e.bags()?.current_event = p;
    let deliver = |raw_type, key| -> R<i32> {
        prime(
            &e,
            Delivery {
                raw_type,
                key,
                ..Default::default()
            },
            Vec2::ZERO,
        )?;
        Ok(copy(&e, p)?.modifiers)
    };
    e.input()?.receive(
        InputFrame {
            buttons_down: buttons::SHIFT | buttons::CTRL | buttons::ALT,
            ..Default::default()
        },
        80.,
    );
    assert_eq!(deliver(0, 0)?, 7);
    assert_eq!(deliver(4, 13)?, 7);
    assert!(!activates_control(&e)?);
    assert_eq!(deliver(4, 282)?, 7 | 64);
    assert_eq!(deliver(5, 304)?, 6);
    e.input()?.receive(InputFrame::default(), 80.);
    assert_eq!(deliver(4, 303)?, 1);
    assert_eq!(deliver(5, 303)?, 0);
    assert_eq!(deliver(4, 271)?, 16);
    assert!(activates_control(&e)?);
    e.input()?.keys.extend([303, 304, 305, 307, 309]);
    assert_eq!(deliver(5, 304)?, 15);
    assert_eq!(deliver(3, 0)?, 15);
    assert_eq!(deliver(4, 32)?, 15);
    assert!(!activates_control(&e)?);
    Ok(())
}
