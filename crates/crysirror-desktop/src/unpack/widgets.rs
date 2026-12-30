// SPDX-License-Identifier: MPL-2.0
//! Win32 and GTK control state lives on the winit thread. Only owned progress and
//! results cross threads. Session IDs discard updates from a closed panel.
use super::*;
use std::{
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

unsafe extern "C" {
    fn cs_tool_unpack_show(engine: *const u16, folder: *const u16) -> i32;
    fn cs_tool_unpack_clear(slot: i32);
    fn cs_tool_unpack_add(slot: i32, text: *const u16);
    fn cs_tool_unpack_index(slot: i32) -> i32;
    fn cs_tool_unpack_select(slot: i32, index: i32);
    fn cs_tool_unpack_poll() -> i32;
    fn cs_tool_unpack_path() -> *const u16;
    fn cs_tool_unpack_update(text: *const u16, percent: i32, state: i32, output: *const u16);
    fn cs_tool_unpack_close();
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn selection(slot: i32) -> usize {
    // SAFETY: all controls are read on their creating thread.
    unsafe { cs_tool_unpack_index(slot).max(0) as usize }
}
fn status(text: &str, percent: i32, state: i32, output: &str) {
    // SAFETY: both wide strings are copied before the call returns.
    unsafe { cs_tool_unpack_update(wide(text).as_ptr(), percent, state, wide(output).as_ptr()) }
}
static RETIRED: AtomicU64 = AtomicU64::new(0);
static MESSAGES: Mutex<Vec<(u64, Value)>> = Mutex::new(Vec::new());
pub(super) fn notify(id: u64, value: Value) {
    let mut messages = MESSAGES.lock().unwrap_or_else(|e| e.into_inner());
    if id <= RETIRED.load(Ordering::Acquire) {
        return;
    }
    if value.get("done").is_some() {
        messages.retain(|(n, v)| *n != id || v.get("done").is_none());
    }
    messages.push((id, value));
}
struct Ui {
    id: u64,
    engine: String,
    settings: Option<PathBuf>,
    saved: Value,
    packs: Vec<Value>,
    scopes: Vec<String>,
    warnings: String,
}
thread_local! { static UI: RefCell<Option<Ui>> = const { RefCell::new(None) }; }

pub(super) fn show(id: u64, engine: &str) -> Result<()> {
    UI.with_borrow_mut(|ui| {
        if ui.is_none() {
            #[cfg(windows)]
            let base = std::env::var_os("APPDATA").map(PathBuf::from);
            #[cfg(target_os = "linux")]
            let base = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| std::env::home_dir().map(|p| p.join(".config")));
            let settings = base
                .filter(|_| {
                    engine
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                })
                .map(|dir| dir.join("CrySirror").join(format!("unpack-{engine}.json")));
            let saved = settings
                .as_ref()
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or(Value::Null);
            *ui = Some(Ui {
                id,
                engine: engine.into(),
                settings,
                saved,
                packs: vec![],
                scopes: vec![],
                warnings: String::new(),
            });
        }
        let initial = ui.as_ref().unwrap().saved["folder"]
            .as_str()
            .filter(|p| Path::new(p).is_dir())
            .unwrap_or("");
        // SAFETY: the main thread owns the native panel and lends strings synchronously.
        if unsafe { cs_tool_unpack_show(wide(engine).as_ptr(), wide(initial).as_ptr()) } == 0 {
            *ui = None;
            anyhow::bail!("could not create the unpack panel");
        }
        Ok(())
    })
}
impl Ui {
    fn archive(&self) -> Option<&str> {
        self.packs.get(selection(0).checked_sub(1)?)?["name"].as_str()
    }
    fn filters(&mut self) {
        let mut counts = BTreeMap::<String, u64>::new();
        let index = selection(0);
        for (i, pack) in self.packs.iter().enumerate() {
            if index != 0 && index != i + 1 {
                continue;
            }
            *counts.entry("all".into()).or_default() += pack["count"].as_u64().unwrap_or_default();
            if let Some(scopes) = pack["scopes"].as_object() {
                for (scope, n) in scopes {
                    *counts.entry(scope.clone()).or_default() += n.as_u64().unwrap_or_default();
                }
            }
        }
        self.scopes = counts.keys().cloned().collect();
        self.scopes.sort_by_key(|s| {
            if s == "all" {
                0
            } else if s.starts_with('.') {
                2
            } else {
                1
            }
        });
        // SAFETY: combo 1 exists throughout this event, and the native widget copies its argument.
        unsafe {
            cs_tool_unpack_clear(1);
            for scope in &self.scopes {
                cs_tool_unpack_add(1, wide(&format!("{}  ({})", scope, counts[scope])).as_ptr());
            }
            let saved = self
                .scopes
                .iter()
                .position(|s| self.saved["scope"] == s.as_str())
                .unwrap_or(0);
            cs_tool_unpack_select(1, saved as i32);
        }
        status(
            &format!("{} files{}", counts.get("all").unwrap_or(&0), self.warnings),
            0,
            0,
            "",
        );
    }
    fn update(&mut self, mut v: Value) {
        if let Some(packs) = v["archives"].as_array_mut() {
            self.packs = std::mem::take(packs);
            if let Some(w) = v["warnings"].as_array().filter(|v| !v.is_empty()) {
                self.warnings = format!(
                    " · {} skipped\n{}",
                    w.len(),
                    w[0].as_str().unwrap_or_default()
                );
                for warning in w {
                    log::warn!("unpack: {warning}");
                }
            }
            // SAFETY: initialization runs on the owner thread after panel creation.
            unsafe {
                cs_tool_unpack_clear(0);
                cs_tool_unpack_add(0, wide("All sources").as_ptr());
                let mut selected = 0;
                for (i, p) in self.packs.iter().enumerate() {
                    let name = p["name"].as_str().unwrap_or_default();
                    cs_tool_unpack_add(0, wide(name).as_ptr());
                    if self.saved["archive"] == name {
                        selected = i + 1;
                    }
                }
                cs_tool_unpack_select(0, selected as i32);
                cs_tool_unpack_select(2, i32::from(self.saved["format"] == "png"));
            }
            self.filters();
        } else if let Some(err) = v["error"].as_str() {
            status(err, 0, if self.packs.is_empty() { 2 } else { 0 }, "");
        } else if let Some(n) = v["done"].as_u64() {
            let total = v["total"].as_u64().unwrap_or(1).max(1);
            status(
                &format!("{n} / {total}   {}", v["path"].as_str().unwrap_or("")),
                (n * 100 / total) as i32,
                -1,
                "",
            );
        } else if v["cancelled"] == true {
            status("Cancelled. Completed files were kept.", 0, 0, "");
        } else if let Some(report) = v.get("report") {
            let warn = if self.archive().is_none() {
                self.warnings.as_str()
            } else {
                ""
            };
            let text = format!(
                "{} written · {} failed{}\n{}",
                report["written"],
                report["failed"],
                warn,
                report["first_error"].as_str().unwrap_or("")
            );
            status(&text, 100, 0, v["output"].as_str().unwrap_or(""));
        }
    }
    fn start(&self) -> Result<()> {
        // SAFETY: the picker returns a persistent NUL-terminated UTF-16 buffer.
        let folder = unsafe {
            let p = cs_tool_unpack_path();
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            String::from_utf16(std::slice::from_raw_parts(p, n))?
        };
        ensure!(
            Path::new(&folder).is_absolute(),
            "Choose a destination folder"
        );
        let scope = self
            .scopes
            .get(selection(1))
            .context("choose an export range")?;
        let format = if selection(2) == 1 { "png" } else { "original" };
        let mut req =
            json!({"folder":folder,"archive":self.archive(),"scope":scope,"format":format});
        if let Some(path) = &self.settings {
            if let Err(e) = std::fs::create_dir_all(path.parent().unwrap())
                .and_then(|_| std::fs::write(path, req.to_string()))
            {
                log::warn!("unpack preferences: {e}");
            }
        }
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        req["output"] =
            json!(Path::new(&folder).join(format!("CrySirror-{}-{stamp}", self.engine)));
        status("Exporting…", 0, 1, "");
        action(Some(req.to_string()));
        Ok(())
    }
}
fn retire() {
    if let Some(ui) = UI.take() {
        RETIRED.store(ui.id, Ordering::Release);
        MESSAGES.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}
pub(crate) fn pump() {
    if UI.with_borrow(Option::is_none) {
        return;
    }
    // SAFETY: events and all widget updates run on the host window thread.
    let event = unsafe { cs_tool_unpack_poll() };
    if event == 1 {
        action(None);
        retire();
        return;
    }
    let events = std::mem::take(&mut *MESSAGES.lock().unwrap_or_else(|e| e.into_inner()));
    UI.with_borrow_mut(|state| {
        let Some(ui) = state else { return };
        for (id, value) in events {
            if id == ui.id {
                ui.update(value);
            }
        }
        match event {
            2 => ui.filters(),
            3 => {
                if let Err(e) = ui.start() {
                    status(&format!("{e:#}"), 0, 0, "");
                }
            }
            4 => action(Some(String::new())),
            _ => {}
        }
    });
}
pub(super) fn close() {
    // SAFETY: the event loop has stopped and the main thread still owns the window.
    unsafe { cs_tool_unpack_close() }
    retire();
}
