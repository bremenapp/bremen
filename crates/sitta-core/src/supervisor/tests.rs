use super::*;
use std::{
    sync::mpsc,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;

thread_local! {
    static DENIED_PID: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    // 0 denies every observation; N denies the next N, then the PID is readable.
    static DENIED_TIMES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static SNAPSHOT_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
    static WRITER_OBSERVATION: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

// Policy tests supply external-process evidence independently of other apps.
// Owned process groups still use real libproc observations; the supervisor and
// shutdown tests exercise external snapshots without this fixture.
pub(crate) struct WriterObservationFixture(Option<bool>);
impl WriterObservationFixture {
    pub(crate) fn install(stopped: bool) -> Self {
        Self(WRITER_OBSERVATION.replace(Some(stopped)))
    }
}
impl Drop for WriterObservationFixture {
    fn drop(&mut self) {
        WRITER_OBSERVATION.set(self.0);
    }
}
pub(super) fn writer_observation_result() -> Option<bool> {
    WRITER_OBSERVATION.get()
}

pub(super) fn check_observation(pid: i32) -> Result<()> {
    if DENIED_PID.get() == Some(pid) {
        let left = DENIED_TIMES.get();
        if left == 1 {
            DENIED_PID.set(None);
        }
        if left > 0 {
            DENIED_TIMES.set(left - 1);
        }
        return Err(io::Error::from_raw_os_error(libc::EPERM)).context("process inspection denied");
    }
    Ok(())
}
struct ObservationFailure;
impl ObservationFailure {
    fn install(pid: i32) -> Self {
        DENIED_TIMES.set(0);
        DENIED_PID.set(Some(pid));
        Self
    }
    fn install_transient(pid: i32, times: u32) -> Self {
        DENIED_TIMES.set(times);
        DENIED_PID.set(Some(pid));
        Self
    }
}
impl Drop for ObservationFailure {
    fn drop(&mut self) {
        DENIED_PID.set(None);
        DENIED_TIMES.set(0);
    }
}
pub(super) fn after_group_snapshot() {
    SNAPSHOT_HOOK.with_borrow_mut(|hook| {
        if let Some(hook) = hook {
            hook();
        }
    });
}
struct SnapshotHook;
impl SnapshotHook {
    fn install(hook: impl FnMut() + 'static) -> Self {
        SNAPSHOT_HOOK.with_borrow_mut(|slot| {
            assert!(slot.is_none());
            *slot = Some(Box::new(hook));
        });
        Self
    }
}
impl Drop for SnapshotHook {
    fn drop(&mut self) {
        SNAPSHOT_HOOK.with_borrow_mut(|slot| *slot = None);
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
fn model() -> ModelId {
    ModelId {
        provider: "fixture".into(),
        account: "local".into(),
        product: "test".into(),
        model: "process".into(),
    }
}
fn admit(store: &mut Store, task: i64) -> Attempt {
    store
        .start_attempt(
            task,
            Assignment {
                purpose: None,
                model: model(),
                selection: Some(ExecutionSelection {
                    preferences: ExecutionPreferences::default(),
                    effort: Effort::ModelDefined,
                    reason: "fixture execution selection".into(),
                }),
                role: "implementation".into(),
                crew: None,
                billing: Billing::Subscription,
                writes_workspace: true,
            },
            &Policy {
                account_credits: Default::default(),
                revision: "test".into(),
                models: vec![ModelPolicy {
                    model: model(),
                    allow_workspace_write: true,
                    limits: vec![QuotaLimit {
                        continue_until_reset: None,
                        window: "test".into(),
                        max_percent: 80.0,
                        max_age_ms: 30_000,
                    }],
                }],
            },
            &[QuotaObservation {
                bucket: Bucket {
                    provider: "fixture".into(),
                    account: "local".into(),
                    product: "test".into(),
                    window: "test".into(),
                },
                used_percent: 0.0,
                observed_ms: now(),
                resets_ms: now() + 60_000,
                window_not_started: false,
            }],
            "local process test",
        )
        .unwrap()
}
struct Project {
    root: TempDir,
    store: Store,
    task: Task,
    attempt: Attempt,
}
impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store
            .create_task("exercise owned execution", &workspace)
            .unwrap();
        let attempt = admit(&mut store, task.id);
        Self {
            root,
            store,
            task,
            attempt,
        }
    }
    fn reopen(&self) -> Store {
        Store::open(&self.root.path().join("tasks.sqlite")).unwrap()
    }
    fn marker(&self, name: &str) -> PathBuf {
        self.task.workspace.join(name)
    }
}
fn command(script: &str) -> ProcessCommand {
    let mut spec = ProcessCommand::new("/usr/bin/python3");
    spec.args = vec!["-c".into(), script.into()];
    spec
}

#[test]
fn local_command_gate_rechecks_cancellation_and_workspace_changes() {
    for cancelled in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store.create_task("gate test", &workspace).unwrap();
        let request = CommandRequest {
            program: "/usr/bin/python3".into(),
            args: vec![
                "-c".into(),
                "from pathlib import Path; Path('executed').touch()".into(),
            ],
            directory: ".".into(),
        };
        let run = store
            .admit_command(
                task.id,
                request,
                &CommandPermission {
                    policy_revision: "fixture".into(),
                    allowed: true,
                    reason: "reviewed fixture".into(),
                },
                None,
            )
            .unwrap();
        let mut other = Store::open(&store.path).unwrap();
        let result = RunningProcess::spawn_owned_at_gate(
            &mut store,
            ProcessOwner::Command { command_id: run.id },
            command("from pathlib import Path; Path('executed').touch()"),
            |_| {
                if cancelled {
                    other
                        .request_command_stop(run.id, Outcome::Cancelled)
                        .unwrap();
                } else {
                    fs::write(workspace.join("user-edit"), "changed").unwrap();
                }
            },
        );
        assert!(result.is_err());
        assert!(!workspace.join("executed").exists());
        let saved = store.command(run.id).unwrap();
        assert_eq!(saved.process.unwrap().phase, ProcessPhase::NeverExecuted);
        assert!(saved.stop.unwrap().confirmed());
        assert_eq!(
            saved.outcome,
            Some(if cancelled {
                Outcome::Cancelled
            } else {
                Outcome::Failed
            })
        );
    }
}
fn local_only(id: i64) -> ProviderStop {
    // This test fixture has no remote calls or detached children. The
    // supervisor still has to prove the actual local group has stopped.
    ProviderStop {
        scope: crate::StopScope::AllWriters,
        attempt_id: Some(id),
        provider_finished: true,
        external_writers_stopped: true,
        detail: "reviewed local fixture creates only children in its owned group".into(),
    }
}
fn until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "condition timed out");
        thread::sleep(Duration::from_millis(10));
    }
}
const WRITERS: &str = r#"
import os, signal, time
from pathlib import Path
signal.signal(signal.SIGTERM, signal.SIG_IGN)
os.fork()
Path('ready-' + str(os.getpid())).write_text('ready')
while True:
    with open('writes', 'a') as f: f.write(str(os.getpid()) + '\n')
    time.sleep(.01)
