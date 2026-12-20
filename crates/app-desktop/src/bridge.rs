//! The host's entry for the shell: `request` answers one JSON request and
//! `observe` forwards change notices.
use crate::host::{AppHost, Request};
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};

static APP: OnceLock<Mutex<Option<AppHost>>> = OnceLock::new();

/// Receives change notices from any writer thread. It must only schedule a
/// refresh and never call back into the host.
pub type ChangeCallback = Arc<dyn Fn(Notice) + Send + Sync>;

/// What the page reads again: the shell's `core-changed` event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Notice {
    /// Bits of TASK, HOME, STORAGE and TERMINAL.
    pub scopes: u32,
    /// With TASK or TERMINAL, the affected tasks. None covers all tasks.
    pub tasks: Option<Vec<i64>>,
}

// A task refresh and a terminal read acknowledge different information.
#[derive(Default)]
struct PendingTasks {
    every: bool,
    ids: BTreeSet<i64>,
}

#[derive(Default)]
struct Observer {
    callback: Option<ChangeCallback>,
    pending: u32,
    views: PendingTasks,
    terminals: PendingTasks,
}
impl Observer {
    fn queue(&mut self, notice: Notice) -> Option<(ChangeCallback, Notice)> {
        let callback = self.callback.clone()?;
        let mut scopes = notice.scopes & !(TASK | TERMINAL) & !self.pending;
        self.pending |= scopes;
        let mut tasks = Vec::new();
        for (bit, pending) in [(TASK, &mut self.views), (TERMINAL, &mut self.terminals)] {
            if notice.scopes & bit == 0 || pending.every {
                continue;
            }
            if let Some(ids) = &notice.tasks {
                for &id in ids {
                    if pending.ids.insert(id) {
                        scopes |= bit;
                        tasks.push(id);
                    }
                }
            } else {
                pending.every = true;
                scopes |= bit;
            }
        }
        if scopes == 0 {
            return None;
        }
        if scopes & (TASK | TERMINAL) == (TASK | TERMINAL) {
            tasks.sort_unstable();
            tasks.dedup();
        }
        let tasks = (!tasks.is_empty()).then_some(tasks);
        Some((callback, Notice { scopes, tasks }))
    }
    fn clear(&mut self) {
        self.pending = 0;
        self.views = PendingTasks::default();
        self.terminals = PendingTasks::default();
    }
}
static OBSERVER: LazyLock<Mutex<Observer>> = LazyLock::new(Mutex::default);

pub(crate) const TASK: u32 = 1;
pub(crate) const HOME: u32 = 2;
pub(crate) const STORAGE: u32 = 4;
// An open terminal has output or a state the page has not read.
pub(crate) const TERMINAL: u32 = 8;

// The callback carries its notice; an unrelated request cannot erase an
// already queued hint. A new scope or task must be delivered even while
// another is pending.
fn notify(scopes: u32, tasks: Option<Vec<i64>>) {
    let dispatch = OBSERVER
        .lock()
        .ok()
        .and_then(|mut observer| observer.queue(Notice { scopes, tasks }));
    if let Some((callback, fresh)) = dispatch {
        callback(fresh);
    }
}
pub(crate) fn changed() {
    notify(TASK | HOME, None);
}
pub(crate) fn storage_changed() {
    notify(STORAGE, None);
}
pub(crate) fn store_changed(change: &app_core::changes::Change) {
    let (scopes, tasks) = match change.kind {
        app_core::changes::ChangeKind::Task => (TASK, change.tasks.clone()),
        app_core::changes::ChangeKind::Overview => (TASK | HOME, change.tasks.clone()),
        app_core::changes::ChangeKind::Terminal => (TERMINAL, change.tasks.clone()),
    };
    notify(scopes, tasks);
}

/// Register a function that only schedules a screen refresh. Passing None
/// detaches it. An already dispatched hint may still arrive; it carries no state
/// or authority. At most one hint per scope or task waits for the next request.
pub fn observe(callback: Option<ChangeCallback>) {
    let attached = callback.is_some();
    {
        let Ok(mut observer) = OBSERVER.lock() else {
            return;
        };
        observer.callback = callback;
        observer.clear();
    }
    if attached {
        notify(TASK | HOME | STORAGE | TERMINAL, None);
    }
}

