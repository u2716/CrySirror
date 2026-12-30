//! Embeds the Windows player icon and names the macOS player.
//! The menu bar shows the executable's file name
//! unless the program carries an `Info.plist`; outside an app bundle that is a
//! section of the executable.
//!
//! The About panel also shows the commit the player was built from.
use std::{path::Path, process::Command};

/// Trimmed output of git in this folder; nothing outside a checkout.
fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

fn main() {
    let commit = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    println!("cargo::rustc-env=CRYSIRROR_COMMIT={commit}");
    // The log of HEAD grows with every commit, checkout and reset.
    for name in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", name]).filter(|path| Path::new(path).exists()) {
            println!("cargo::rerun-if-changed={path}");
        }
    }
    let os = std::env::var("CARGO_CFG_TARGET_OS").expect("cargo sets the target OS");
    if os == "windows" {
        println!("cargo::rerun-if-changed=windows");
        cc::Build::new()
            .files(["windows/host.c", "windows/unpack.c", "windows/debug.c"])
            .flag_if_supported("/utf-8")
            .compile("crysirror_windows_tools");
        for lib in ["user32", "gdi32", "comctl32", "ole32", "shell32", "uuid", "psapi", "pdh"] {
            println!("cargo::rustc-link-lib={lib}");
        }
        const ICON: &str = "../../icon/windows/crysirror.ico";
        println!("cargo::rerun-if-changed={ICON}");
        winresource::WindowsResource::new()
            .set_icon(ICON)
            .set("ProductName", "CrySirror")
            .set("FileDescription", "CrySirror")
            .compile_for("crysirror")
            .expect("compile the CrySirror executable icon");
    }
    if os == "linux" {
        println!("cargo::rerun-if-changed=linux");
        let gtk = pkg_config::probe_library("gtk+-3.0").expect("Linux tools require GTK 3");
        cc::Build::new()
            .includes(gtk.include_paths)
            .files(["linux/host.c", "linux/unpack.c", "linux/debug.c"])
            .compile("crysirror_gtk_tools");
    }
    if os == "macos" {
        println!("cargo::rerun-if-changed=macos/DebugPanel.m");
        println!("cargo::rerun-if-changed=macos/UnpackPanel.m");
        cc::Build::new().file("macos/UnpackPanel.m").flag("-fobjc-arc").compile("crysirror_unpack_panel");
        cc::Build::new().file("macos/DebugPanel.m").flag("-fobjc-arc").compile("crysirror_debug_panel");
        println!("cargo::rustc-link-lib=framework=AppKit");
        println!("cargo::rustc-link-lib=framework=IOKit");
        println!("cargo::rerun-if-changed=macos/Info.plist");
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets the manifest folder");
        for arg in ["-sectcreate", "__TEXT", "__info_plist", &format!("{dir}/macos/Info.plist")] {
            println!("cargo::rustc-link-arg-bins=-Xlinker");
            println!("cargo::rustc-link-arg-bins={arg}");
        }
    }
}