"#;

#[test]
fn stop_cleans_signal_resistant_children_before_releasing_workspace() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(&mut p.store, p.attempt.id, command(WRITERS)).unwrap();
    until(|| {
        fs::read_dir(&p.task.workspace)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("ready-"))
            .count()
            == 2
    });
    assert_eq!(
        p.store.process(p.attempt.id).unwrap().unwrap().phase,
        ProcessPhase::Running
    );
    let proof = running
        .stop(&mut p.store, Outcome::Fallback, local_only(p.attempt.id))
        .unwrap();
    assert!(proof.confirmed());
    let record = p.store.process(p.attempt.id).unwrap().unwrap();
    assert_eq!(record.exit_signal, Some(libc::SIGKILL));
    let before = fs::read(p.marker("writes")).unwrap();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(before, fs::read(p.marker("writes")).unwrap());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Waiting);
    let next = admit(&mut p.store, p.task.id);
    assert_eq!(next.previous_attempt, Some(p.attempt.id));
}

#[test]
fn signal_permission_error_requires_fresh_group_termination() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command("import sys; sys.stdin.read()"),
    )
    .unwrap();
    let leader = running.record.leader.as_ref().unwrap().clone();
    assert!(signal_error(
        &leader,
        running.child.as_ref(),
        io::Error::from_raw_os_error(libc::EPERM)
    )
    .is_err());
    drop(running.take_stdin());
    until(|| running.poll(&mut p.store).unwrap().is_some());
    // The unreaped child keeps the group identity pinned through this check.
    signal_error(
        &leader,
        running.child.as_ref(),
        io::Error::from_raw_os_error(libc::EPERM),
    )
    .unwrap();
    assert!(signal_error(
        &leader,
        running.child.as_ref(),
        io::Error::from_raw_os_error(libc::EINVAL)
    )
    .is_err());
    assert!(running
        .finish(&mut p.store, local_only(p.attempt.id))
        .unwrap()
        .confirmed());
}

#[test]
fn signal_permission_error_rechecks_exit_after_group_snapshot() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command("import sys; sys.stdin.read()"),
    )
    .unwrap();
    let leader = running.record.leader.as_ref().unwrap().clone();
    let pid = leader.pid;
    let mut stdin = running.take_stdin();
    let hook = SnapshotHook::install(move || {
        if stdin.is_some() {
            drop(stdin.take());
            until(|| {
                let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
                assert_eq!(
                    unsafe {
                        libc::waitid(
                            libc::P_PID,
                            pid as u32,
                            info.as_mut_ptr(),
                            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                        )
                    },
                    0
                );
                unsafe { info.assume_init().si_pid == pid }
            });
        }
    });
    let result = signal_error(
        &leader,
        running.child.as_ref(),
        io::Error::from_raw_os_error(libc::EPERM),
    );
    drop(hook);
    assert!(running
        .finish(&mut p.store, local_only(p.attempt.id))
        .unwrap()
        .confirmed());
    result.unwrap();
}

#[test]
fn signal_permission_error_does_not_hide_a_live_descendant() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command(
            r#"
import os, sys, time
from pathlib import Path
if os.fork() == 0:
    Path('ready').touch()
    while True: time.sleep(.01)
sys.stdin.read()
"#,
        ),
    )
    .unwrap();
    until(|| p.marker("ready").exists());
    drop(running.take_stdin());
    until(|| running.poll(&mut p.store).unwrap().is_some());
    let result = signal_error(
        running.record.leader.as_ref().unwrap(),
        running.child.as_ref(),
        io::Error::from_raw_os_error(libc::EPERM),
    );
    assert!(running
        .stop(&mut p.store, Outcome::Cancelled, local_only(p.attempt.id))
        .unwrap()
        .confirmed());
    assert!(result.is_err());
}

#[test]
fn normal_exit_drains_both_streams_and_requires_independent_completion() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(&mut p.store, p.attempt.id, command(
        "import sys; from pathlib import Path; sys.stdout.write('a'*200000); sys.stderr.write('b'*200000); Path('result').write_text('done')")).unwrap();
    let mut stdout = running.take_stdout().unwrap();
    let mut stderr = running.take_stderr().unwrap();
    let out = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let err = thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).unwrap();
        bytes
    });
    until(|| running.poll(&mut p.store).unwrap().is_some());
    assert!(running
        .finish(&mut p.store, local_only(p.attempt.id))
        .unwrap()
        .confirmed());
    assert_eq!(out.join().unwrap(), vec![b'a'; 200000]);
    assert_eq!(err.join().unwrap(), vec![b'b'; 200000]);
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Waiting);
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().outcome,
        Some(Outcome::Succeeded)
    );
    assert!(
        p.store.report(p.task.id).unwrap().tokens[0]
            .tokens
            .incomplete
    );
}

