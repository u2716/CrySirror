// SPDX-License-Identifier: MPL-2.0
//! The remaining IMGUI engine services: windows (drawn with their style and
//! title, then run inside their clip), window/screen point mapping and
//! the UIElements container hooks. The GUI debugger
//! (an editor tool) and the editor-only toggles record nothing.
use super::{Engine, R, Shared, draw, on, state::gui};
use crate::native::math::{boolean, put};
use crysirror_dotnet::clr::{Runtime, Value};
use glam::Vec3;
#[cfg(test)]
use glam::Vec2;

mod windows;

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    const G: &str = "UnityEngine.GUI";
    windows::install(vm, e);
    on(vm, e, G, &["InitializeGUIClipTexture"], 0, true, |_, _, _| Ok(None));
    on(vm, e, G, &["Internal_Concatenate"], 2, true, |_, vm, a| {
        // Each GUIContent can end or begin partway through a surrogate pair.
        let mut out = super::font::content_text(vm, &a[0])?;
        out.extend(super::font::content_text(vm, &a[1])?);
        Ok(Some(Value::Object(vm.string_utf16(out)?)))
    });

    const L: &str = "UnityEngine.GUILayoutUtility";
    on(vm, e, L, &["GetWindowsBounds_Injected", "INTERNAL_CALL_GetWindowsBounds"], 1, true, |e, vm, a| {
        let s = crate::native::bind::core::screen_size(e);
        e.layouts.put_rect(vm, &a[0], [0.0, 0.0, s.x, s.y])?;
        Ok(None)
    });
    on(vm, e, L, &["Internal_GetWindowRect_Injected", "INTERNAL_CALL_Internal_GetWindowRect"], 2, true, |e, vm, a| {
        let r = {
            let g = gui(e)?;
            let key = g.window_key(a[0].as_i32()?);
            g.windows.get(&key).copied().ok_or_else(|| super::host(format!("GUILayout window {key:?} has no client rectangle")))?
        };
        e.layouts.put_rect(vm, &a[1], r)?;
        Ok(None)
    });
    on(vm, e, L, &["Internal_MoveWindow_Injected", "INTERNAL_CALL_Internal_MoveWindow"], 2, true, |e, vm, a| {
        let r = e.layouts.rect(vm, &a[1])?;
        let id = a[0].as_i32()?;
        let mut g = gui(e)?;
        let key = g.window_key(id);
        g.windows.insert(key, r);
        g.moved_windows.insert(key, r);
        Ok(None)
    });

    const U: &str = "UnityEngine.GUIUtility";
    on(vm, e, U, &["Internal_ExitGUI", "UpdateUndoName"], 0, true, |_, _, _| Ok(None));
    on(vm, e, U, &["BeginContainerFromOwner", "BeginContainer", "SetDidGUIWindowsEatLastEvent"], 1, true, |_, _, _| Ok(None));
    on(vm, e, U, &["Internal_GetBuiltinSkin"], 1, true, |e, vm, _| draw::default_skin(e, vm).map(Some));
    on(vm, e, U, &["GetChanged"], 0, true, |e, _, _| Ok(boolean(gui(e)?.changed)));
    on(vm, e, U, &["SetChanged"], 1, true, |e, _, a| {
        gui(e)?.changed = a[0].as_i32()? != 0;
        Ok(None)
    });
    on(vm, e, U, &["get_textFieldInput"], 0, true, |_, _, _| Ok(boolean(false)));
    on(vm, e, U, &["Internal_GetPixelsPerPoint"], 0, true, |_, _, _| Ok(Some(Value::F32(1.0))));
    on(vm, e, U, &["get_manualTex2SRGBEnabled"], 0, true, |e, _, _| Ok(boolean(gui(e)?.manual_srgb)));
    on(vm, e, U, &["set_manualTex2SRGBEnabled"], 1, true, |e, _, a| {
        gui(e)?.manual_srgb = a[0].as_i32()? != 0;
        Ok(None)
    });
    // GUIUtility.GUIToScreenPoint applies the GUI pixel offset after
    // UnclipToWindow. The inverse removes it before ClipToWindow.
    for (name, sign) in [("InternalScreenToWindowPoint_Injected", -1.), ("InternalWindowToScreenPoint_Injected", 1.)] {
        on(vm, e, U, &[name], 2, true, move |e, vm, a| {
            let p = e.layouts.vec2(vm, &a[0])? + gui(e)?.screen_point_offset * sign;
            e.layouts.put_vec2(vm, &a[1], p)?;
            Ok(None)
        });
    }
    on(vm, e, U, &["Internal_MultiplyPoint_Injected"], 3, true, |e, vm, a| {
        let p = e.layouts.vec3(vm, &a[0])?;
        let m = e.layouts.mat4(vm, &a[1])?;
        e.layouts.put_vec3(vm, &a[2], m.transform_point3(p))?;
        Ok(None)
    });
    on(vm, e, U, &["get_s_EditorScreenPointOffset_Injected"], 1, true, |e, vm, a| {
        let offset = gui(e)?.screen_point_offset;
        e.layouts.put_vec2(vm, &a[0], offset)?;
        Ok(None)
    });
    on(vm, e, U, &["set_s_EditorScreenPointOffset_Injected"], 1, true, |e, vm, a| {
        gui(e)?.screen_point_offset = e.layouts.vec2(vm, &a[0])?;
        Ok(None)
    });

    const D: &str = "UnityEngine.GUIDebugger";
    on(vm, e, D, &["LogEndProperty", "LogLayoutEndGroup"], 0, true, |_, _, _| Ok(None));
    on(vm, e, D, &["LogBeginProperty_Injected", "LogLayoutEntry_Injected"], 3, true, |_, _, _| Ok(None));
    on(vm, e, D, &["LogLayoutGroupEntry_Injected"], 4, true, |_, _, _| Ok(None));
    on(vm, e, D, &["LogLayoutEntry_Injected"], 6, true, |_, _, _| Ok(None));
    on(vm, e, D, &["LogLayoutGroupEntry_Injected"], 7, true, |_, _, _| Ok(None));

    const EV: &str = "UnityEngine.Event";
    super::event::queue::install(vm, e);
    on(vm, e, EV, &["InitPtr"], 1, false, |_, vm, a| {
        vm.set_field(a[0].as_object()?, "m_Ptr", a[1].clone())?;
        Ok(None)
    });
    let _ = (put, Vec3::ZERO);
}

