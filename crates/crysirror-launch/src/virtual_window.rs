// SPDX-License-Identifier: MPL-2.0
//! Explicit offscreen presenter observations, without consulting a native window.
//! The virtual monitor is fixed at 1920×1080; its undecorated surface starts at
//! the project canvas size. UI requests are applied at the next host tick, so a
//! VM still waits for a presenter observation rather than acknowledging itself.
use crysirror_core::service::{DisplayInfo, WindowGeometry};
use crysirror_runtime::Runtime;

pub struct VirtualWindow {
    windowed_size: [u32; 2],
    windowed_position: [i32; 2],
    fullscreen: bool,
    visible: bool,
    minimized: bool,
    foreground: bool,
}

impl VirtualWindow {
    const SCREEN: [u32; 2] = [1920, 1080];

    pub fn new(canvas: [u32; 2]) -> Self {
        Self {
            windowed_size: canvas,
            windowed_position: [0, 0],
            fullscreen: false,
            visible: true,
            minimized: false,
            foreground: true,
        }
    }

    /// Publish before bootstrap as well as before every admitted host tick.
    pub fn publish(&self, rt: &mut Runtime) {
        let (size, position) = if self.fullscreen {
            (Self::SCREEN, [0, 0])
        } else {
            (self.windowed_size, self.windowed_position)
        };
        rt.host.display = Some(DisplayInfo {
            screen: Self::SCREEN,
            work: [0, 0, Self::SCREEN[0] as i32, Self::SCREEN[1] as i32],
        });
        rt.host.window_dpi = Some([96;2]);
        rt.host.window_geometry = Some(WindowGeometry {
            inner_size: size,
            outer_size: size,
            outer_position: Some(position),
        });
        rt.host.window_fullscreen = Some(self.fullscreen);
        rt.host.window_focused = Some(self.focused());
        rt.host.window_minimized = Some(self.minimized);
        rt.host.window_maximized = Some(false);
        rt.host.engine.ui.pointer_surface = size;
    }

    /// The previous VM tick owns these requests; the presenter applies them
    /// before the next observation. Window style does not introduce fictitious
    /// OS borders into this explicitly undecorated virtual surface.
    pub fn begin_tick(&mut self, rt: &mut Runtime) {
        let ui = &mut rt.host.engine.ui;
        // A virtual surface has no OS gesture loop; consume the one-shot
        // requests without claiming a physical drag or IME presentation.
        ui.window_requests.drag.take();
        ui.window_requests.reset_shape.take();
        ui.window_requests.ime_cursor_area.take();
        if let Some((_, fullscreen)) = ui.fullscreen {
            self.fullscreen = fullscreen;
        }
        if let Some((_, size)) = ui.window_requests.size.take() {
            self.windowed_size = size;
        }
        if let Some((_, position)) = ui.window_requests.position.take() {
            self.windowed_position = position;
        }
        self.apply_visibility(&mut ui.window_requests);
        self.publish(rt);
    }

    fn focused(&self) -> bool {
        self.visible && !self.minimized && self.foreground
    }

    fn apply_visibility(&mut self, requests: &mut crysirror_scene::ui::window_requests::WindowRequests) {
        if let Some((_, visible)) = requests.visible.take() {
            self.visible = visible;
        }
        if let Some((_, minimized)) = requests.minimized.take() {
            self.minimized = minimized;
        }
        // There is no external z-order in this presenter. Explicit release
        // keeps the game visible and unfocused until it requests activation.
        if let Some((_, activate)) = requests.foreground.take() {
            if !activate || (self.visible && !self.minimized) {
                self.foreground = activate;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::state::ClientId;
    use crysirror_scene::ui::{UiCommand, UiSystem};
    use serde_json::json;

    #[test]
    fn foreground_commands_are_one_shot_and_independent_of_visibility() {
        let mut ui = UiSystem::default();
        let mut window = VirtualWindow::new([800, 600]);
        let release: UiCommand = serde_json::from_value(json!({
            "op": "set_window_foreground", "foreground": false
        })).unwrap();
        ui.apply_batch(ClientId(7), &[release]).unwrap();
        assert_eq!(ui.window_requests.foreground, Some((7, false)));
        assert!(window.focused());
        window.apply_visibility(&mut ui.window_requests);
        assert_eq!(ui.window_requests.foreground, None);
        assert!(window.visible && !window.minimized && !window.focused());
        window.apply_visibility(&mut ui.window_requests);
        assert!(!window.focused());

        let activate: UiCommand = serde_json::from_value(json!({
            "op": "set_window_foreground", "foreground": true
        })).unwrap();
        ui.apply_batch(ClientId(7), &[activate]).unwrap();
        window.apply_visibility(&mut ui.window_requests);
        assert!(window.focused());
    }

    #[test]
    fn denied_virtual_activation_does_not_wait_for_restore() {
        let mut window = VirtualWindow::new([800, 600]);
        let mut ui = UiSystem::default();
        let r = &mut ui.window_requests;
        r.foreground = Some((7, false));
        window.apply_visibility(r);
        for (visible, minimized) in [(false, false), (true, true)] {
            r.visible = Some((7, visible));
            r.minimized = Some((7, minimized));
            r.foreground = Some((7, true));
            window.apply_visibility(r);
            assert!(!window.focused());
            r.visible = Some((7, true));
            r.minimized = Some((7, false));
            window.apply_visibility(r);
            assert!(!window.focused());
        }
    }
}