#[test]
fn diagnostics_name_the_process_boundaries_without_arguments_or_environment() {
    let log = crate::diagnostics::install_for_tests();
    let mut p = Project::new();
    let mut spec =
        command("import os; raise SystemExit(0 if os.environ['SITTA_TEST_SECRET'] else 1)");
    spec.args.push("--token=ARGUMENT-SECRET-7f3a".into());
    spec.env
        .insert("SITTA_TEST_SECRET".into(), "ENVIRONMENT-SECRET-9c1d".into());
    let mut running = RunningProcess::spawn(&mut p.store, p.attempt.id, spec).unwrap();
    let pid = running.record().leader.as_ref().unwrap().pid;
    until(|| running.poll(&mut p.store).unwrap().is_some());
    running
        .finish(&mut p.store, local_only(p.attempt.id))
        .unwrap();
    crate::diagnostics::flush(Duration::from_secs(5));
    let text = fs::read_to_string(log).unwrap();
    let id = p.attempt.id;
    for expected in [
        format!(" process attempt {id} started python3 pid={pid}\n"),
        format!(" process attempt {id} exited code=Some(0) signal=None\n"),
        format!(" process attempt {id} stop evidence: owned_processes_stopped=true provider_finished=true external_writers_stopped=true scope=AllWriters\n"),
    ] {
        assert!(text.contains(&expected), "missing {expected:?} in {text}");
    }
    assert!(!text.contains("ARGUMENT-SECRET") && !text.contains("ENVIRONMENT-SECRET"));
    assert!(!text.contains("SITTA_TEST_SECRET") && !text.contains("SystemExit"));
}

#[test]
fn nonzero_exit_keeps_failure_status() {
    let mut p = Project::new();
    let mut running =
        RunningProcess::spawn(&mut p.store, p.attempt.id, command("raise SystemExit(7)")).unwrap();
    until(|| running.poll(&mut p.store).unwrap().is_some());
    assert!(running
        .finish(&mut p.store, local_only(p.attempt.id))
        .unwrap()
        .confirmed());
    assert_eq!(
        p.store.process(p.attempt.id).unwrap().unwrap().exit_code,
        Some(7)
    );
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().outcome,
        Some(Outcome::Failed)
    );
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Waiting);
}

#[test]
fn exit_zero_without_provider_cleanup_keeps_lease() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(&mut p.store, p.attempt.id, command("pass")).unwrap();
    until(|| running.poll(&mut p.store).unwrap().is_some());
    let proof = running
        .finish(&mut p.store, ProviderStop::default())
        .unwrap();
    assert!(proof.owned_processes_stopped);
    assert!(!proof.confirmed());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    until(|| Claim::acquire(&p.store, p.attempt.id).is_ok());
    let wrong = recover(&mut p.store, p.attempt.id, local_only(p.attempt.id + 1)).unwrap();
    assert!(!wrong.confirmed());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    assert!(
        recover(&mut p.store, p.attempt.id, local_only(p.attempt.id))
            .unwrap()
            .confirmed()
    );
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Waiting);
}

#[test]
fn cancellation_is_stored_before_signal_and_survives_reconciliation() {
    let mut p = Project::new();
    let mut spec = command(
        r#"
import signal, time, sqlite3, json, os
from pathlib import Path
def stop(sig, frame):
    db = sqlite3.connect(os.environ['TASK_DB'])
    state = json.loads(db.execute('select data from attempts where id=?', (int(os.environ['ATTEMPT']),)).fetchone()[0])
    Path('cancel-observed').write_text(state['stop_requested'])
    raise SystemExit(0)
signal.signal(signal.SIGTERM, stop)
Path('ready').touch()
while True: time.sleep(.01)
"#,
    );
    spec.env
        .insert("TASK_DB".into(), p.store.path.as_os_str().to_owned());
    spec.env
        .insert("ATTEMPT".into(), p.attempt.id.to_string().into());
    let mut running = RunningProcess::spawn(&mut p.store, p.attempt.id, spec).unwrap();
    until(|| p.marker("ready").exists());
    let proof = running
        .stop(&mut p.store, Outcome::Cancelled, ProviderStop::default())
        .unwrap();
    assert!(!proof.confirmed());
    assert_eq!(
        fs::read_to_string(p.marker("cancel-observed")).unwrap(),
        "Cancelled"
    );
    let mut reopened = p.reopen();
    until(|| Claim::acquire(&reopened, p.attempt.id).is_ok());
    recover(&mut reopened, p.attempt.id, local_only(p.attempt.id)).unwrap();
    assert_eq!(
        reopened.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
    reopened.resume_task(p.task.id).unwrap();
    admit(&mut reopened, p.task.id);
}

#[test]
fn exec_failure_is_recorded_and_the_attempt_cannot_launch_twice() {
    let mut p = Project::new();
    assert!(RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        ProcessCommand::new("/sitta-no-such-executable")
    )
    .is_err());
    assert_eq!(
        p.store.process(p.attempt.id).unwrap().unwrap().phase,
        ProcessPhase::NeverExecuted
    );
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Waiting);
    assert_eq!(
        p.store.report(p.task.id).unwrap().attempts[0].submitted_turns,
        Some(0)
    );
    assert!(RunningProcess::spawn(&mut p.store, p.attempt.id, command("pass")).is_err());
    let next = admit(&mut p.store, p.task.id);
    let mut run = RunningProcess::spawn(
        &mut p.store,
        next.id,
        command("import time; time.sleep(30)"),
    )
    .unwrap();
    let mut other = p.reopen();
    assert!(RunningProcess::spawn(&mut other, next.id, command("pass")).is_err());
    assert!(recover(&mut other, next.id, local_only(next.id)).is_err());
    run.stop(&mut p.store, Outcome::Cancelled, local_only(next.id))
        .unwrap();
}

