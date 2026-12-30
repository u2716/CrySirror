// SPDX-License-Identifier: MPL-2.0
//! Main-thread bridge to the native performance panel.
#![allow(unsafe_code)]

use std::ffi::{CString, c_char};

unsafe extern "C" {
    fn cs_debug_show(
        engine: *const c_char,
        gpu: *const c_char,
        backend: *const c_char,
        width: u32,
        height: u32,
        window_width: u32,
        window_height: u32,
    );
    fn cs_debug_presented(width: u32, height: u32, window_width: u32, window_height: u32);
    fn cs_debug_configure(immediate: bool) -> bool;
    fn cs_debug_take_controls(sync: *mut bool, quarters: *mut u32) -> bool;
    fn cs_debug_close();
}

fn mode(sync: bool) -> wgpu::PresentMode {
    if sync {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::Immediate
    }
}

pub fn configure(modes: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    // SAFETY: the main thread owns the panel and its current session settings.
    mode(unsafe { cs_debug_configure(modes.contains(&wgpu::PresentMode::Immediate)) })
}

pub fn take_controls() -> Option<(wgpu::PresentMode, u32)> {
    let (mut sync, mut quarters) = (true, 4);
    // SAFETY: the event loop lends both outputs for this synchronous call only.
    if unsafe { cs_debug_take_controls(&mut sync, &mut quarters) } {
        Some((mode(sync), quarters))
    } else {
        None
    }
}

pub fn show(engine: &str, gpu: &str, backend: &str, canvas: [u32; 2], window: [u32; 2]) {
    let [engine, gpu, backend] =
        [engine, gpu, backend].map(|s| CString::new(s).unwrap_or_default());
    // SAFETY: The panel copies the three strings during this main-thread menu action.
    unsafe {
        cs_debug_show(
            engine.as_ptr(),
            gpu.as_ptr(),
            backend.as_ptr(),
            canvas[0],
            canvas[1],
            window[0],
            window[1],
        );
    }
}

pub fn presented([w, h]: [u32; 2], [ww, wh]: [u32; 2]) {
    // SAFETY: the event-loop thread reports only a completed present and pixel sizes.
    unsafe { cs_debug_presented(w, h, ww, wh) }
}

pub fn close() {
    // SAFETY: called after the main event loop returns, including on restart.
    unsafe { cs_debug_close() }
}
