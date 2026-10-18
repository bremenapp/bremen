use super::*;
use std::{fs, path::PathBuf, thread, time::Instant};
use tempfile::TempDir;

struct Project {
    _root: TempDir,
    store: Store,
    task: Task,
}
impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store
            .create_task("run independent local checks", &workspace)
            .unwrap();
        Self {
            _root: root,
            store,
            task,
        }
    }
    fn reopen(&mut self) {
        self.store = Store::open(&self.store.path).unwrap();
    }
    fn start(&mut self, script: &str) -> RunningCommand {
        RunningCommand::start(
            &mut self.store,
            self.task.id,
            command(script),
            &permission(),
        )
        .unwrap()
    }
    fn run(&mut self, script: &str) -> CommandRun {
        let mut running = self.start(script);
        until(|| {
            running
                .poll(&mut self.store, Duration::from_millis(10))
                .unwrap()
        });
        let id = running.id();
        running.finish(&mut self.store, local_only(id)).unwrap()
    }
    fn verify(&mut self, ids: &[i64]) -> Result<i64> {
        self.store
            .record_command_verification(self.task.id, ids, "independent local test runner")
    }
}
fn command(script: &str) -> CommandRequest {
    CommandRequest {
        program: PathBuf::from("/usr/bin/python3"),
        args: vec!["-B".into(), "-c".into(), script.into()],
        directory: PathBuf::from("."),
    }
}
fn permission() -> CommandPermission {
    CommandPermission {
        policy_revision: "fixture-policy".into(),
        allowed: true,
        reason: "reviewed test invocation".into(),
    }
}
fn local_only(id: i64) -> CommandStop {
    CommandStop {
        command_id: Some(id),
        external_writers_stopped: true,
        detail: "reviewed fixture does not detach children or delegate remote work".into(),
    }
}
fn until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !condition() {
        assert!(Instant::now() < deadline, "fixture did not settle");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn actual_exit_and_both_logs_survive_reopen_without_model_usage() {
    let mut p = Project::new();
    let run = p.run("import os; os.write(1,b'output\\xff'); os.write(2,b'diagnostic')");
    assert_eq!(run.outcome, Some(Outcome::Succeeded));
    assert_eq!(run.process.unwrap().exit_code, Some(0));
    p.reopen();
    for (stream, bytes) in [
        (OutputStream::Stdout, b"output\xff".as_slice()),
        (OutputStream::Stderr, b"diagnostic".as_slice()),
    ] {
        let log = p.store.command_output(run.id, stream).unwrap();
        assert_eq!(log.bytes, bytes);
        assert!(log.closed && !log.truncated());
    }
    let report = p.store.report(p.task.id).unwrap();
    assert!(report.attempts.is_empty());
    assert!(report.tokens.is_empty());
    let verified = p.verify(&[run.id]).unwrap();
    p.store.complete_task(p.task.id, verified).unwrap();
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Completed);
}

#[test]
fn newer_failed_check_invalidates_a_pass_and_retry_uses_actual_results() {
    let mut p = Project::new();
    let pass = p.run("pass");
    let old = p.verify(&[pass.id]).unwrap();
    let fail = p.run("import sys; print('assertion failed', file=sys.stderr); sys.exit(7)");
    p.reopen();
    assert!(p.store.complete_task(p.task.id, old).is_err());
    assert!(p.verify(&[pass.id]).is_err());
    let failed = p.verify(&[fail.id]).unwrap();
    assert!(p.store.complete_task(p.task.id, failed).is_err());
    let retry = p.run("pass");
    let mixed = p.verify(&[fail.id, retry.id]).unwrap();
    assert!(p.store.complete_task(p.task.id, mixed).is_err());
    let verified = p.verify(&[retry.id]).unwrap();
    p.store.complete_task(p.task.id, verified).unwrap();
}

