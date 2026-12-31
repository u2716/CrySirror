// SPDX-License-Identifier: MPL-2.0
//! One foreground request from the game window owner. Never synthesize input,
//! attach to other event queues or treat a request as an observed focus change.
use winit::window::Window;

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub(super) fn request(window: &Window, activate: bool) {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            GW_HWNDNEXT, GetForegroundWindow, GetWindow, SetForegroundWindow,
        },
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = window.window_handle() else {
        log::warn!("foreground request requires a live game window");
        return;
    };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        log::warn!("foreground request requires a Win32 game window");
        return;
    };
    let game = raw.hwnd.get() as HWND;
    // SAFETY: the window handle is borrowed on its owning UI thread. All
    // handles stay in this call. User32 validates the z-order successor and
    // may refuse the activation, which is never retried or forced.
    unsafe {
        if (GetForegroundWindow() == game) == activate {
            return;
        }
        let target = if activate {
            game
        } else {
            GetWindow(game, GW_HWNDNEXT)
        };
        if !target.is_null() && SetForegroundWindow(target) == 0 {
            log::debug!("Windows declined the game foreground request");
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) fn request(window: &Window, activate: bool) {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    if !activate {
        log::warn!("switching to the next foreground window is unsupported on this presenter");
        return;
    }
    let Ok(handle) = window.window_handle() else {
        log::warn!("foreground request requires a live game window");
        return;
    };
    // winit 0.30 implements focus_window as an empty method on Wayland.
    if !matches!(
        handle.as_raw(),
        RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_) | RawWindowHandle::AppKit(_)
    ) {
        log::warn!("foreground activation is unsupported on this presenter");
        return;
    }
    if window.has_focus()
        || window.is_minimized() == Some(true)
        || window.is_visible() == Some(false)
    {
        return;
    }

    #[cfg(target_os = "macos")]
    {
        // winit 0.30 uses activateIgnoringOtherApps(true). Never make that
        // call across applications. Ask AppKit for cooperative activation
        // instead and leave focus reporting to the window event loop.
        let Some(main) = objc2::MainThreadMarker::new() else {
            log::warn!("foreground request requires the AppKit main thread");
            return;
        };
        let app = objc2_app_kit::NSApplication::sharedApplication(main);
        if !app.isActive() {
            if objc2::available!(macos = 14.0) {
                app.activate();
            } else {
                #[allow(deprecated)]
                app.activateIgnoringOtherApps(false);
            }
            return;
        }
    }
    window.focus_window();
}
