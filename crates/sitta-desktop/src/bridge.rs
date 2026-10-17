use crate::host::{AppHost, Request};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::{
    ffi::{c_char, CStr, CString},
    sync::{Mutex, OnceLock},
};

static APP: OnceLock<Mutex<Option<AppHost>>> = OnceLock::new();

#[derive(Default)]
struct Observer {
    callback: Option<extern "C" fn()>,
    pending: bool,
}
static OBSERVER: Mutex<Observer> = Mutex::new(Observer {
    callback: None,
    pending: false,
});

pub(crate) fn changed() {
    let callback = {
        let mut observer = OBSERVER.lock().unwrap_or_else(|error| error.into_inner());
        if observer.pending {
            return;
        }
        let Some(callback) = observer.callback else {
            return;
        };
        observer.pending = true;
        callback
    };
    callback();
}

/// Register a process-lifetime function that only schedules a native refresh.
/// Passing None detaches it. An already dispatched hint may still arrive; it
/// carries no state or authority. At most one hint waits for the next request.
#[no_mangle]
pub extern "C" fn sitta_desktop_observe(callback: Option<extern "C" fn()>) {
    {
        let mut observer = OBSERVER.lock().unwrap_or_else(|error| error.into_inner());
        observer.callback = callback;
        observer.pending = false;
    }
    if callback.is_some() {
        changed();
    }
}

// libdispatch workers block signals. Threads and provider subprocesses created
// by the core would inherit that mask and could not receive SIGTERM. Scope the
// ordinary execution mask to this call, then restore the borrowed queue thread.
struct ThreadSignals(libc::sigset_t);
impl ThreadSignals {
    fn unblocked() -> Result<Self> {
        let mut empty = unsafe { std::mem::zeroed() };
        let mut previous = unsafe { std::mem::zeroed() };
        unsafe { libc::sigemptyset(&mut empty) };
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
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, std::ptr::null_mut()) };
    }
}

fn dispatch(input: &[u8]) -> Result<Value> {
    anyhow::ensure!(input.len() <= 1024 * 1024, "The app request is too large");
    let request: Request = serde_json::from_slice(input)?;
    let mut host = APP
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| anyhow::anyhow!("The app runtime stopped unexpectedly. Restart the app."))?;
    if let Request::Open { directory } = request {
        anyhow::ensure!(host.is_none(), "The app is already open");
        *host = Some(AppHost::open(&directory)?);
        return host
            .as_mut()
            .unwrap()
            .dispatch(Request::Home { before: None });
    }
    let shutdown = matches!(request, Request::Shutdown {});
    if shutdown && host.is_none() {
        return Ok(json!({ "stopped": true }));
    }
    let result = host
        .as_mut()
        .context("Open the app first")?
        .dispatch(request)?;
    if shutdown {
        *host = None;
    }
    Ok(result)
}

fn failure_response(error: &anyhow::Error) -> Value {
    json!({ "ok": false, "error": format!("{error:#}"),
        "stale_question": error.is::<sitta_core::StaleMessageQuestion>() })
}

/// The native app serializes calls off its UI thread. Returned JSON must be freed
/// with sitta_desktop_free. Model/project content never calls this native bridge.
///
/// # Safety
/// `input` must point to a valid NUL-terminated UTF-8 string for this call.
#[no_mangle]
pub unsafe extern "C" fn sitta_desktop_request(input: *const c_char) -> *mut c_char {
    // Acknowledge before reading. A write during this request must produce the
    // next hint, even if this request's snapshot does not include that write.
    OBSERVER
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .pending = false;
    let result = std::panic::catch_unwind(|| {
        anyhow::ensure!(!input.is_null(), "The app request is empty");
        let _signals = ThreadSignals::unblocked()?;
        dispatch(unsafe { CStr::from_ptr(input) }.to_bytes())
    });
    let response = match result {
        Ok(Ok(data)) => json!({ "ok": true, "data": data }),
        Ok(Err(error)) => failure_response(&error),
        Err(_) => {
            json!({ "ok": false, "error": "The app runtime stopped unexpectedly. Check the task state, then restart the app." })
        }
    };
    CString::new(response.to_string()).unwrap().into_raw()
}

/// # Safety
/// `value` must be a live pointer returned by sitta_desktop_request, freed once.
#[no_mangle]
pub unsafe extern "C" fn sitta_desktop_free(value: *mut c_char) {
    if !value.is_null() {
        drop(unsafe { CString::from_raw(value) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_rejected_question_replies_may_discard_the_message_receipt() {
        let stale =
            anyhow::Error::new(sitta_core::StaleMessageQuestion).context("message rejected");
        assert_eq!(failure_response(&stale)["stale_question"], true);
        assert_eq!(
            failure_response(&anyhow::anyhow!("snapshot failed after receipt"))["stale_question"],
            false
        );
    }

    unsafe fn call(input: *const c_char) -> Value {
        let output = unsafe { sitta_desktop_request(input) };
        let result = serde_json::from_slice(unsafe { CStr::from_ptr(output) }.to_bytes()).unwrap();
        unsafe { sitta_desktop_free(output) };
        result
    }

    #[test]
    fn queue_signal_mask_does_not_reach_workers_or_their_children() -> Result<()> {
        let mut blocked = unsafe { std::mem::zeroed() };
        let mut original = unsafe { std::mem::zeroed() };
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
        let mut current = unsafe { std::mem::zeroed() };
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
        assert_eq!(unsafe { call(std::ptr::null()) }["ok"], false);
        for input in [
            "{".to_string(),
            "x".repeat(1024 * 1024 + 1),
            r#"{"op":"shutdown","unrecognized":true}"#.into(),
        ] {
            let input = CString::new(input)?;
            assert_eq!(unsafe { call(input.as_ptr()) }["ok"], false);
        }
        let project = crate::test_support::Project::new()?;
        let client = project.fixture(crate::test_support::Provider::Codex)?;
        let mut blocked = unsafe { std::mem::zeroed() };
        let mut previous = unsafe { std::mem::zeroed() };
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
        assert_eq!(unsafe { call(input.as_ptr()) }["ok"], true);
        assert_eq!(unsafe { call(input.as_ptr()) }["ok"], false);
        // Discovery starts and stops a native child. A borrowed queue mask must
        // not leak into that child, even though the caller blocks SIGTERM.
        let connect = CString::new(json!({"op":"connect", "client":{"provider":"codex","executable":client.executable}, "workspace":project.workspace, "max_percent":90.0}).to_string())?;
        let connected = unsafe { call(connect.as_ptr()) };
        assert_eq!(connected["ok"], true, "{connected}");
        let mut current = unsafe { std::mem::zeroed() };
        unsafe {
            assert_eq!(
                libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut current),
                0
            );
            assert_eq!(libc::sigismember(&current, libc::SIGTERM), 1);
        }
        let shutdown = CString::new(r#"{"op":"shutdown"}"#)?;
        assert_eq!(unsafe { call(shutdown.as_ptr()) }["ok"], true);
        assert_eq!(unsafe { call(shutdown.as_ptr()) }["ok"], true);
        assert_eq!(unsafe { call(input.as_ptr()) }["ok"], true);
        assert_eq!(unsafe { call(shutdown.as_ptr()) }["ok"], true);
        unsafe { sitta_desktop_free(std::ptr::null_mut()) };
        Ok(())
    }
}