#[test]
fn commands_that_change_artifacts_and_later_edits_cannot_reuse_verification() {
    let mut p = Project::new();
    let changed = p.run("from pathlib import Path; Path('result').write_text('first')");
    assert!(p.verify(&[changed.id]).is_err());
    let saved = p.store.handoff(p.task.id).unwrap().checkpoint.unwrap();
    assert_eq!(
        changed.final_revision.as_ref(),
        Some(&saved.workspace_revision)
    );
    assert_eq!(
        saved.workspace_revision,
        workspace_revision(&p.task.workspace).unwrap()
    );
    let check = p.run("from pathlib import Path; assert Path('result').read_text() == 'first'");
    let verified = p.verify(&[check.id]).unwrap();
    fs::write(p.task.workspace.join("result"), "second").unwrap();
    assert!(p.store.complete_task(p.task.id, verified).is_err());
    assert!(p.verify(&[check.id]).is_err());
    p.store
        .reconcile_workspace(p.task.id, Progress::default())
        .unwrap();
    assert!(p.verify(&[check.id]).is_err());
    let check = p.run("from pathlib import Path; assert Path('result').read_text() == 'second'");
    let verified = p.verify(&[check.id]).unwrap();
    p.store.complete_task(p.task.id, verified).unwrap();
}

#[test]
fn missing_external_cleanup_blocks_reassignment_until_recovery() {
    let mut p = Project::new();
    let mut running = p.start("pass");
    until(|| {
        running
            .poll(&mut p.store, Duration::from_millis(10))
            .unwrap()
    });
    let id = running.id();
    let run = running
        .finish(&mut p.store, CommandStop::default())
        .unwrap();
    assert!(!run.stop.unwrap().confirmed());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    assert!(
        RunningCommand::start(&mut p.store, p.task.id, command("pass"), &permission()).is_err()
    );
    p.reopen();
    let run = recover(&mut p.store, id, local_only(id)).unwrap();
    assert!(run.stop.unwrap().confirmed());
    assert_eq!(run.outcome, Some(Outcome::Failed));
    assert!(p.verify(&[id]).is_err());
}

#[test]
fn concurrent_output_is_drained_and_retains_bounded_binary_tails() {
    let mut p = Project::new();
    let run = p.run("import os, threading\ndef emit(fd, byte):\n for _ in range(128): os.write(fd, byte * 8192)\na=threading.Thread(target=emit,args=(1,b'\\xff')); a.start(); emit(2,b'\\x00'); a.join()");
    for (stream, byte) in [(OutputStream::Stdout, 255), (OutputStream::Stderr, 0)] {
        let output = p.store.command_output(run.id, stream).unwrap();
        assert_eq!(output.total_bytes, 1024 * 1024);
        assert_eq!(output.bytes, vec![byte; crate::command_store::OUTPUT_LIMIT]);
        assert!(output.closed && output.truncated());
    }
    let verified = p.verify(&[run.id]).unwrap();
    p.store.complete_task(p.task.id, verified).unwrap();
}

#[test]
fn failed_output_commit_keeps_consumed_bytes_for_retry() {
    let mut p = Project::new();
    let mut running =
        p.start("import os; os.write(1,b'durable output'); os.write(2,b'error output')");
    p.store.db.execute_batch("CREATE TRIGGER fail_output BEFORE UPDATE ON command_output BEGIN SELECT RAISE(FAIL,'fixture storage failure'); END;").unwrap();
    until(|| {
        running
            .poll(&mut p.store, Duration::from_millis(10))
            .is_err()
    });
    assert!(
        !p.store
            .command_output(running.id(), OutputStream::Stdout)
            .unwrap()
            .closed
    );
    p.store
        .db
        .execute_batch("DROP TRIGGER fail_output")
        .unwrap();
    until(|| {
        running
            .poll(&mut p.store, Duration::from_millis(10))
            .unwrap()
    });
    let id = running.id();
    running.finish(&mut p.store, local_only(id)).unwrap();
    for (stream, bytes) in [
        (OutputStream::Stdout, b"durable output".as_slice()),
        (OutputStream::Stderr, b"error output".as_slice()),
    ] {
        let output = p.store.command_output(id, stream).unwrap();
        assert_eq!(output.bytes, bytes);
        assert_eq!(output.total_bytes, bytes.len() as i64);
        assert!(output.closed);
    }
}

