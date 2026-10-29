use crate::host::{AppHost, Request};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::ffi::{c_char, CStr, CString};
use std::sync::{Mutex, MutexGuard, OnceLock};

static APP: OnceLock<Mutex<Option<AppHost>>> = OnceLock::new();

/// Borrowed, NUL-terminated metadata with process lifetime. No host, files or
/// provider sessions are opened. The caller must not free or modify it.
#[no_mangle]
pub extern "C" fn app_desktop_product() -> *const c_char {
    concat!(include_str!("../../../product.json"), "\0")
        .as_ptr()
        .cast()
}

#[derive(Default)]
struct Observer {
    callback: Option<extern "C" fn(u32)>,
    pending: u32,
}
impl Observer {
    fn queue(&mut self, scopes: u32) -> Option<(extern "C" fn(u32), u32)> {
        let callback = self.callback?;
        let fresh = scopes & !self.pending;
        if fresh == 0 {
            return None;
        }
        self.pending |= fresh;
        Some((callback, fresh))
    }
}
static OBSERVER: Mutex<Observer> = Mutex::new(Observer {
    callback: None,
    pending: 0,
});

pub(crate) const TASK: u32 = 1;
pub(crate) const HOME: u32 = 2;
pub(crate) const STORAGE: u32 = 4;

// The callback carries its bits; an unrelated request cannot erase an already
// queued hint. A new scope must be delivered even while another is pending.
fn notify(scopes: u32) {
    let dispatch = OBSERVER
        .lock()
        .ok()
        .and_then(|mut observer| observer.queue(scopes));
    if let Some((callback, fresh)) = dispatch {
        callback(fresh);
    }
}
pub(crate) fn changed() {
    notify(TASK | HOME);
}
pub(crate) fn storage_changed() {
    notify(STORAGE);
}
pub(crate) fn store_changed(kind: app_core::changes::ChangeKind) {
    notify(match kind {
        app_core::changes::ChangeKind::Task => TASK,
        app_core::changes::ChangeKind::Overview => TASK | HOME,
    });
}

/// Register a process-lifetime function that only schedules a native refresh.
/// Passing None detaches it. An already dispatched hint may still arrive; it
/// carries no state or authority. At most one hint per scope waits for the next request.
#[no_mangle]
pub extern "C" fn app_desktop_observe(callback: Option<extern "C" fn(u32)>) {
    {
        let Ok(mut observer) = OBSERVER.lock() else {
            return;
        };
        observer.callback = callback;
        observer.pending = 0;
    }
    if callback.is_some() {
        notify(TASK | HOME | STORAGE);
    }
}

// libdispatch workers block signals. Threads and provider subprocesses created
// by the core would inherit that mask and could not receive SIGTERM. Scope the
// ordinary execution mask to this call, then restore the borrowed queue thread.
struct ThreadSignals(libc::sigset_t);
impl ThreadSignals {
    fn unblocked() -> Result<Self> {
        // Darwin sigset_t is an integer mask; no unsafe initialization is needed.
        let empty: libc::sigset_t = 0;
        let mut previous: libc::sigset_t = 0;
        // SAFETY: both masks are live and have the platform's sigset_t layout.
        // This only changes the calling thread, and std has no signal-mask API.
        let error = unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &empty, &mut previous) };
        if error != 0 {
            return Err(std::io::Error::from_raw_os_error(error))
                .context("Could not configure signals for the app runtime thread");
        }
        Ok(Self(previous))
    }
}
impl Drop for ThreadSignals {
    fn drop(&mut self) {
        // SAFETY: self.0 is the mask saved from this thread. A null final
        // argument tells pthread_sigmask not to return the mask it replaces.
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, std::ptr::null_mut()) };
    }
}

/// A panic inside a request poisons this lock. Ordinary requests then fail so
/// the user restarts the app, but the quit path must still reach the host:
/// otherwise the app can neither stop its CLI children nor quit, and they keep
/// running on the user's subscription until the next launch recovers them.
#[expect(
    clippy::disallowed_methods,
    reason = "Only the closing path recovers the host so it can stop owned CLI children."
)]
fn host_guard(
    app: &Mutex<Option<AppHost>>,
    closing: bool,
) -> Result<MutexGuard<'_, Option<AppHost>>> {
    match app.lock() {
        Ok(host) => Ok(host),
        Err(poisoned) if closing => Ok(poisoned.into_inner()),
        Err(_) => Err(anyhow::anyhow!(
            "The app runtime stopped unexpectedly. Quit and restart the app."
        )),
    }
}