#[test]
fn cancellation_expired_admission_and_file_changes_abort_the_gate() {
    for scenario in ["cancelled", "expired", "edited"] {
        let mut p = Project::new();
        let mut other = p.reopen();
        let id = p.attempt.id;
        let result = RunningProcess::spawn_at_gate(
            &mut p.store,
            id,
            command("from pathlib import Path; Path('executed').touch()"),
            |_| {
                if scenario == "cancelled" {
                    other.request_stop(id, Outcome::Cancelled).unwrap();
                } else if scenario == "edited" {
                    fs::write(
                        other
                            .task(other.attempt(id).unwrap().task_id)
                            .unwrap()
                            .workspace
                            .join("user-edit"),
                        "changed",
                    )
                    .unwrap();
                } else {
                    // Expire the real persisted admission before gate release.
                    let raw: String = other
                        .db
                        .query_row(
                            "SELECT data FROM events WHERE attempt_id=?1 AND kind='admitted'",
                            [id],
                            |r| r.get(0),
                        )
                        .unwrap();
                    let mut value: serde_json::Value = serde_json::from_str(&raw).unwrap();
                    value[1][0]["observed_ms"] = serde_json::json!(0);
                    other
                        .db
                        .execute(
                            "UPDATE events SET data=?2 WHERE attempt_id=?1 AND kind='admitted'",
                            rusqlite::params![id, value.to_string()],
                        )
                        .unwrap();
                }
            },
        );
        assert!(result.is_err());
        assert!(!p.marker("executed").exists());
        assert_eq!(
            p.store.process(id).unwrap().unwrap().phase,
            ProcessPhase::NeverExecuted
        );
        assert_eq!(
            p.store.task(p.task.id).unwrap().state,
            if scenario == "cancelled" {
                TaskState::Interrupted
            } else {
                TaskState::Waiting
            }
        );
    }
}

// This test also serves as an isolated host for SIGKILL tests below. It is not
// installed as an executable or used as a second/mock runtime implementation.
#[test]
#[ignore = "subprocess fixture launched by the crash tests"]
fn crash_host() {
    let Ok(path) = std::env::var("SITTA_TEST_HOST_DB") else {
        return;
    };
    let id: i64 = std::env::var("SITTA_TEST_HOST_ATTEMPT")
        .unwrap()
        .parse()
        .unwrap();
    let stage = std::env::var("SITTA_TEST_HOST_STAGE").unwrap();
    let ready = PathBuf::from(std::env::var("SITTA_TEST_HOST_READY").unwrap());
    let mut store = Store::open(&PathBuf::from(path)).unwrap();
    let running = RunningProcess::spawn_at_gate(&mut store, id, command(WRITERS), |_| {
        if stage == "gate" {
            fs::write(&ready, "registered").unwrap();
            loop {
                thread::park();
            }
        }
    })
    .unwrap();
    fs::write(&ready, "running").unwrap();
    let _running = running;
    loop {
        thread::park();
    }
}
fn host(p: &Project, stage: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "supervisor::tests::crash_host",
            "--ignored",
            "--nocapture",
        ])
        .env("SITTA_TEST_HOST_DB", &p.store.path)
        .env("SITTA_TEST_HOST_ATTEMPT", p.attempt.id.to_string())
        .env("SITTA_TEST_HOST_STAGE", stage)
        .env("SITTA_TEST_HOST_READY", p.root.path().join("host-ready"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap()
}
struct HostGuard(Child);
impl Drop for HostGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn supervisor_sigkill_before_exec_never_starts_command() {
    let mut p = Project::new();
    let mut host = HostGuard(host(&p, "gate"));
    until(|| p.root.path().join("host-ready").exists());
    let record = p.store.process(p.attempt.id).unwrap().unwrap();
    assert_eq!(record.phase, ProcessPhase::Registered);
    assert!(!p.marker("writes").exists());
    assert!(recover(&mut p.store, p.attempt.id, local_only(p.attempt.id)).is_err());
    host.0.kill().unwrap();
    host.0.wait().unwrap();
    until(|| {
        observe(record.leader.as_ref().unwrap().pid)
            .unwrap()
            .is_none_or(|p| p.zombie)
    });
    // Registered is conservatively possibly executed; missing provider proof blocks.
    until(|| Claim::acquire(&p.store, p.attempt.id).is_ok());
    let proof = recover(&mut p.store, p.attempt.id, ProviderStop::default()).unwrap();
    assert!(proof.owned_processes_stopped);
    assert!(!proof.confirmed());
    assert!(!p.marker("writes").exists());
}

#[test]
fn supervisor_sigkill_during_execution_requires_fresh_cleanup_and_keeps_cancel() {
    let mut p = Project::new();
    let mut host = HostGuard(host(&p, "running"));
    until(|| p.root.path().join("host-ready").exists() && p.marker("writes").exists());
    assert!(recover(&mut p.store, p.attempt.id, local_only(p.attempt.id)).is_err());
    p.store
        .request_stop(p.attempt.id, Outcome::Cancelled)
        .unwrap();
    host.0.kill().unwrap();
    host.0.wait().unwrap();
    let mut reopened = p.reopen();
    assert_eq!(reopened.task(p.task.id).unwrap().state, TaskState::Stopping);
    assert!(
        recover(&mut reopened, p.attempt.id, local_only(p.attempt.id))
            .unwrap()
            .confirmed()
    );
    assert_eq!(
        reopened.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
    let before = fs::read(p.marker("writes")).unwrap();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(before, fs::read(p.marker("writes")).unwrap());
}

#[test]
fn stale_pid_identity_never_signals_an_unrelated_process() {
    let mut p = Project::new();
    let mut unrelated = HostGuard(
        Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    let mut identity = observe(unrelated.0.id() as i32).unwrap().unwrap().identity;
    identity.started_seconds -= 1;
    let mut record = p.store.prepare_process(p.attempt.id).unwrap();
    record.leader = Some(identity.clone());
    record.members = vec![identity];
    record.phase = ProcessPhase::Registered;
    p.store.save_process(&record).unwrap();
    assert!(recover(&mut p.store, p.attempt.id, local_only(p.attempt.id)).is_err());
    assert!(unrelated.0.try_wait().unwrap().is_none());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    assert!(crate::store::workspace_free(&p.store.db, &p.task.workspace).is_err());
}

#[test]
fn dropped_handle_requires_reconciliation_and_does_not_release_lease() {
    let mut p = Project::new();
    let running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command("import time; time.sleep(30)"),
    )
    .unwrap();
    let pid = running.record.leader.as_ref().unwrap().pid;
    drop(running);
    until(|| observe(pid).unwrap().is_none_or(|p| p.zombie));
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Running);
    until(|| Claim::acquire(&p.store, p.attempt.id).is_ok());
    assert!(
        recover(&mut p.store, p.attempt.id, local_only(p.attempt.id))
            .unwrap()
            .confirmed()
    );
}

#[test]
fn completed_claim_unlocks_despite_an_unrelated_pre_exec_child() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "supervisor::tests::claim_inheritance_host",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "isolated fork fixture for supervisor claim lifetime"]
fn claim_inheritance_host() {
    struct ChildGuard {
        pid: i32,
        gate: UnixStream,
    }
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.gate.write_all(&[1]);
            unsafe { libc::waitpid(self.pid, std::ptr::null_mut(), 0) };
        }
    }
    let p = Project::new();
    let claim = Claim::acquire(&p.store, p.attempt.id).unwrap();
    let worker = Claim {
        _file: Arc::clone(&claim._file),
    };
    drop(claim);
    assert!(
        Claim::acquire(&p.store, p.attempt.id).is_err(),
        "startup worker still owns the claim"
    );
    let (parent, child) = UnixStream::pair().unwrap();
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        unsafe {
            libc::close(parent.as_raw_fd());
            let mut byte = 0u8;
            libc::read(child.as_raw_fd(), (&mut byte as *mut u8).cast(), 1);
            libc::_exit(0);
        }
    }
    let _child = ChildGuard { pid, gate: parent };
    drop(child);
    drop(worker);
    assert!(
        Claim::acquire(&p.store, p.attempt.id).is_ok(),
        "completed owner must release despite an unrelated inherited descriptor"
    );
}