const WRITER: &str = "import os, time\nfrom pathlib import Path\nif os.fork() == 0:\n while True:\n  with open('writes','a') as f: f.write('x')\n  time.sleep(0.01)\nprint('started',flush=True)\nwhile True: time.sleep(0.1)";

#[test]
fn external_cancellation_stops_children_and_requires_explicit_resume() {
    let mut p = Project::new();
    let mut running = p.start(WRITER);
    until(|| p.task.workspace.join("writes").exists());
    let id = running.id();
    let mut other = Store::open(&p.store.path).unwrap();
    assert!(recover(&mut other, id, local_only(id)).is_err());
    other.request_command_stop(id, Outcome::Cancelled).unwrap();
    until(|| {
        running
            .poll(&mut p.store, Duration::from_millis(10))
            .unwrap()
    });
    let run = running.finish(&mut p.store, local_only(id)).unwrap();
    assert_eq!(run.outcome, Some(Outcome::Cancelled));
    assert!(run.stop.unwrap().confirmed());
    let before = fs::read(p.task.workspace.join("writes")).unwrap();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(before, fs::read(p.task.workspace.join("writes")).unwrap());
    assert!(RunningCommand::start(&mut other, p.task.id, command("pass"), &permission()).is_err());
    assert!(p.verify(&[id]).is_err());
    other.resume_task(p.task.id).unwrap();
    let next = p.run("pass");
    assert_eq!(next.outcome, Some(Outcome::Succeeded));
}