fn dispatch(input: &[u8]) -> Result<Value> {
    anyhow::ensure!(input.len() <= 1024 * 1024, "The app request is too large");
    let request: Request = serde_json::from_slice(input)?;
    let closing = matches!(request, Request::Shutdown {} | Request::ShutdownStatus {});
    let mut host = host_guard(APP.get_or_init(|| Mutex::new(None)), closing)?;
    if let Request::Open { directory } = request {
        anyhow::ensure!(host.is_none(), "The app is already open");
        let mut opened = AppHost::open(&directory)?;
        let home = opened
            .dispatch(Request::Home { before: None })
            .with_context(|| {
                format!(
                    "Could not read saved tasks from {}",
                    directory.join("tasks.sqlite").display()
                )
            })?;
        *host = Some(opened);
        return Ok(home);
    }
    let shutdown = matches!(request, Request::Shutdown {});
    if shutdown && host.is_none() {
        return Ok(json!({ "stopped": true }));
    }
    if matches!(request, Request::ShutdownStatus {}) && host.is_none() {
        return Ok(json!({ "running_tasks": 0, "creating_task": false, "connecting": false }));
    }
    let result = host
        .as_mut()
        .context("Open the app first")?
        .dispatch(request)?;
    if shutdown {
        *host = None;
        app_core::diagnostic!("host", "closed");
        app_core::diagnostics::flush(std::time::Duration::from_secs(1));
    }
    Ok(result)
}

/// The op alone names a failed request in the diagnostics log; the rest of
/// the body is task text, paths and settings that stay out of it.
///
/// # Safety
/// `input` is null or points to a NUL-terminated string for this call.
unsafe fn request_op(input: *const c_char) -> String {
    if input.is_null() {
        return "empty".into();
    }
    // SAFETY: the caller guarantees the string's validity and lifetime; null
    // input was handled above.
    request_op_of(unsafe { CStr::from_ptr(input) }.to_bytes())
}
fn request_op_of(input: &[u8]) -> String {
    #[derive(serde::Deserialize)]
    struct Op {
        op: String,
    }
    serde_json::from_slice::<Op>(input)
        .map(|request| request.op)
        .unwrap_or_else(|_| "unknown".into())
}

pub(crate) fn failure_response(error: &anyhow::Error) -> Value {
    let recovery = error
        .downcast_ref::<crate::cli_updates::Failure>()
        .map(|f| &f.recovery);
    let error = error
        .downcast_ref::<crate::cli_updates::Failure>()
        .map(|f| &f.error)
        .unwrap_or(error);
    let (error, model_catalog) =
        if let Some(failure) = error.downcast_ref::<crate::connections::CatalogFailure>() {
            (&failure.error, Some(&failure.model_catalog))
        } else {
            (
                error,
                error
                    .downcast_ref::<app_core::providers::CompatibilityError>()
                    .map(|error| &error.model_catalog),
            )
        };
    json!({ "ok": false, "error": format!("{error:#}"),
        "model_catalog": model_catalog,
        "folder_access": error.downcast_ref::<app_core::folder_access::FolderAccessError>()
            .map(|e| if e.pending { "pending" } else { "denied" }),
        "cli_recovery": recovery,
        "stale_question": error.is::<app_core::StaleMessageQuestion>() })
}

/// The native app serializes calls off its UI thread. Returned JSON must be freed
/// with `app_desktop_free`. Model/project content never calls this native bridge.
///
/// # Safety
/// `input` is null or points to a NUL-terminated string readable for this call.
/// Null and invalid UTF-8 inputs return an error response.
#[no_mangle]
pub unsafe extern "C" fn app_desktop_request(input: *const c_char) -> *mut c_char {
    // Acknowledge before reading. A write during this request must produce the
    // next hint, even if this request's snapshot does not include that write.
    // A damaged hint queue must not prevent request handling or owned-child cleanup.
    if let Ok(mut observer) = OBSERVER.lock() {
        observer.pending = 0;
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "Rust panics must not cross the C ABI."
    )]
    let result = std::panic::catch_unwind(|| {
        anyhow::ensure!(!input.is_null(), "The app request is empty");
        let _signals = ThreadSignals::unblocked()?;
        // SAFETY: the FFI caller keeps the NUL-terminated input alive for this
        // request, and null was rejected above. Parsing validates the contents.
        dispatch(unsafe { CStr::from_ptr(input) }.to_bytes())
    });
    let response = match result {
        Ok(Ok(data)) => json!({ "ok": true, "data": data }),
        Ok(Err(error)) => {
            // SAFETY: request_op accepts null and otherwise uses the same
            // caller-owned string whose lifetime covers this request.
            app_core::diagnostic!("host", "request {} failed: {error:#}", unsafe {
                request_op(input)
            });
            failure_response(&error)
        }
        Err(_) => {
            // SAFETY: input remains owned by the FFI caller after unwinding.
            app_core::diagnostic!("host", "request {} panicked", unsafe { request_op(input) });
            json!({ "ok": false, "error": "The app runtime stopped unexpectedly. Check the task state, then restart the app." })
        }
    };
    CString::new(response.to_string())
        .expect("JSON serialization escapes all NUL characters")
        .into_raw()
}