#[test]
fn prepared_launch_recovery_preserves_tasks() {
    let p = Project::new();
    let id = p.attempt.id;
    let task = p.task.id;
    let mut reopened = p.reopen();
    assert_eq!(reopened.task(task).unwrap().state, TaskState::Running);
    reopened.prepare_process(id).unwrap();
    drop(reopened);
    let mut reopened = p.reopen();
    assert!(recover(&mut reopened, id, ProviderStop::default())
        .unwrap()
        .confirmed());
    assert_eq!(reopened.task(task).unwrap().state, TaskState::Waiting);
    assert_eq!(reopened.attempt(id).unwrap().outcome, Some(Outcome::Failed));
}

#[test]
fn normal_leader_exit_still_cleans_its_background_child() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command(
            r#"
import os, time, signal
from pathlib import Path
if os.fork() == 0:
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    Path('child-ready').touch()
    while True:
        with open('background', 'a') as f: f.write('x')
        time.sleep(.01)
"#,
        ),
    )
    .unwrap();
    until(|| p.marker("child-ready").exists());
    until(|| running.poll(&mut p.store).unwrap().is_some());
    assert!(running
        .finish(&mut p.store, local_only(p.attempt.id))
        .unwrap()
        .confirmed());
    let before = fs::read(p.marker("background")).unwrap();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(before, fs::read(p.marker("background")).unwrap());
}

#[test]
fn detached_writer_cannot_be_mistaken_for_confirmed_cleanup() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command(
            r#"
import os, time
from pathlib import Path
if os.fork() == 0:
    os.setsid()
    Path('detached-pid').write_text(str(os.getpid()))
    while True:
        with open('detached-writes', 'a') as f: f.write('x')
        time.sleep(.01)
"#,
        ),
    )
    .unwrap();
    until(|| p.marker("detached-writes").exists());
    let pid: i32 = fs::read_to_string(p.marker("detached-pid"))
        .unwrap()
        .parse()
        .unwrap();
    let identity = observe(pid).unwrap().unwrap().identity;
    struct DetachedGuard(ProcessIdentity);
    impl Drop for DetachedGuard {
        fn drop(&mut self) {
            if observe(self.0.pid)
                .ok()
                .flatten()
                .is_some_and(|p| p.identity == self.0)
            {
                unsafe {
                    libc::kill(self.0.pid, libc::SIGKILL);
                }
            }
        }
    }
    let detached = DetachedGuard(identity);
    until(|| running.poll(&mut p.store).unwrap().is_some());
    let proof = running
        .finish(&mut p.store, ProviderStop::default())
        .unwrap();
    assert!(proof.owned_processes_stopped);
    assert!(!proof.external_writers_stopped);
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    let before = fs::read(p.marker("detached-writes")).unwrap().len();
    until(|| fs::read(p.marker("detached-writes")).unwrap().len() > before);
    drop(detached);
    until(|| observe(pid).unwrap().is_none_or(|p| p.zombie));
}

#[test]
fn core_refuses_release_while_supervised_group_is_running() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command("import time; time.sleep(30)"),
    )
    .unwrap();
    assert!(p
        .store
        .finish_attempt(
            p.attempt.id,
            Outcome::Succeeded,
            evidence(p.attempt.id, true, local_only(p.attempt.id))
        )
        .is_err());
    assert!(p
        .store
        .reconcile_stop(
            p.attempt.id,
            evidence(p.attempt.id, true, local_only(p.attempt.id))
        )
        .is_err());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Running);
    assert!(p.store.attempt(p.attempt.id).unwrap().ended_ms.is_none());
    running
        .stop(&mut p.store, Outcome::Cancelled, local_only(p.attempt.id))
        .unwrap();
}

#[test]
fn cleanup_failure_to_save_checkpoint_keeps_lease_until_repaired() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command("import time; time.sleep(30)"),
    )
    .unwrap();
    let moved = p.root.path().join("temporarily-moved");
    fs::rename(&p.task.workspace, &moved).unwrap();
    assert!(running
        .stop(&mut p.store, Outcome::Cancelled, local_only(p.attempt.id))
        .is_err());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Stopping);
    assert!(p.store.attempt(p.attempt.id).unwrap().ended_ms.is_none());
    assert_eq!(
        p.store.process(p.attempt.id).unwrap().unwrap().phase,
        ProcessPhase::GroupStopped
    );
    fs::rename(&moved, &p.task.workspace).unwrap();
    until(|| Claim::acquire(&p.store, p.attempt.id).is_ok());
    assert!(running
        .stop(&mut p.store, Outcome::Cancelled, local_only(p.attempt.id))
        .unwrap()
        .confirmed());
    assert_eq!(
        p.store.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
}

