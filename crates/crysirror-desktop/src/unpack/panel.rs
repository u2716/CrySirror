// SPDX-License-Identifier: MPL-2.0
//! The host event thread owns the native widgets. Only the worker touches archives and output files.
#![allow(unsafe_code)]
use super::*;
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

#[cfg(any(windows, target_os = "linux"))]
#[path = "widgets.rs"]
mod widgets;
#[cfg(target_os = "macos")]
use std::ffi::{CStr, CString, c_char};
#[cfg(any(windows, target_os = "linux"))]
use widgets::notify;
#[cfg(any(windows, target_os = "linux"))]
pub(crate) use widgets::pump;
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn cs_unpack_show(id: u64, engine: *const c_char, control: extern "C" fn(*const c_char));
    fn cs_unpack_update(id: u64, message: *const c_char);
    fn cs_unpack_close();
}

struct Session {
    requests: mpsc::Sender<(String, Cancellation)>,
    cancel: Cancellation,
    id: u64,
}
thread_local! {
    static SESSION: RefCell<Option<Session>> = const {RefCell::new(None)};
    static WORKERS: RefCell<Vec<thread::JoinHandle<()>>> = const {RefCell::new(Vec::new())};
}
static NEXT: AtomicU64 = AtomicU64::new(1);

#[cfg(target_os = "macos")]
fn notify(id: u64, value: Value) {
    if let Ok(text) = CString::new(value.to_string()) {
        // SAFETY: the bridge copies the bytes before dispatching to the main queue.
        unsafe { cs_unpack_update(id, text.as_ptr()) }
    }
}

// Main thread only. Null closes the session, an empty request cancels this export.
#[cfg(target_os = "macos")]
extern "C" fn control(request: *const c_char) {
    // SAFETY: AppKit lends a NUL-terminated NSString UTF8String for this call.
    action((!request.is_null()).then(|| {
        unsafe { CStr::from_ptr(request) }
            .to_string_lossy()
            .into_owned()
    }));
}

fn action(request: Option<String>) {
    SESSION.with_borrow_mut(|current| {
        let Some(text) = request else {
            if let Some(session) = current.take() {
                session.cancel.cancel()
            }
            return;
        };
        let Some(session) = current else { return };
        if text.is_empty() {
            session.cancel.cancel();
            return;
        }
        session.cancel = Cancellation::default();
        if session
            .requests
            .send((text, session.cancel.clone()))
            .is_err()
        {
            notify(
                session.id,
                json!({"error":"Close and reopen the archive panel."}),
            );
        }
    });
}

fn serve(
    id: u64,
    source: Source,
    scan: Cancellation,
    rx: mpsc::Receiver<(String, Cancellation)>,
) -> Result<()> {
    let catalogue = source.scan(&scan)?;
    notify(id, catalogue.summary());
    while let Ok((text, cancel)) = rx.recv() {
        let mut last = None;
        let mut run = || -> Result<Value> {
            let req: Request = serde_json::from_str(&text)?;
            let report = catalogue.export(&req, &cancel, |done, total, path| {
                if last.is_none_or(|t: std::time::Instant| t.elapsed().as_millis() >= 100) {
                    notify(id, json!({"done":done,"total":total,"path":path}));
                    last = Some(std::time::Instant::now());
                }
            })?;
            Ok(json!({"report":report,"output":req.output}))
        };
        match run() {
            Ok(value) => notify(id, value),
            Err(_) if cancel.is_cancelled() => notify(id, json!({"cancelled":true})),
            Err(error) => notify(id, json!({"error":format!("{error:#}")})),
        }
    }
    Ok(())
}

pub(crate) fn show(rt: &crysirror_runtime::Runtime) -> Result<()> {
    let id = SESSION.with_borrow_mut(|current| -> Result<u64> {
        if let Some(session) = current {
            return Ok(session.id);
        }
        let source = Source::snapshot(rt)?;
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (requests, rx) = mpsc::channel();
        let cancel = Cancellation::default();
        let scan = cancel.clone();
        let worker = thread::Builder::new()
            .name("crysirror-unpack".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    serve(id, source, scan, rx)
                }));
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => notify(id, json!({"error":format!("{err:#}")})),
                    Err(_) => notify(
                        id,
                        json!({"error":"The archive worker stopped unexpectedly."}),
                    ),
                }
            })?;
        WORKERS.with_borrow_mut(|workers| {
            workers.retain(|w| !w.is_finished());
            workers.push(worker)
        });
        *current = Some(Session {
            requests,
            cancel,
            id,
        });
        Ok(id)
    })?;
    let name = rt
        .project
        .clients
        .iter()
        .find(|c| c.name == "game")
        .or_else(|| rt.project.clients.first())
        .context("missing game client")?
        .adapter
        .as_str();
    #[cfg(target_os = "macos")]
    {
        let name = CString::new(name)?;
        // SAFETY: the native menu calls from the main thread, borrowing the name.
        unsafe { cs_unpack_show(id, name.as_ptr(), control) }
    }
    #[cfg(any(windows, target_os = "linux"))]
    if let Err(err) = widgets::show(id, name) {
        action(None);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn close() {
    // SAFETY: called on the main thread once the event loop has exited.
    #[cfg(target_os = "macos")]
    unsafe {
        cs_unpack_close()
    }
    #[cfg(any(windows, target_os = "linux"))]
    widgets::close();
    action(None);
    WORKERS.with_borrow_mut(|workers| {
        for worker in workers.drain(..) {
            let _ = worker.join();
        }
    });
}
