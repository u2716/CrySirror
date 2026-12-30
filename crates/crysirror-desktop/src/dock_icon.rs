//! Name and Dock icon of a player started as a plain executable.
//!
//! An app bundle names both in `Info.plist`; without one macOS shows the
//! executable's file name and a generic icon.
use objc2::{AnyThread, MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::{NSData, NSProcessInfo, ns_string};

const ICON: &[u8] = include_bytes!("../../../icon/png/crysirror-512.png");

fn bundled() -> bool {
    std::env::current_exe().is_ok_and(|path| {
        path.parent()
            .is_some_and(|dir| dir.ends_with("Contents/MacOS"))
    })
}

/// The engine's icon.
pub fn image() -> Option<Retained<NSImage>> {
    NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(ICON))
}

/// Registers the fixed name `CrySirror` for the menu bar and the Dock, whatever
/// the executable is called. macOS has no public call for this, so the system
/// library is asked for it by name; without it the file name stays. Call before
/// the event loop runs: the Dock keeps the name it first sees.
#[allow(unsafe_code)]
pub fn set_name() {
    use core_foundation::{base::TCFType, string::{CFString, CFStringRef}};
    use std::ffi::{CStr, c_char, c_int, c_void};
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
    type CurrentApp = unsafe extern "C" fn() -> *const c_void;
    type SetItem = unsafe extern "C" fn(
        c_int,
        *const c_void,
        CFStringRef,
        CFStringRef,
        *mut *const c_void,
    ) -> c_int;
    /// Every loaded library.
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
    /// The login session of the caller.
    const CURRENT_SESSION: c_int = -2;

    if bundled() {
        return;
    }
    NSProcessInfo::processInfo().setProcessName(ns_string!("CrySirror"));
    // SAFETY: the names are C strings; each symbol is checked before use and
    // has the type LaunchServices gives it. The key is a constant string object,
    // and both strings outlive the call.
    unsafe {
        let find = |name: &CStr| dlsym(RTLD_DEFAULT, name.as_ptr());
        let current = find(c"_LSGetCurrentApplicationASN");
        let set = find(c"_LSSetApplicationInformationItem");
        let key = find(c"_kLSDisplayNameKey").cast::<CFStringRef>();
        if current.is_null() || set.is_null() || key.is_null() {
            log::warn!("application name cannot be set on this macOS");
            return;
        }
        let current: CurrentApp = std::mem::transmute(current);
        let set: SetItem = std::mem::transmute(set);
        let app = current();
        if app.is_null() {
            log::warn!("application is not registered yet; its name stays");
            return;
        }
        let name = CFString::from_static_string("CrySirror");
        let status = set(CURRENT_SESSION, app, *key, name.as_concrete_TypeRef(), std::ptr::null_mut());
        if status != 0 {
            log::warn!("set application name: status {status}");
        }
    }
}

/// Call once the application has finished launching.
#[allow(unsafe_code)]
pub fn install() {
    if bundled() {
        return;
    }
    let Some(main) = MainThreadMarker::new() else {
        log::warn!("Dock icon needs the main thread");
        return;
    };
    let Some(image) = image() else {
        log::warn!("Dock icon could not be decoded");
        return;
    };
    // SAFETY: this is the main thread, and the image is a valid object that
    // the application retains.
    unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
}