#[test]
fn momentary_inspection_refusal_during_cleanup_is_retried() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command("import time; time.sleep(30)"),
    )
    .unwrap();
    let leader = p
        .store
        .process(p.attempt.id)
        .unwrap()
        .unwrap()
        .leader
        .unwrap();
    let _denied = ObservationFailure::install_transient(leader.pid, 3);
    let proof = running
        .stop(&mut p.store, Outcome::Cancelled, local_only(p.attempt.id))
        .unwrap();
    assert!(proof.confirmed());
    assert_eq!(
        p.store.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
    assert_eq!(
        p.store.process(p.attempt.id).unwrap().unwrap().phase,
        ProcessPhase::GroupStopped
    );
}

#[test]
fn inspection_failure_blocks_cancellation_and_recovery_without_releasing_ownership() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command("import time; time.sleep(30)"),
    )
    .unwrap();
    let leader = p
        .store
        .process(p.attempt.id)
        .unwrap()
        .unwrap()
        .leader
        .unwrap();
    let denied = ObservationFailure::install(leader.pid);
    assert!(running
        .stop(&mut p.store, Outcome::Cancelled, local_only(p.attempt.id))
        .is_err());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    let attempt = p.store.attempt(p.attempt.id).unwrap();
    assert!(attempt.ended_ms.is_none() && attempt.stop.is_none());
    assert_eq!(attempt.stop_requested, Some(Outcome::Cancelled));
    assert!(Claim::acquire(&p.store, p.attempt.id).is_err());
    assert!(crate::store::workspace_free(&p.store.db, &p.task.workspace).is_err());
    drop(running);
    drop(denied);
    until(|| Claim::acquire(&p.store, p.attempt.id).is_ok());
    let denied = ObservationFailure::install(leader.pid);
    let mut reopened = p.reopen();
    assert!(recover(&mut reopened, p.attempt.id, local_only(p.attempt.id)).is_err());
    assert_eq!(reopened.task(p.task.id).unwrap().state, TaskState::Blocked);
    assert!(crate::store::workspace_free(&reopened.db, &p.task.workspace).is_err());
    drop(denied);
    assert!(
        recover(&mut reopened, p.attempt.id, local_only(p.attempt.id))
            .unwrap()
            .confirmed()
    );
    assert_eq!(
        reopened.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
}

#[test]
fn command_inspection_failure_blocks_poll_settle_cancel_and_recovery() {
    for operation in ["poll", "settle", "cancel"] {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store
            .create_task("command inspection failure", &workspace)
            .unwrap();
        let workspace = task.workspace.clone();
        let mut running = crate::commands::RunningCommand::start(
            &mut store,
            task.id,
            CommandRequest {
                program: "/usr/bin/python3".into(),
                args: vec!["-c".into(), "pass".into()],
                directory: ".".into(),
            },
            &CommandPermission {
                policy_revision: "fixture".into(),
                allowed: true,
                reason: "reviewed fixture".into(),
            },
        )
        .unwrap();
        let id = running.id();
        let owner = ProcessOwner::Command { command_id: id };
        until(|| running.poll(&mut store, Duration::ZERO).unwrap());
        let pid = store
            .command(id)
            .unwrap()
            .process
            .unwrap()
            .leader
            .unwrap()
            .pid;
        let denied = ObservationFailure::install(pid);
        match operation {
            "poll" => assert!(running.poll(&mut store, Duration::ZERO).is_err()),
            "settle" => assert!(running.settle(&mut store).is_err()),
            "cancel" => assert!(running.cancel(&mut store, CommandStop::default()).is_err()),
            _ => unreachable!(),
        }
        assert_eq!(store.task(task.id).unwrap().state, TaskState::Blocked);
        let saved = store.command(id).unwrap();
        assert!(saved.ended_ms.is_none() && saved.stop.is_none());
        assert_eq!(
            saved.stop_requested,
            (operation == "cancel").then_some(Outcome::Cancelled)
        );
        assert!(Claim::acquire_owner(&store, owner).is_err());
        assert!(crate::store::workspace_free(&store.db, &workspace).is_err());

        drop(running);
        until(|| Claim::acquire_owner(&store, owner).is_ok());
        let mut reopened = Store::open(&store.path).unwrap();
        assert!(crate::commands::recover(&mut reopened, id, CommandStop::default()).is_err());
        assert_eq!(reopened.task(task.id).unwrap().state, TaskState::Blocked);
        assert!(crate::store::workspace_free(&reopened.db, &workspace).is_err());

        drop(denied);
        let recovered = crate::commands::recover(
            &mut reopened,
            id,
            CommandStop {
                scope: crate::StopScope::AllWriters,
                command_id: Some(id),
                external_writers_stopped: true,
                detail: "reviewed local fixture does not start other writers".into(),
            },
        )
        .unwrap();
        assert!(recovered.stop.unwrap().confirmed());
        assert_eq!(
            recovered.outcome,
            Some(if operation == "cancel" {
                Outcome::Cancelled
            } else {
                Outcome::Failed
            })
        );
        assert!(crate::store::workspace_free(&reopened.db, &workspace).is_ok());
        let finished_state = reopened.task(task.id).unwrap().state;
        assert!(
            block_process_failure(&mut reopened, owner, &anyhow::anyhow!("stale owner")).is_err()
        );
        assert_eq!(reopened.task(task.id).unwrap().state, finished_state);
    }
}

#[test]
fn failed_cancel_write_retains_process_and_claim_for_retry() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        command("import time\nwhile True:\n with open('writes', 'a') as f: f.write('x')\n time.sleep(.01)"),
    )
    .unwrap();
    until(|| p.marker("writes").exists());
    let mut other = p.reopen();
    let blocker = rusqlite::Connection::open(&p.store.path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let error = running
        .stop(&mut p.store, Outcome::Cancelled, local_only(p.attempt.id))
        .unwrap_err();
    assert!(format!("{error:#}").contains("database is locked"));
    blocker.execute_batch("ROLLBACK").unwrap();
    assert!(p
        .store
        .attempt(p.attempt.id)
        .unwrap()
        .stop_requested
        .is_none());
    assert!(running.poll(&mut p.store).unwrap().is_none());
    let before = fs::metadata(p.marker("writes")).unwrap().len();
    until(|| fs::metadata(p.marker("writes")).unwrap().len() > before);
    assert!(recover(&mut other, p.attempt.id, local_only(p.attempt.id)).is_err());
    assert!(running
        .stop(&mut p.store, Outcome::Cancelled, local_only(p.attempt.id))
        .unwrap()
        .confirmed());
    assert_eq!(
        p.store.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().outcome,
        Some(Outcome::Cancelled)
    );
    let length = fs::metadata(p.marker("writes")).unwrap().len();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(length, fs::metadata(p.marker("writes")).unwrap().len());
}

