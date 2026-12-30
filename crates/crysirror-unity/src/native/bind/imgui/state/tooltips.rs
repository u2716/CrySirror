// SPDX-License-Identifier: MPL-2.0
//! GUI.DoLabel and the button grid already perform the hover test. A label
//! passes the initial mouse position as a zero-area Rect, a grid the cell.
use super::{R, Runtime, Shared, Value, boolean, gui, on};
use crate::native::text;

const GUI: &str = "UnityEngine.GUI";
const STYLE: &str = "UnityEngine.GUIStyle";

#[derive(Default)]
pub(super) struct Tooltips {
    current: String,
    mouse: Option<(String, [f32; 4])>,
    previous: Option<String>,
}

impl Tooltips {
    pub(super) fn advance(&mut self, consecutive: bool) {
        // DoLabel queries IsTooltipActive before re-submitting the hovered
        // label. Preserve that identity for one frame, without re-publishing
        // a stale tooltip if the control has disappeared.
        self.previous = self.mouse.take().filter(|_| consecutive).map(|(s, _)| s);
        self.current.clear();
    }

    fn active(&self, label: &str) -> bool {
        !label.is_empty()
            && self
                .mouse
                .as_ref()
                .map(|(s, _)| s.as_str())
                .or(self.previous.as_deref())
                == Some(label)
    }

    fn hover(&mut self, label: String, rect: [f32; 4]) {
        self.current.clone_from(&label);
        self.mouse = (!label.is_empty()).then_some((label, rect));
        self.previous = None;
    }
}

fn label(vm: &Runtime, v: &Value) -> R<String> {
    if v.is_null() {
        Ok(String::new())
    } else {
        text(vm, v)
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, GUI, &["Internal_GetTooltip"], 0, true, |e, vm, _| {
        let value = gui(e)?.tooltips.current.clone();
        e.string(vm, &value)
    });
    on(
        vm,
        e,
        GUI,
        &["Internal_GetMouseTooltip"],
        0,
        true,
        |e, vm, _| {
            let value = gui(e)?.tooltips.mouse.as_ref().map(|(s, _)| s.clone());
            match value {
                Some(s) => e.string(vm, &s),
                None => Ok(Some(Value::Null)),
            }
        },
    );
    on(vm, e, GUI, &["Internal_SetTooltip"], 1, true, |e, vm, a| {
        let value = label(vm, &a[0])?;
        gui(e)?.tooltips.current = value;
        Ok(None)
    });
    on(vm, e, STYLE, &["IsTooltipActive"], 1, true, |e, vm, a| {
        let value = label(vm, &a[0])?;
        Ok(boolean(gui(e)?.tooltips.active(&value)))
    });
    // The old instance wrapper forwards its GUIStyle as the first argument.
    // Later wrappers are static and pass only the string and Rect.
    for (name, start) in [
        ("INTERNAL_CALL_SetMouseTooltip", 1),
        ("INTERNAL_CALL_SetMouseTooltip", 0),
        ("SetMouseTooltip_Injected", 0),
    ] {
        on(vm, e, STYLE, &[name], start + 2, true, move |e, vm, a| {
            let value = label(vm, &a[start])?;
            let rect = e.layouts.rect(vm, &a[start + 1])?;
            gui(e)?.tooltips.hover(value, rect);
            Ok(None)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{bind, session};

    #[test]
    fn hover_is_local_to_each_gui_and_survives_only_consecutive_passes() -> anyhow::Result<()> {
        let a = session::empty_engine("", [320, 180]);
        let b = session::empty_engine("", [320, 180]);
        let anchor = [12., 7., 0., 0.];
        gui(&a)?.tooltips.hover("label".into(), anchor);
        assert!(!gui(&b)?.tooltips.active("label"));
        assert!(gui(&a)?.tooltips.active("label"));
        assert_eq!(gui(&a)?.tooltips.mouse.as_ref().unwrap().1, anchor);
        a.clock.lock().unwrap().frame += 1;
        assert!(gui(&a)?.tooltips.active("label"));
        assert!(gui(&a)?.tooltips.current.is_empty());
        gui(&a)?.tooltips.hover("cell".into(), [5., 6., 8., 9.]);
        assert!(!gui(&a)?.tooltips.active("label"));
        assert!(gui(&a)?.tooltips.active("cell"));
        a.clock.lock().unwrap().frame += 2;
        assert!(!gui(&a)?.tooltips.active("cell"));
        Ok(())
    }

    #[test]
    #[ignore = "requires original Mono IMGUI with GUIStyle.IsTooltipActive"]
    fn original_tooltip_repaint_and_override() -> anyhow::Result<()> {
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        for module in ["SharedInternals", "Core", "TextRendering", "IMGUI"] {
            vm.load_assembly(&std::fs::read(
                dir.join(format!("UnityEngine.{module}Module.dll")),
            )?)?;
        }
        let e = session::empty_engine(&version, [320, 180]);
        bind::install(&mut vm, &e);
        let asm = e.managed_type(&vm, STYLE)?.assembly;
        let tooltip = e.string(&mut vm, "hover")?.unwrap();
        let _root = vm.root(tooltip.as_object()?)?;
        let rect = e.layouts.new_rect(&mut vm, [22., 31., 0., 0.])?;
        vm.invoke_static(asm, STYLE, "SetMouseTooltip", &[tooltip.clone(), rect])?;
        let active = |vm: &mut Runtime| {
            vm.invoke_static(
                asm,
                STYLE,
                "IsTooltipActive",
                std::slice::from_ref(&tooltip),
            )
        };
        assert_eq!(active(&mut vm)?, boolean(true));
        let other = e.string(&mut vm, "override")?.unwrap();
        vm.invoke_static(asm, GUI, "set_tooltip", &[other])?;
        let value = vm.invoke_static(asm, GUI, "get_tooltip", &[])?.unwrap();
        assert_eq!(text(&vm, &value)?, "override");
        let value = vm
            .invoke_static(asm, GUI, "get_mouseTooltip", &[])?
            .unwrap();
        assert_eq!(text(&vm, &value)?, "hover");
        e.clock.lock().unwrap().frame += 1;
        assert_eq!(active(&mut vm)?, boolean(true));
        e.clock.lock().unwrap().frame += 1;
        assert_eq!(active(&mut vm)?, boolean(false));
        Ok(())
    }
}
