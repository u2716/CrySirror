//! Sheets on the game window. They do not block the event loop.
use block2::RcBlock;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSApplication, NSModalResponse, NSWindow};
use objc2_foundation::NSString;
use std::sync::atomic::{AtomicBool, Ordering};

static CONFIRMED: AtomicBool = AtomicBool::new(false);

fn sheet(title: &str, text: &str) -> Option<(Retained<NSAlert>, Retained<NSWindow>)> {
    let main = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(main);
    let window = app.mainWindow().or_else(|| app.keyWindow())?;
    // One question at a time.
    if window.attachedSheet().is_some() {
        return None;
    }
    let alert = NSAlert::new(main);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    Some((alert, window))
}

pub fn show(title: &str, text: &str) {
    match sheet(title, text) {
        Some((alert, window)) => alert.beginSheetModalForWindow_completionHandler(&window, None),
        None => log::warn!("{title}: {text}"),
    }
}

/// Asks before a restart; `restart_confirmed` reports a yes.
pub fn ask_restart() {
    let text = "Progress since the last save will be lost.";
    if let Some((alert, window)) = sheet("Restart the game?", text) {
        alert.addButtonWithTitle(&NSString::from_str("Restart"));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        let answer = RcBlock::new(|response: NSModalResponse| {
            CONFIRMED.store(response == NSAlertFirstButtonReturn, Ordering::Relaxed);
        });
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&answer));
    }
}

pub fn restart_confirmed() -> bool {
    CONFIRMED.swap(false, Ordering::Relaxed)
}