// The caller's thread may block signals (libdispatch workers and some runtime
// pools do). Threads and provider subprocesses created by the core would
// inherit that mask and could not receive SIGTERM. Scope the ordinary
// execution mask to this call, then restore the borrowed thread.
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
        if let Some(open) = host.as_mut() {
            // macOS reloads a page whose web content process ended, and the
            // page opens again. It gets the open host as a new page would.
            anyhow::ensure!(
                directory.canonicalize().ok().as_deref() == Some(open.directory()),
                "The app is already open"
            );
            open.dispatch(Request::Detach {})?;
            return open.dispatch(Request::Home { before: None });
        }
        let (opened, home) = crate::startup::open(&directory)?;
        *host = Some(opened);
        return Ok(home);
    }
    if let Request::StartEmpty { directory } = request {
        anyhow::ensure!(host.is_none(), "The app is already open");
        let moved = crate::startup::start_empty(&directory)?;
        return Ok(json!({ "moved_to": moved }));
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
fn request_op(input: &[u8]) -> String {
    #[derive(serde::Deserialize)]
    struct Op {
        op: String,
    }
    serde_json::from_slice::<Op>(input)
        .map(|request| request.op)
        .unwrap_or_else(|_| "unknown".into())
}

pub(crate) fn failure_response(error: &anyhow::Error) -> Value {
    json!({ "ok": false, "error": format!("{error:#}"),
        "folder_access": error.downcast_ref::<app_core::folder_access::FolderAccessError>()
            .map(|e| if e.pending { "pending" } else { "denied" }),
        "stale_question": error.is::<app_core::StaleMessageQuestion>(),
        "stale_terminal": error.is::<app_core::StaleTerminal>(),
        "startup": error.downcast_ref::<crate::startup::StartupFailure>().map(|f| &f.kind) })
}

/// One host request: JSON in, the `{ok, data | error}` reply out. Callers
/// serialize calls off their UI thread; model and project content never reach
/// this path. The shell's IPC command calls it.
#[must_use]
pub fn request(input: &[u8]) -> String {
    // Acknowledge before reading. A write during this request must produce the
    // next hint, even if this request's snapshot does not include that write.
    // A damaged hint queue must not prevent request handling or owned-child cleanup.
    if let Ok(mut observer) = OBSERVER.lock() {
        observer.clear();
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "Rust panics must not cross the app boundary into the shell."
    )]
    let result = std::panic::catch_unwind(|| {
        let _signals = ThreadSignals::unblocked()?;
        dispatch(input)
    });
    let response = match result {
        Ok(Ok(data)) => json!({ "ok": true, "data": data }),
        Ok(Err(error)) => {
            app_core::diagnostic!("host", "request {} failed: {error:#}", request_op(input));
            failure_response(&error)
        }
        Err(_) => {
            app_core::diagnostic!("host", "request {} panicked", request_op(input));
            json!({ "ok": false, "error": "The app runtime stopped unexpectedly. Check the task state, then restart the app." })
        }
    };
    response.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_scopes_survive_coalescing_and_request_acknowledgement() {
        fn notice(scopes: u32, tasks: Option<&[i64]>) -> Notice {
            Notice {
                scopes,
                tasks: tasks.map(<[i64]>::to_vec),
            }
        }
        fn queue(observer: &mut Observer, scopes: u32, tasks: Option<&[i64]>) -> Option<Notice> {
            observer
                .queue(notice(scopes, tasks))
                .map(|(_, fresh)| fresh)
        }
        let mut observer = Observer {
            callback: Some(Arc::new(|_| {})),
            ..Observer::default()
        };
        assert_eq!(
            queue(&mut observer, TASK, Some(&[3])),
            Some(notice(TASK, Some(&[3])))
        );
        assert_eq!(queue(&mut observer, TASK, Some(&[3])), None);
        // The same task can also have terminal output before the next request.
        assert_eq!(
            queue(&mut observer, TERMINAL, Some(&[3])),
            Some(notice(TERMINAL, Some(&[3])))
        );
        assert_eq!(queue(&mut observer, TERMINAL, Some(&[3])), None);
        assert_eq!(
            queue(&mut observer, TERMINAL, Some(&[3, 4])),
            Some(notice(TERMINAL, Some(&[4])))
        );
        assert_eq!(
            queue(&mut observer, TERMINAL, None),
            Some(notice(TERMINAL, None))
        );
        assert_eq!(queue(&mut observer, TERMINAL, Some(&[5])), None);
        // Another task is news while the first one's hint waits.
        assert_eq!(
            queue(&mut observer, TASK, Some(&[3, 4])),
            Some(notice(TASK, Some(&[4])))
        );
        assert_eq!(
            queue(&mut observer, TASK | HOME, Some(&[4])),
            Some(notice(HOME, None))
        );
        assert_eq!(queue(&mut observer, TASK, None), Some(notice(TASK, None)));
        // Every task's hint covers each single one.
        assert_eq!(queue(&mut observer, TASK, Some(&[5])), None);
        assert_eq!(
            queue(&mut observer, STORAGE, None),
            Some(notice(STORAGE, None))
        );
        assert_eq!(queue(&mut observer, TASK | HOME | STORAGE, None), None);
        // A request starts; queued callback payloads remain valid.
        observer.clear();
        assert_eq!(
            queue(&mut observer, TERMINAL, Some(&[3])),
            Some(notice(TERMINAL, Some(&[3])))
        );
        // A change no task view shows reaches Home only.
        assert_eq!(
            queue(&mut observer, TASK | HOME, Some(&[])),
            Some(notice(HOME, None))
        );
        assert_eq!(
            queue(&mut observer, TASK, Some(&[3])),
            Some(notice(TASK, Some(&[3])))
        );
        observer.callback = None;
        assert!(queue(&mut observer, STORAGE, None).is_none());
    }

    #[test]
    fn notices_reach_the_page_as_scopes_and_task_ids() {
        let notice = Notice {
            scopes: TASK | HOME,
            tasks: Some(vec![3, 4]),
        };
        assert_eq!(
            serde_json::to_value(notice).unwrap(),
            json!({ "scopes": 3, "tasks": [3, 4] })
        );
        let every = Notice {
            scopes: TASK,
            tasks: None,
        };
        assert_eq!(
            serde_json::to_value(every).unwrap(),
            json!({ "scopes": 1, "tasks": null })
        );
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

    #[test]
    fn only_a_stale_terminal_id_or_cursor_asks_the_page_to_rejoin() {
        for stale in [
            app_core::StaleTerminal::Restarted,
            app_core::StaleTerminal::Cursor,
        ] {
            let error = anyhow::Error::new(stale).context("terminal_read");
            assert_eq!(super::failure_response(&error)["stale_terminal"], true);
        }
        assert_eq!(
            super::failure_response(&anyhow::anyhow!("Open the terminal first"))["stale_terminal"],
            false
        );
    }

    fn call(input: &str) -> Value {
        serde_json::from_str(&super::request(input.as_bytes())).unwrap()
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
    fn requests_reject_invalid_input_and_reopen_after_shutdown() -> Result<()> {
        assert_eq!(
            call(r#"{"op":"shutdown_status"}"#),
            json!({"ok": true, "data": {
                "running_tasks": 0, "creating_task": false, "connecting": false
            }})
        );
        for input in [
            String::new(),
            "{".to_string(),
            "x".repeat(1024 * 1024 + 1),
            r#"{"op":"shutdown","unrecognized":true}"#.into(),
        ] {
            assert_eq!(call(&input)["ok"], false);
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
        let input = json!({"op":"open","directory":project.root.path()}).to_string();
        let opened = call(&input);
        assert_eq!(opened["ok"], true, "{opened}");
        // A reloaded page opens the same folder again, by any path to it;
        // another folder stays refused.
        let canonical = project.root.path().canonicalize()?;
        assert_ne!(canonical, project.root.path());
        let reopened = call(&json!({"op":"open","directory":canonical}).to_string());
        assert_eq!(reopened["ok"], true, "{reopened}");
        // Background probes and storage status may move between the calls.
        for key in ["tasks", "directory"] {
            assert_eq!(reopened["data"][key], opened["data"][key], "{key}");
        }
        let other = tempfile::tempdir()?;
        let refused = call(&json!({"op":"open","directory":other.path()}).to_string());
        assert!(
            refused["error"].as_str().unwrap().contains("already open"),
            "{refused}"
        );
        // Discovery starts and stops a native child. A borrowed thread mask must
        // not leak into that child, even though the caller blocks SIGTERM.
        let connect = json!({"op":"connect", "client":{"provider":"codex","executable":client.executable}, "workspace":project.workspace, "max_percent":90.0}).to_string();
        let connected = call(&connect);
        assert_eq!(connected["ok"], true, "{connected}");
        let mut current: libc::sigset_t = 0;
        // SAFETY: current is writable; null input queries this thread without changing it.
        unsafe {
            assert_eq!(
                libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut current),
                0
            );
            assert_eq!(libc::sigismember(&current, libc::SIGTERM), 1);
        }
        let shutdown = r#"{"op":"shutdown"}"#;
        assert_eq!(call(shutdown)["ok"], true);
        assert_eq!(call(shutdown)["ok"], true);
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
            let failed = call(&input);
            assert_eq!(failed["ok"], false, "{failed}");
            let error = failed["error"].as_str().unwrap();
            assert!(error.contains("tasks.sqlite"), "{error}");
            assert!(!error.contains("already open"), "{error}");
        }
        db.execute(
            "UPDATE tasks SET state=?1 WHERE id=?2",
            rusqlite::params![previous, project.task.id],
        )?;
        assert_eq!(call(&input)["ok"], true);
        assert_eq!(call(shutdown)["ok"], true);
        Ok(())
    }
}