#[test]
fn child_forked_after_group_snapshot_is_cleaned_before_handoff() {
    let mut p = Project::new();
    let mut spec = command(
        r#"
import os, signal, time
from pathlib import Path
root = Path(os.environ['FIXTURE_ROOT'])
if os.fork() != 0: os._exit(0)
def term(sig, frame):
    (root / 'armed').touch()
    while not (root / 'go').exists(): time.sleep(.001)
    if os.fork() == 0:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        (root / 'born.tmp').write_text(str(os.getpid()))
        (root / 'born.tmp').rename(root / 'born')
        while True:
            with open('writes', 'a') as f: f.write('x')
            time.sleep(.01)
    os._exit(0)
signal.signal(signal.SIGTERM, term)
(root / 'ready.tmp').write_text(str(os.getpid()))
(root / 'ready.tmp').rename(root / 'ready')
while True: time.sleep(.01)
"#,
    );
    spec.env
        .insert("FIXTURE_ROOT".into(), p.root.path().as_os_str().to_owned());
    let mut running = RunningProcess::spawn(&mut p.store, p.attempt.id, spec).unwrap();
    until(|| p.root.path().join("ready").exists());
    let parent_pid: i32 = fs::read_to_string(p.root.path().join("ready"))
        .unwrap()
        .parse()
        .unwrap();
    let root = p.root.path().to_owned();
    let child_identity = std::rc::Rc::new(std::cell::RefCell::new(None));
    let captured_identity = std::rc::Rc::clone(&child_identity);
    // Delay after the actual kernel snapshot, without changing its PID list.
    // The observed parent then forks and exits before individual PID inspection.
    let hook = SnapshotHook::install(move || {
        if root.join("armed").exists() && !root.join("go").exists() {
            fs::write(root.join("go"), "").unwrap();
            until(|| root.join("born").exists());
            let pid: i32 = fs::read_to_string(root.join("born"))
                .unwrap()
                .parse()
                .unwrap();
            *captured_identity.borrow_mut() = Some(observe(pid).unwrap().unwrap().identity);
            until(|| observe(parent_pid).unwrap().is_none_or(|p| p.zombie));
        }
    });
    let proof = running
        .stop(&mut p.store, Outcome::Fallback, local_only(p.attempt.id))
        .unwrap();
    drop(hook);
    let identity = child_identity.borrow().clone().unwrap();
    let survivor = observe(identity.pid)
        .unwrap()
        .filter(|p| p.identity == identity);
    // Clean even if this regression fails on an older implementation.
    if survivor.as_ref().is_some_and(|p| !p.zombie) {
        unsafe {
            libc::kill(identity.pid, libc::SIGKILL);
        }
    }
    assert!(proof.confirmed());
    assert!(
        survivor.is_none_or(|p| p.zombie),
        "cleanup missed the newly forked writer"
    );
    let before = fs::read(p.marker("writes")).unwrap();
    let next = admit(&mut p.store, p.task.id);
    assert_eq!(next.previous_attempt, Some(p.attempt.id));
    thread::sleep(Duration::from_millis(100));
    assert_eq!(before, fs::read(p.marker("writes")).unwrap());
}

#[test]
fn simultaneous_launches_only_execute_one_command() {
    let p = Project::new();
    let id = p.attempt.id;
    let (send, recv) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let mut first = p.reopen();
    let owner = thread::spawn(move || {
        let mut run =
            RunningProcess::spawn(&mut first, id, command("import time; time.sleep(30)")).unwrap();
        send.send(()).unwrap();
        held.recv().unwrap();
        run.stop(&mut first, Outcome::Cancelled, local_only(id))
            .unwrap();
    });
    recv.recv().unwrap();
    let mut second = p.reopen();
    assert!(RunningProcess::spawn(
        &mut second,
        id,
        command("from pathlib import Path; Path('duplicate').touch()")
    )
    .is_err());
    release.send(()).unwrap();
    owner.join().unwrap();
    assert!(!p.marker("duplicate").exists());
}

#[test]
fn owned_process_query_failure_keeps_cleanup_unconfirmed() {
    let mut p = Project::new();
    let mut running = RunningProcess::spawn(&mut p.store, p.attempt.id, command("pass")).unwrap();
    until(|| running.poll(&mut p.store).unwrap().is_some());
    let denied = ObservationFailure::install(running.record().leader.as_ref().unwrap().pid);
    assert!(running.cleanup_owned(&mut p.store).is_err());
    drop(denied);
    assert!(p.store.attempt(p.attempt.id).unwrap().ended_ms.is_none());
    assert!(running
        .finish(&mut p.store, local_only(p.attempt.id))
        .unwrap()
        .confirmed());
}

fn observed(pid: i32, parent: i32, started: u64) -> Observed {
    Observed {
        identity: ProcessIdentity {
            pid,
            started_seconds: started,
            started_microseconds: 0,
        },
        pgid: parent,
        parent,
        zombie: false,
    }
}

#[test]
fn final_snapshot_classifies_a_new_child_of_a_preexisting_process() {
    let baseline = vec![observed(10, 1, 1), observed(20, 1, 2)];
    let current = baseline.clone();
    // An unrelated app forks after the first cleanup observation. Its live
    // parent still has the identity recorded before our command was launched.
    let child = observed(30, 20, 3);
    let mut reads = Vec::new();
    let confirmed = final_user_snapshot(&baseline, &current, &[10, 20, 30], |pid| {
        reads.push(pid);
        Ok(current
            .iter()
            .chain(std::iter::once(&child))
            .find(|p| p.identity.pid == pid)
            .cloned())
    })
    .unwrap();
    assert!(
        confirmed,
        "a new PID alone does not establish an escaped writer"
    );
    assert_eq!(reads, [10, 20, 30, 20]);
}