#[test]
#[ignore = "requires GuiWindow.cs compiled against original player modules"]
fn original_imgui_window_layout_and_callback() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    let mut vm = Runtime::with_game_config(Default::default());
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    for name in ["mscorlib", "netstandard", "Unity.Scripting", "UnityEngine.SharedInternalsModule",
        "UnityEngine.ManagedKernelModule", "UnityEngine.ScriptingModule", "UnityEngine.CoreModule",
        "UnityEngine.TextRenderingModule", "UnityEngine.UICommonModule", "UnityEngine.IMGUIModule"] {
        let file = dir.join(format!("{name}.dll"));
        if file.is_file() {
            vm.load_assembly(&std::fs::read(file)?)?;
        }
    }
    let asm = vm.load_assembly(&std::fs::read(std::env::var("GUI_WINDOW_HARNESS")?)?)?;
    let e = session::empty_engine_for_target(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?, [640, 360], Some(24),
    );
    bind::install(&mut vm, &e);
    // The standalone module harness has no serialized player resources.
    // Supply an actual GUISkin before BeginGUI requests the default skin.
    let skin = vm.invoke_static(asm, "GuiWindowProbe", "MakeSkin", &[])?.unwrap();
    e.bags()?.default_skin = Some(vm.root(skin.as_object()?)?);
    let ty = e.managed_type(&vm, "UnityEngine.Event")?;
    let event_method = |vm: &Runtime, name, arity| {
        vm.find_method(ty.assembly, "UnityEngine.Event", name, arity)
    };
    if let Ok(enqueue) = event_method(&vm, "QueueEvent", 1) {
        // Exercise the real managed Event.current and Use inside BeginGUI,
        // after mutating the source of the enqueued KeyDown.
        let input = Value::Object(vm.new_object(&ty)?);
        let _root = vm.root(input.as_object()?)?;
        vm.invoke(event_method(&vm, ".ctor", 0)?, &[input.clone()])?;
        vm.invoke(event_method(&vm, "set_type", 1)?, &[input.clone(), Value::I32(4)])?;
        vm.invoke(event_method(&vm, "set_keyCode", 1)?, &[input.clone(), Value::I32(97)])?;
        vm.invoke(enqueue, &[input.clone()])?;
        vm.invoke(event_method(&vm, "set_keyCode", 1)?, &[input, Value::I32(98)])?;
        let mut events = Vec::new();
        draw::test_hooks::layout_and_repaint(&e, &mut vm, &mut |_, vm| {
            let current = vm.invoke(event_method(vm, "get_current", 0)?, &[])?.unwrap();
            let args = std::slice::from_ref(&current);
            let get = event_method(vm, "get_type", 0)?;
            let kind = vm.invoke(get.clone(), args)?.unwrap().as_i32()?;
            events.push(kind);
            if kind == 4 {
                assert_eq!(vm.invoke(event_method(vm, "get_keyCode", 0)?, args)?, Some(Value::I32(97)));
                vm.invoke(event_method(vm, "Use", 0)?, args)?;
                assert_eq!(vm.invoke(get, args)?, Some(Value::I32(12)));
            }
            Ok(())
        })?;
        assert_eq!(events, [8, 4, 8, 7]);
        assert_eq!(vm.invoke(event_method(&vm, "GetEventCount", 0)?, &[])?, Some(Value::I32(0)));
    }
    let paint = vm.find_method(asm, "GuiWindowProbe", "Paint", 0)?;
    let mut calls = Vec::new();
    draw::test_hooks::layout_and_repaint(&e, &mut vm, &mut |e, vm| {
        let value = vm.invoke(paint.clone(), &[])?.expect("paint result");
        calls.push(value.as_i32()?);
        assert!(gui(e)?.clips.is_empty());
        Ok(())
    })?;
    assert_eq!(calls, [12, 1212]);
    let g = gui(&e)?;
    let mut corners = Vec::new();
    for poly in g.presented.iter().flat_map(|draw| &draw.polys) {
        let min = poly.iter().fold(Vec2::splat(f32::MAX), |p, v| p.min(v.p));
        let max = poly.iter().fold(Vec2::splat(f32::MIN), |p, v| p.max(v.p));
        if (max - min - Vec2::new(11., 7.)).length() < 0.01 {
            corners.push((min.x.round() as i32, (360. - max.y).round() as i32));
        }
    }
    assert_eq!(corners, [(13, 45), (173, 65)]);
    Ok(())
}