/// # Safety
/// `value` must be a live pointer returned by `app_desktop_request`, freed once.
#[no_mangle]
pub unsafe extern "C" fn app_desktop_free(value: *mut c_char) {
    if !value.is_null() {
        // SAFETY: the caller returns an unmodified live allocation produced by
        // CString::into_raw in app_desktop_request, exactly once.
        drop(unsafe { CString::from_raw(value) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_scopes_survive_coalescing_and_request_acknowledgement() {
        extern "C" fn callback(_: u32) {}
        let mut observer = Observer {
            callback: Some(callback),
            pending: 0,
        };
        let (_, task) = observer.queue(TASK).unwrap();
        assert!(observer.queue(TASK).is_none());
        let (_, home) = observer.queue(TASK | HOME).unwrap();
        let (_, storage) = observer.queue(STORAGE).unwrap();
        assert_eq!((task, home, storage), (TASK, HOME, STORAGE));
        assert!(observer.queue(TASK | HOME | STORAGE).is_none());
        observer.pending = 0; // Request starts; queued callback payloads remain valid.
        assert_eq!(task | home | storage, TASK | HOME | STORAGE);
        assert_eq!(observer.queue(HOME).unwrap().1, HOME);
        observer.callback = None;
        assert!(observer.queue(STORAGE).is_none());
    }

    #[test]
    fn quit_requests_reach_a_host_whose_lock_a_panic_poisoned() {
        let app: Mutex<Option<AppHost>> = Mutex::new(None);
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let poisoned = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _held = app.lock().unwrap();
                    panic!("request failed while holding the host");
                })
                .join()
                .is_err()
        });
        std::panic::set_hook(previous);
        assert!(poisoned && app.is_poisoned());
        assert!(super::host_guard(&app, false).is_err());
        assert!(super::host_guard(&app, true).unwrap().is_none());
    }

    #[test]
    fn only_rejected_question_replies_may_discard_the_message_receipt() {
        let stale = anyhow::Error::new(app_core::StaleMessageQuestion).context("message rejected");
        assert_eq!(super::failure_response(&stale)["stale_question"], true);
        assert_eq!(
            super::failure_response(&anyhow::anyhow!("snapshot failed after receipt"))
                ["stale_question"],
            false
        );
    }

    fn call(input: Option<&CStr>) -> Value {
        // SAFETY: input is null or a borrowed C string that lives through the call.
        let output =
            unsafe { super::app_desktop_request(input.map_or(std::ptr::null(), CStr::as_ptr)) };
        // SAFETY: request returns an owned, NUL-terminated response until freed below.
        let result = serde_json::from_slice(unsafe { CStr::from_ptr(output) }.to_bytes()).unwrap();
        // SAFETY: output came from request and is freed exactly once after reading.
        unsafe { super::app_desktop_free(output) };
        result
    }

    #[test]
    fn queue_signal_mask_does_not_reach_workers_or_their_children() -> Result<()> {
        let mut blocked: libc::sigset_t = 0;
        let mut original: libc::sigset_t = 0;
        // SAFETY: all mask pointers refer to live sigset_t values on this thread.
        unsafe {
            libc::sigemptyset(&mut blocked);
            libc::sigaddset(&mut blocked, libc::SIGTERM);
            assert_eq!(
                libc::pthread_sigmask(libc::SIG_BLOCK, &blocked, &mut original),
                0
            );
        }
        let _restore_test_thread = ThreadSignals(original);
        {
            let _signals = ThreadSignals::unblocked()?;
            let status = std::thread::spawn(|| {
                std::process::Command::new("/usr/bin/python3")
                    .args(["-c", "import signal; assert signal.SIGTERM not in signal.pthread_sigmask(signal.SIG_BLOCK, [])"])
                    .status()
            }).join().unwrap()?;
            assert!(status.success());
        }
        let mut current: libc::sigset_t = 0;
        // SAFETY: current is writable; null input queries this thread without changing it.
        unsafe {
            assert_eq!(
                libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut current),
                0
            );
            assert_eq!(libc::sigismember(&current, libc::SIGTERM), 1);
        }
        Ok(())
    }

    #[test]
    fn ffi_owns_responses_rejects_invalid_input_and_reopens_after_shutdown() -> Result<()> {
        assert_eq!(call(None)["ok"], false);
        let status = CString::new(r#"{"op":"shutdown_status"}"#)?;
        assert_eq!(
            call(Some(&status)),
            json!({"ok": true, "data": {
                "running_tasks": 0, "creating_task": false, "connecting": false
            }})
        );
        for input in [
            "{".to_string(),
            "x".repeat(1024 * 1024 + 1),
            r#"{"op":"shutdown","unrecognized":true}"#.into(),
        ] {
            let input = CString::new(input)?;
            assert_eq!(call(Some(&input))["ok"], false);
        }
        let project = crate::test_support::Project::try_new()?;
        let client = project.fixture(crate::test_support::Provider::Codex)?;
        let mut blocked: libc::sigset_t = 0;
        let mut previous: libc::sigset_t = 0;
        // SAFETY: all mask pointers refer to live sigset_t values on this thread.
        unsafe {
            libc::sigemptyset(&mut blocked);
            libc::sigaddset(&mut blocked, libc::SIGTERM);
            assert_eq!(
                libc::pthread_sigmask(libc::SIG_BLOCK, &blocked, &mut previous),
                0
            );
        }
        let _restore_test_thread = ThreadSignals(previous);
        let input = CString::new(json!({"op":"open","directory":project.root.path()}).to_string())?;
        assert_eq!(call(Some(&input))["ok"], true);
        assert_eq!(call(Some(&input))["ok"], false);
        // Discovery starts and stops a native child. A borrowed queue mask must
        // not leak into that child, even though the caller blocks SIGTERM.
        let connect = CString::new(json!({"op":"connect", "client":{"provider":"codex","executable":client.executable}, "workspace":project.workspace, "max_percent":90.0}).to_string())?;
        let connected = call(Some(&connect));
        assert_eq!(connected["ok"], true, "{connected}");
        let models = &connected["data"]["home"]["catalog"];
        let model = models.as_array().unwrap().first().unwrap()["model"].clone();
        let create = CString::new(json!({"op":"conversation","request":{
            "action":"create","workspace":null,"settings":{
                "model":model,"billing":"Subscription","instructions":"Follow the user's request",
                "selection":{"preferences":{"model":{"mode":"auto"},"effort":{"mode":"auto"},"speed":"standard"},"effort":{"kind":"level","value":"low"},"reason":"User choice"},
                "writes_workspace":true
            }
        }}).to_string())?;
        let created = call(Some(&create));
        assert_eq!(created["ok"], true, "{created}");
        let conversation_id = created["data"]["conversation"]["id"].as_i64().unwrap();
        let send = CString::new(json!({"op":"conversation","request":{"action":"send","conversation_id":conversation_id,"client_id":"ffi-input","text":"Keep this message","source":null}}).to_string())?;
        let saved = call(Some(&send));
        assert_eq!(saved["ok"], true, "{saved}");
        assert_eq!(saved["data"]["execution"]["phase"], "idle");
        assert_eq!(saved["data"]["messages"][0]["text"], "Keep this message");
        assert_eq!(
            call(Some(&send))["data"]["messages"],
            saved["data"]["messages"]
        );
        let mut current: libc::sigset_t = 0;
        // SAFETY: current is writable; null input queries this thread without changing it.
        unsafe {
            assert_eq!(
                libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut current),
                0
            );
            assert_eq!(libc::sigismember(&current, libc::SIGTERM), 1);
        }
        let shutdown = CString::new(r#"{"op":"shutdown"}"#)?;
        assert_eq!(call(Some(&shutdown))["ok"], true);
        assert_eq!(call(Some(&shutdown))["ok"], true);
        // A valid database with a damaged row can open but fail its initial Home read.
        let db = rusqlite::Connection::open(project.root.path().join("tasks.sqlite"))?;
        let previous: String = db.query_row(
            "SELECT state FROM tasks WHERE id=?1",
            [project.task.id],
            |r| r.get(0),
        )?;
        db.execute(
            "UPDATE tasks SET state='\"UnknownFixtureState\"' WHERE id=?1",
            [project.task.id],
        )?;
        for _ in 0..2 {
            let failed = call(Some(&input));
            assert_eq!(failed["ok"], false, "{failed}");
            let error = failed["error"].as_str().unwrap();
            assert!(error.contains("tasks.sqlite"), "{error}");
            assert!(!error.contains("already open"), "{error}");
        }
        db.execute(
            "UPDATE tasks SET state=?1 WHERE id=?2",
            rusqlite::params![previous, project.task.id],
        )?;
        assert_eq!(call(Some(&input))["ok"], true);
        assert_eq!(call(Some(&shutdown))["ok"], true);
        // SAFETY: the bridge explicitly accepts null as a no-op.
        unsafe { super::app_desktop_free(std::ptr::null_mut()) };
        Ok(())
    }
}