#[test]
fn new_process_provenance_requires_live_ancestry_and_original_identities() {
    let baseline = vec![observed(10, 1, 1), observed(20, 1, 2)];
    let current = baseline.clone();
    let leaf = observed(40, 30, 4);
    let middle = observed(30, 20, 3);
    let mut zombie_parent = baseline[1].clone();
    zombie_parent.zombie = true;
    for (name, fresh, expected) in [
        (
            "live multi-generation ancestry",
            vec![leaf.clone(), middle.clone(), baseline[1].clone()],
            true,
        ),
        ("orphan", vec![observed(40, 1, 4)], false),
        ("parent disappeared", vec![leaf.clone()], false),
        (
            "parent is a zombie",
            vec![leaf.clone(), middle.clone(), zombie_parent],
            false,
        ),
        (
            "parent PID reused before child",
            vec![leaf.clone(), observed(30, 20, 5), baseline[1].clone()],
            false,
        ),
        (
            "baseline PID reused",
            vec![leaf.clone(), middle.clone(), observed(20, 1, 3)],
            false,
        ),
        (
            "ancestry cycle",
            vec![observed(40, 30, 4), observed(30, 40, 4)],
            false,
        ),
        ("new PID disappeared", vec![], false),
    ] {
        let result = final_user_snapshot(&baseline, &current, &[40], |pid| {
            Ok(fresh.iter().find(|p| p.identity.pid == pid).cloned())
        })
        .unwrap();
        assert_eq!(result, expected, "{name}");
    }
    for failed_pid in [40, 30, 20] {
        let error = final_user_snapshot(&baseline, &current, &[40], |pid| {
            ensure!(pid != failed_pid, "injected query failure");
            Ok([&leaf, &middle, &baseline[1]]
                .into_iter()
                .find(|p| p.identity.pid == pid)
                .cloned())
        })
        .unwrap_err();
        assert!(error.to_string().contains("injected query failure"));
    }
}

#[test]
fn final_snapshot_does_not_reclassify_changed_or_missing_known_processes() {
    let baseline = vec![observed(10, 1, 1), observed(20, 1, 2)];
    let child = observed(30, 20, 3);
    let current = vec![baseline[0].clone(), baseline[1].clone(), child.clone()];
    for changed in [
        None,
        Some(observed(30, 20, 4)),
        Some(observed(30, 10, 3)),
        Some(Observed {
            pgid: 99,
            ..child.clone()
        }),
    ] {
        assert!(!final_user_snapshot(&baseline, &current, &[30], |_| Ok(changed.clone())).unwrap());
    }
    let mut zombie = child.clone();
    zombie.zombie = true;
    assert!(
        !final_user_snapshot(&baseline, &[zombie], &[30], |_| Ok(Some(child.clone()))).unwrap()
    );
}

#[test]
fn first_snapshot_also_requires_baseline_ancestry() {
    let baseline = vec![observed(10, 1, 1), observed(20, 1, 2)];
    let mut current = baseline.clone();
    current.push(observed(30, 20, 3));
    current.push(observed(40, 30, 4));
    assert!(!unexplained_processes(&baseline, &current).unwrap());
    current[3].parent = 1;
    assert!(unexplained_processes(&baseline, &current).unwrap());
    current[3].zombie = true;
    assert!(!unexplained_processes(&baseline, &current).unwrap());
}

#[test]
fn utility_stop_confirms_descendants_before_reaping_leader() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("descendant");
    let mut child = Command::new("/usr/bin/python3")
        .arg("-c")
        .arg("import subprocess,sys; from pathlib import Path; p=subprocess.Popen(['/bin/sleep','60']); Path(sys.argv[1]).write_text(str(p.pid))")
        .arg(&marker)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    until(|| marker.exists() && peek_exit(&child).unwrap().is_some());
    let descendant: i32 = fs::read_to_string(marker).unwrap().parse().unwrap();
    assert!(!observe(descendant).unwrap().unwrap().zombie);
    let result = stop_utility_child(&mut child);
    if result.is_err() {
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.wait();
    }
    result.unwrap();
    assert!(observe(descendant).unwrap().is_none_or(|p| p.zombie));
    assert!(
        peek_exit(&child).is_err(),
        "successful cleanup must reap the leader"
    );
}

#[test]
fn utility_stop_retains_child_when_group_inspection_fails() {
    let mut child = HostGuard(
        Command::new("/bin/sleep")
            .arg("0.01")
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    until(|| peek_exit(&child.0).unwrap().is_some());
    let denied = ObservationFailure::install(child.0.id() as i32);
    assert!(stop_utility_child(&mut child.0).is_err());
    assert!(
        peek_exit(&child.0).unwrap().is_some(),
        "failure must not reap the leader"
    );
    drop(denied);
    stop_utility_child(&mut child.0).unwrap();
}

#[test]
fn unreaped_process_keeps_its_observable_identity_and_zombie_state() {
    let mut child = Command::new("/bin/sleep").arg("0.1").spawn().unwrap();
    let pid = child.id() as i32;
    let live = observe(pid).unwrap().unwrap();
    until(|| peek_exit(&child).unwrap().is_some());
    let checked = (|| -> Result<()> {
        let zombie = observe(pid)?.context("unreaped process must remain observable")?;
        ensure!(
            zombie.identity == live.identity && zombie.zombie,
            "missing zombie identity"
        );
        ensure!(
            list_pids(4, unsafe { libc::getuid() })?.contains(&pid),
            "missing listed zombie"
        );
        ensure!(
            final_user_snapshot(
                std::slice::from_ref(&live),
                std::slice::from_ref(&zombie),
                &[pid],
                observe
            )?,
            "stable zombie is not a surviving writer"
        );
        Ok(())
    })();
    child.wait().unwrap();
    checked.unwrap();
    assert!(observe(pid).unwrap().is_none());
}