#[test]
fn rejected_invocations_and_failed_exec_never_verify() {
    let mut p = Project::new();
    let mut denied = permission();
    denied.allowed = false;
    assert!(RunningCommand::start(&mut p.store, p.task.id, command("pass"), &denied).is_err());
    for directory in ["../", "/tmp", ".git"] {
        let mut request = command("pass");
        request.directory = directory.into();
        assert!(RunningCommand::start(&mut p.store, p.task.id, request, &permission()).is_err());
    }
    std::os::unix::fs::symlink(p._root.path(), p.task.workspace.join("outside")).unwrap();
    let mut request = command("pass");
    request.directory = "outside".into();
    assert!(RunningCommand::start(&mut p.store, p.task.id, request, &permission()).is_err());
    assert!(p.store.commands(p.task.id).unwrap().is_empty());
    assert!(std::process::Command::new("/usr/bin/git")
        .arg("-C")
        .arg(&p.task.workspace)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    std::os::unix::fs::symlink(".git", p.task.workspace.join("git-alias")).unwrap();
    let mut request = command("pass");
    request.directory = "git-alias".into();
    assert!(RunningCommand::start(&mut p.store, p.task.id, request, &permission()).is_err());
    let mut request = command("pass");
    request.program = p._root.path().join("missing-executable");
    assert!(RunningCommand::start(&mut p.store, p.task.id, request, &permission()).is_err());
    let run = p.store.commands(p.task.id).unwrap().pop().unwrap();
    assert_eq!(run.process.unwrap().phase, ProcessPhase::NeverExecuted);
    assert!(run.stop.unwrap().confirmed());
    assert!(p.verify(&[run.id]).is_err());
    assert_eq!(p.run("pass").outcome, Some(Outcome::Succeeded));
}

#[test]
fn cancellation_commit_failure_retains_the_handle_and_running_writer() {
    let mut p = Project::new();
    let mut running = p.start(WRITER);
    until(|| p.task.workspace.join("writes").exists());
    let id = running.id();
    p.store.db.execute_batch("CREATE TRIGGER fail_stop BEFORE UPDATE ON commands BEGIN SELECT RAISE(FAIL,'fixture storage failure'); END;").unwrap();
    assert!(running.cancel(&mut p.store, local_only(id)).is_err());
    assert!(p.store.command(id).unwrap().stop_requested.is_none());
    let size = fs::metadata(p.task.workspace.join("writes")).unwrap().len();
    until(|| fs::metadata(p.task.workspace.join("writes")).unwrap().len() > size);
    assert!(recover(&mut p.store, id, local_only(id)).is_err());
    p.store.db.execute_batch("DROP TRIGGER fail_stop").unwrap();
    assert_eq!(
        running
            .cancel(&mut p.store, local_only(id))
            .unwrap()
            .outcome,
        Some(Outcome::Cancelled)
    );
}

#[test]
fn v4_migration_preserves_historical_verification_and_adds_local_commands() {
    let mut p = Project::new();
    let saved = p
        .store
        .reconcile_workspace(p.task.id, Progress::default())
        .unwrap();
    crate::store::state(&p.store.db, p.task.id, TaskState::Waiting).unwrap();
    let verified = p
        .store
        .record_verification(
            p.task.id,
            Verification {
                assessment: None,
                checkpoint_id: saved.id,
                workspace_revision: saved.workspace_revision,
                verifier: "legacy trusted external verifier".into(),
                checks: vec![CheckResult {
                    command: vec!["legacy-check".into()],
                    exit_code: 0,
                }],
            },
        )
        .unwrap();
    crate::teams::remove_schema_for_legacy_fixture(&p.store.db);
    p.store.db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP TABLE IF EXISTS task_model_changes; DROP TABLE IF EXISTS task_limits; DROP TABLE IF EXISTS team_roles; DROP TABLE IF EXISTS role_revisions; DROP TABLE IF EXISTS roles; DROP TABLE git_workspaces; DROP TABLE command_output; DROP TABLE command_leases; DROP TABLE commands; ALTER TABLE verifications DROP COLUMN valid; DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; DROP TABLE timeline_entries; DROP TABLE timeline_heads; DROP TABLE timeline_meta; DROP TABLE user_messages; DROP TABLE publications; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=4;").unwrap();
    p.reopen();
    assert!(p.store.commands(p.task.id).unwrap().is_empty());
    p.store.complete_task(p.task.id, verified).unwrap();
    let other_workspace = p._root.path().join("other");
    fs::create_dir(&other_workspace).unwrap();
    p.task = p
        .store
        .create_task("new task after migration", &other_workspace)
        .unwrap();
    let run = p.run("pass");
    let verified = p.verify(&[run.id]).unwrap();
    p.store.complete_task(p.task.id, verified).unwrap();
    let old: ProcessRecord = serde_json::from_str(r#"{"attempt_id":42,"phase":"Preparing","leader":null,"members":[],"exit_code":null,"exit_signal":null}"#).unwrap();
    assert_eq!(old.owner, ProcessOwner::Attempt { attempt_id: 42 });
    assert_eq!(serde_json::to_value(old).unwrap()["attempt_id"], 42);
}

#[test]
#[ignore = "subprocess fixture launched by the command crash test"]
fn crash_host() {
    let Ok(path) = std::env::var("SITTA_COMMAND_HOST_DB") else {
        return;
    };
    let task = std::env::var("SITTA_COMMAND_HOST_TASK")
        .unwrap()
        .parse()
        .unwrap();
    let ready = PathBuf::from(std::env::var("SITTA_COMMAND_HOST_READY").unwrap());
    let mut store = Store::open(&PathBuf::from(path)).unwrap();
    let mut running =
        RunningCommand::start(&mut store, task, command(WRITER), &permission()).unwrap();
    until(|| {
        running.poll(&mut store, Duration::from_millis(10)).unwrap();
        !store
            .command_output(running.id(), OutputStream::Stdout)
            .unwrap()
            .bytes
            .is_empty()
    });
    // Publish the complete ID before the parent observes the ready signal.
    let pending = ready.with_extension("pending");
    fs::write(&pending, running.id().to_string()).unwrap();
    fs::rename(pending, ready).unwrap();
    loop {
        thread::park();
    }
}

#[test]
fn killed_host_retains_logs_and_recovers_without_replay_or_passing_evidence() {
    use std::process::{Child, Command, Stdio};
    struct Host(Child);
    impl Drop for Host {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut p = Project::new();
    let ready = p._root.path().join("ready");
    let mut host = Host(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "commands::tests::crash_host",
                "--ignored",
                "--nocapture",
            ])
            .env("SITTA_COMMAND_HOST_DB", &p.store.path)
            .env("SITTA_COMMAND_HOST_TASK", p.task.id.to_string())
            .env("SITTA_COMMAND_HOST_READY", &ready)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    until(|| ready.exists());
    let id = fs::read_to_string(ready).unwrap().parse().unwrap();
    assert!(recover(&mut p.store, id, local_only(id)).is_err());
    host.0.kill().unwrap();
    host.0.wait().unwrap();
    p.reopen();
    assert!(
        RunningCommand::start(&mut p.store, p.task.id, command("pass"), &permission()).is_err()
    );
    let recovered = recover(&mut p.store, id, local_only(id)).unwrap();
    assert!(recovered.stop.unwrap().confirmed());
    assert_eq!(recovered.outcome, Some(Outcome::Failed));
    assert!(p.verify(&[id]).is_err());
    let output = p.store.command_output(id, OutputStream::Stdout).unwrap();
    assert_eq!(output.bytes, b"started\n");
    assert!(!output.closed);
    let before = fs::read(p.task.workspace.join("writes")).unwrap();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(before, fs::read(p.task.workspace.join("writes")).unwrap());
    assert_eq!(p.store.commands(p.task.id).unwrap().len(), 1);
    assert_eq!(p.run("pass").outcome, Some(Outcome::Succeeded));
}

#[test]
fn terminal_output_can_close_shortly_after_the_leader_exits() {
    let mut p = Project::new();
    // This detached fixture never writes files or output; it only retains the
    // pipe descriptors briefly, like an unrelated fork before its exec closes
    // inherited descriptors. External writer evidence remains separate.
    let run = p.run(
        "import os,time\nif os.fork(): os._exit(0)\nos.setsid()\ntime.sleep(0.15)\nos._exit(0)",
    );
    assert!(run.stop.as_ref().unwrap().confirmed());
    for stream in [OutputStream::Stdout, OutputStream::Stderr] {
        assert!(p.store.command_output(run.id, stream).unwrap().closed);
    }
}

#[test]
fn schema_v16_upgrade_preserves_command_results_and_message_history() {
    let mut p = Project::new();
    let run = p.run("print('retained output')");
    let events = serde_json::to_string(&p.store.events(p.task.id).unwrap()).unwrap();
    let command = serde_json::to_string(&p.store.command(run.id).unwrap()).unwrap();
    // Include all message states and another task to exercise ordered pages.
    let other = p.store.create_task("other", &p.task.workspace).unwrap();
    for (id, task, status) in [
        (1, p.task.id, "applied"),
        (2, other.id, "pending"),
        (3, p.task.id, "cancelled"),
        (4, p.task.id, "pending"),
    ] {
        p.store.db.execute("INSERT INTO user_messages(id,task_id,client_id,at_ms,text,context_bytes,status) VALUES(?1,?2,?3,0,?3,8,?4)",
            rusqlite::params![id,task,format!("message-{id}"),status]).unwrap();
    }
    crate::teams::materialize_legacy_fixture(&p.store.db).unwrap();
    p.store.db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX IF EXISTS timeline_chapters; ALTER TABLE user_messages DROP COLUMN delivery; ALTER TABLE user_messages DROP COLUMN delivered_ms; ALTER TABLE user_messages DROP COLUMN delivered_attempt_id; DROP TABLE IF EXISTS task_model_changes; DROP TABLE IF EXISTS task_limits; DROP TABLE IF EXISTS team_roles; DROP TABLE IF EXISTS role_revisions; DROP TABLE IF EXISTS roles; DROP INDEX user_messages_task; DROP INDEX events_attempt_kind; DROP INDEX commands_publication; DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; ALTER TABLE timeline_heads DROP COLUMN capture_start_seq; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=16;").unwrap();
    p.reopen();
    assert_eq!(
        serde_json::to_string(&p.store.events(p.task.id).unwrap()).unwrap(),
        events
    );
    assert_eq!(
        serde_json::to_string(&p.store.command(run.id).unwrap()).unwrap(),
        command
    );
    assert_eq!(
        p.store
            .command_output(run.id, OutputStream::Stdout)
            .unwrap()
            .bytes,
        b"retained output\n"
    );
    let first = p.store.user_messages(p.task.id, 0, 2).unwrap();
    assert_eq!(first.iter().map(|m| m.id).collect::<Vec<_>>(), [1, 3]);
    assert_eq!(first[1].status, "cancelled");
    assert_eq!(p.store.user_messages(p.task.id, 3, 2).unwrap()[0].id, 4);
    assert_eq!(p.store.pending_messages(p.task.id).unwrap(), 1);
    assert_eq!(p.store.commands(p.task.id).unwrap().len(), 1);
    // Bound lookup work even as unrelated retained history grows.
    for (sql, expected) in [
        ("SELECT id FROM user_messages WHERE task_id=1 AND id>0 ORDER BY id LIMIT 2", "user_messages_task"),
        ("SELECT data FROM events WHERE attempt_id=1 AND kind='admitted' ORDER BY id DESC LIMIT 1", "events_attempt_kind"),
        ("SELECT 1 FROM commands WHERE task_id=1 AND json_extract(data,'$.publication.publication_id')=1 AND json_extract(data,'$.publication.step')='Stage' LIMIT 1", "commands_publication"),
    ] {
        let mut query = p.store.db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let plan = query.query_map([], |r| r.get::<_, String>(3)).unwrap()
            .collect::<rusqlite::Result<Vec<_>>>().unwrap().join("\n");
        assert!(plan.contains(expected) && !plan.contains("TEMP B-TREE"), "{plan}");
    }
    crate::timeline::TimelineReader::open(&p.store.path)
        .unwrap()
        .page(p.task.id, None, 10)
        .unwrap();
    p.reopen();
    assert_eq!(p.store.user_messages(p.task.id, 0, 10).unwrap().len(), 3);
}

#[test]
fn observed_cleanup_requires_terminal_output_and_preserves_legacy_tasks() {
    for (legacy, external_stopped) in [(false, true), (false, false), (true, true), (true, false)] {
        let _observation = supervisor::WriterObservationFixture::install(external_stopped);
        let mut p = Project::new();
        if legacy {
            p.store
                .db
                .execute(
                    "UPDATE tasks SET observed_cleanup=0 WHERE id=?1",
                    [p.task.id],
                )
                .unwrap();
        }
        let mut running = p.start("print('finished')");
        until(|| {
            running
                .poll(&mut p.store, Duration::from_millis(10))
                .unwrap()
        });
        let stopped = running.settle(&mut p.store).unwrap();
        let observed = running.observed_stop(&mut p.store, &stopped).unwrap();
        assert_eq!(observed.is_some(), !legacy && external_stopped);
        if let Some(receipt) = observed {
            assert!(running
                .finish(&mut p.store, receipt)
                .unwrap()
                .stop
                .unwrap()
                .confirmed());
        } else {
            let run = running
                .finish(&mut p.store, CommandStop::default())
                .unwrap();
            assert!(!run.stop.unwrap().confirmed());
            assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
        }
    }
}

#[test]
fn observed_cleanup_stops_owned_children_before_allowing_later_writes() {
    let _observation = supervisor::WriterObservationFixture::install(true);
    let mut p = Project::new();
    let mut running = p.start(
        r#"
import os, time
from pathlib import Path
if os.fork() == 0:
    Path('child-ready').touch()
    while not Path('write-now').exists(): time.sleep(.01)
    Path('late-write').touch()
    os._exit(0)
while not Path('child-ready').exists(): time.sleep(.01)
"#,
    );
    until(|| {
        running
            .poll(&mut p.store, Duration::from_millis(10))
            .unwrap()
    });
    let stopped = running.settle(&mut p.store).unwrap();
    let receipt = running
        .observed_stop(&mut p.store, &stopped)
        .unwrap()
        .expect("owned children must be stopped");
    let finished = running.finish(&mut p.store, receipt).unwrap();
    assert!(finished.stop.unwrap().confirmed());
    fs::write(p.task.workspace.join("write-now"), "").unwrap();
    thread::sleep(Duration::from_millis(100));
    assert!(!p.task.workspace.join("late-write").exists());
}

#[test]
fn hidden_detached_child_keeps_the_workspace_blocked() {
    let mut p = Project::new();
    fs::write(
        p.task.workspace.join("worker.py"),
        r#"
import os, time
from pathlib import Path
if os.fork() == 0:
    os.setsid()
    os.close(1)
    os.close(2)
    Path('escaped-pid').write_text(str(os.getpid()))
    while not Path('escaped-write').exists(): time.sleep(.01)
    Path('late-write').touch()
    os._exit(0)
while not Path('escaped-pid').exists(): time.sleep(.01)
"#,
    )
    .unwrap();
    let mut running = p.start("exec(open('worker.py').read())");
    until(|| {
        running
            .poll(&mut p.store, Duration::from_millis(10))
            .unwrap()
    });
    let stopped = running.settle(&mut p.store).unwrap();
    let receipt = running.observed_stop(&mut p.store, &stopped).unwrap();
    // Let the escaped process finish before assertions so fixture failures do not
    // strand a detached process. Its write happened while the lease was retained.
    fs::write(p.task.workspace.join("escaped-write"), "").unwrap();
    until(|| p.task.workspace.join("late-write").exists());
    assert!(receipt.is_none());
    let run = running
        .finish(&mut p.store, CommandStop::default())
        .unwrap();
    assert!(!run.stop.unwrap().confirmed());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    assert!(
        RunningCommand::start(&mut p.store, p.task.id, command("pass"), &permission()).is_err()
    );
}

#[test]
fn v27_tasks_keep_manual_cleanup_while_new_tasks_use_observations() {
    let mut p = Project::new();
    p.store
        .db
        .execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; PRAGMA user_version=27;")
        .unwrap();
    p.reopen();
    assert!(!p.store.observed_cleanup(p.task.id).unwrap());
    let new_task = p
        .store
        .create_task("new cleanup contract", &p.task.workspace)
        .unwrap();
    assert!(p.store.observed_cleanup(new_task.id).unwrap());
    p.reopen();
    assert!(!p.store.observed_cleanup(p.task.id).unwrap());
    assert!(p.store.observed_cleanup(new_task.id).unwrap());
}

#[test]
fn execution_hints_distinguish_invocations_from_literal_arguments() {
    for command in [
        "/usr/bin/ssh host",
        "'/usr/bin/ssh' host",
        "printf done; tmux new-session -d work",
        "true && ssh host",
        "cat file | ssh host",
        "printf '%s' \"$(ssh host)\"",
        "printf '%s' `ssh host`",
        "env FOO=1 command exec /usr/bin/ssh host",
        "/bin/sh -lc 'tmux new-session -d work'",
        "env -S 'ssh host'",
        "2>/dev/null ssh host",
        "2>&1 ssh host",
        ">out <in '/usr/bin/ssh' host",
        "cat <(ssh host)",
    ] {
        assert!(supervisor::external_execution_hint(command), "{command}");
    }
    for command in [
        "git add docs/screen.md docs/ssh.md",
        "rg 'ssh' README.md",
        "echo 'tmux; ssh host'",
        "printf '%s' '$(ssh host)'",
        "printf '%s' \"screen; ssh\"",
        "command -v ssh",
        "env -u ssh /usr/bin/true",
        "env NAME=ssh /usr/bin/true",
        "/bin/sh -lc 'git add docs/screen.md'",
        "bash script.sh -c ssh",
        "'' ssh",
        "env -u",
        "exec -a",
        "env -S",
        ">ssh /usr/bin/true",
        "echo done >ssh",
        "cat <(echo data) ssh",
        "echo done # ssh host",
    ] {
        assert!(!supervisor::external_execution_hint(command), "{command}");
    }
    assert!(!supervisor::command_execution_hint(
        std::path::Path::new("/usr/bin/true"),
        &["ssh".into(), "docs/screen.md".into()],
    ));
    assert!(supervisor::command_execution_hint(
        std::path::Path::new("/bin/sh"),
        &["-lc".into(), "ssh host".into()],
    ));
}

#[test]
fn observed_cleanup_accepts_git_paths_and_literal_execution_names() {
    let _observation = supervisor::WriterObservationFixture::install(true);
    let mut p = Project::new();
    p.run("import subprocess\nfrom pathlib import Path\nsubprocess.run(['/usr/bin/git', 'init', '-q'], check=True)\nPath('docs').mkdir()\nPath('docs/screen.md').write_text('screen')\nPath('docs/ssh.md').write_text('ssh')");
    for (program, args) in [
        ("/usr/bin/git", vec!["add", "docs/screen.md", "docs/ssh.md"]),
        ("/usr/bin/true", vec!["ssh", "tmux", "docs/screen.md"]),
        ("/bin/sh", vec!["-lc", "printf '%s' 'ssh; tmux'"]),
    ] {
        let mut running = RunningCommand::start(
            &mut p.store,
            p.task.id,
            CommandRequest {
                program: program.into(),
                args: args.into_iter().map(String::from).collect(),
                directory: ".".into(),
            },
            &permission(),
        )
        .unwrap();
        until(|| {
            running
                .poll(&mut p.store, Duration::from_millis(10))
                .unwrap()
        });
        let stopped = running.settle(&mut p.store).unwrap();
        let receipt = running
            .observed_stop(&mut p.store, &stopped)
            .unwrap()
            .unwrap_or_else(|| {
                panic!("literal arguments are not external execution evidence: {program}")
            });
        assert!(running
            .finish(&mut p.store, receipt)
            .unwrap()
            .stop
            .unwrap()
            .confirmed());
    }
}

#[test]
fn explicit_daemon_delegation_cannot_confirm_a_preexisting_writer() {
    use std::{os::unix::fs::PermissionsExt, process::Command};
    let mut p = Project::new();
    let request = p._root.path().join("daemon-request");
    let ready = p._root.path().join("daemon-ready");
    let release = p._root.path().join("release-writer");
    let written = p.task.workspace.join("delegated-write");
    // The daemon exists before Sitta's observation baseline. The client below
    // forwards work to it without leaving a new process in Sitta's group.
    let daemon = Command::new("/usr/bin/python3")
        .args([
            "-B",
            "-c",
            r#"
import sys, time
from pathlib import Path
request, ready, release, written = map(Path, sys.argv[1:])
ready.touch()
while not request.exists(): time.sleep(.01)
while not release.exists(): time.sleep(.01)
written.write_text('delegated after client exit')
"#,
        ])
        .args([&request, &ready, &release, &written])
        .spawn()
        .unwrap();
    struct Daemon(std::process::Child);
    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _daemon = Daemon(daemon);
    until(|| ready.exists());
    // A local protocol peer for a daemon client, avoiding an installed tmux
    // dependency while exercising real process and filesystem observations.
    let client = p._root.path().join("tmux");
    fs::write(
        &client,
        "#!/usr/bin/python3\nimport sys\nfrom pathlib import Path\nPath(sys.argv[-1]).touch()\n",
    )
    .unwrap();
    fs::set_permissions(&client, fs::Permissions::from_mode(0o700)).unwrap();
    let mut running = RunningCommand::start(
        &mut p.store,
        p.task.id,
        CommandRequest {
            program: client,
            args: vec![
                "new-session".into(),
                "-d".into(),
                request.to_str().unwrap().into(),
            ],
            directory: ".".into(),
        },
        &permission(),
    )
    .unwrap();
    until(|| {
        running
            .poll(&mut p.store, Duration::from_millis(10))
            .unwrap()
    });
    let stopped = running.settle(&mut p.store).unwrap();
    let receipt = running.observed_stop(&mut p.store, &stopped).unwrap();
    // Prove the preexisting daemon can still write after the owned client exits.
    fs::write(&release, "").unwrap();
    until(|| written.exists());
    assert!(
        receipt.is_none(),
        "a daemon client's exit cannot prove its delegated writer stopped"
    );
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    assert!(crate::store::workspace_free(&p.store.db, &p.task.workspace).is_err());
}
