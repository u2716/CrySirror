// SPDX-License-Identifier: MPL-2.0
//! The Win32 owner thread drains the system menu outside the window procedure.
#![allow(unsafe_code)]
use std::ffi::{CStr, c_char, c_void};

unsafe extern "C" {
    fn cs_host_install(hwnd: isize) -> i32;
    fn cs_host_remove(hwnd: isize);
    fn cs_host_poll(hwnd: isize) -> *const c_char;
    fn cs_host_reveal(folder: *const u16) -> i32;
    fn cs_host_restart() -> i32;
    fn cs_tool_message(message: *const c_void) -> i32;
}

pub fn install(hwnd: isize) {
    // SAFETY: the caller owns this winit window on the event thread.
    if unsafe { cs_host_install(hwnd) } == 0 {
        log::warn!("CrySirror system menu unavailable");
    }
}

pub fn remove(hwnd: isize) {
    // SAFETY: removal checks for a live subclass before touching its state.
    unsafe { cs_host_remove(hwnd) }
}

pub fn poll(hwnd: isize) -> Option<&'static str> {
    // SAFETY: the subclass returns only static, NUL-terminated command IDs.
    unsafe {
        let id = cs_host_poll(hwnd);
        if id.is_null() {
            None
        } else {
            CStr::from_ptr(id).to_str().ok()
        }
    }
}

pub fn restart_confirmed() -> bool {
    // SAFETY: invoked from the main thread outside message dispatch.
    unsafe { cs_host_restart() != 0 }
}

pub fn tool_message(msg: *const c_void) -> bool {
    // SAFETY: winit lends the MSG until the message hook returns.
    !msg.is_null() && unsafe { cs_tool_message(msg) != 0 }
}

pub fn reveal(dir: &std::path::Path) -> anyhow::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    std::fs::create_dir_all(dir)?;
    let path = std::path::absolute(dir)?;
    let folder: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: ShellExecute borrows this NUL-terminated absolute path synchronously.
    anyhow::ensure!(
        unsafe { cs_host_reveal(folder.as_ptr()) } != 0,
        "could not open save folder"
    );
    Ok(())
}

pub fn error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
    let text: Vec<_> = message.encode_utf16().chain([0]).collect();
    // SAFETY: MessageBox copies the title and message during the modal call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            windows_sys::w!("CrySirror"),
            MB_ICONERROR,
        );
    }
}
