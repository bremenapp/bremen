use super::*;
use crate::interactive::Action;
use crate::interactive::Prompt;
use crate::TaskState;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;

type BusyProbe = Box<dyn FnMut()>;
thread_local! {
    static ON_BUSY: RefCell<Option<BusyProbe>> = const { RefCell::new(None) };
}
struct Probe;
impl Drop for Probe {
    fn drop(&mut self) {
        ON_BUSY.with_borrow_mut(|hook| *hook = None);
    }
}

#[test]
fn active_count_includes_detached_approval_reset_and_pending_cancellation_beyond_the_page(
) -> Result<()> {
    let (_root, original, mut flow) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let workspace = app.store.task(original.task_id)?.workspace;
    let mut active = vec![original.task_id];
    for request in ["Waiting for reset", "Cancellation needs persistence"] {
        let task = app.store.create_task(request, &workspace)?;
        flow["task_id"] = json!(task.id);
        app.store.db.execute(
            "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
            rusqlite::params![task.id, flow.to_string()],
        )?;
        active.push(task.id);
    }
    for (index, id) in active.iter().enumerate() {
        let view = app.open_task(*id)?;
        {
            let mut state = view.execution.shared.state.lock().unwrap();
            state.running = index != 2;
            match index {
                0 => {
                    state.pending = Some(Prompt {
                        id: 1,
                        kind: "fixture_prompt",
                        detail: json!({}),
                        approval: None,
                    })
                }
                1 => {
                    state.waiting_until = Some(i64::MAX);
                    state.reset_ms = Some(i64::MAX);
                }
                _ => {
                    state.closed = true;
                    state.cancelling = true;
                }
            }
        }
        if index == 2 {
            app.tasks.get_mut(id).unwrap().cancel_pending = true;
        }
        drop(view);
    }
    // Newer history fills the first page, without attaching or running it.
    for _ in 0..51 {
        app.store.create_task("Newer idle history", &workspace)?;
    }
    let page = app.overview(None, 50)?;
    assert_eq!(page.tasks.len(), 50);
    assert!(page.tasks.iter().all(|task| !active.contains(&task.id)));
    let writes = app.store.db.total_changes();
    let revisions: Vec<_> = active
        .iter()
        .map(|id| {
            app.tasks[id]
                .execution
                .shared
                .state
                .lock()
                .unwrap()
                .revision
        })
        .collect();
    for _ in 0..3 {
        assert_eq!(app.active_task_count(), 3);
        assert!(app.has_active_work());
    }
    assert_eq!(app.store.db.total_changes(), writes);
    assert_eq!(app.tasks.len(), 3);
    assert_eq!(
        active
            .iter()
            .map(|id| app.tasks[id]
                .execution
                .shared
                .state
                .lock()
                .unwrap()
                .revision)
            .collect::<Vec<_>>(),
        revisions
    );
    // A joined worker with failed cancellation still counts until persistence
    // succeeds; no presentation status or attached view determines ownership.
    for id in &active[..2] {
        app.tasks[id].execution.shared.state.lock().unwrap().running = false;
    }
    assert_eq!(app.active_task_count(), 1);
    app.shutdown()?;
    assert_eq!(app.active_task_count(), 0);
    assert!(!app.has_active_work());
    Ok(())
}

#[test]
fn shutdown_joins_workers_after_the_handle_lock_is_poisoned() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};

    let (_root, original, _) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let view = app.open_task(original.task_id)?;
    let shared = view.execution.shared.clone();
    let stopped = Arc::new(AtomicBool::new(false));
    let worker_stopped = stopped.clone();
    *view.execution.worker.lock().unwrap() = Some(std::thread::spawn(move || {
        let mut state = shared.lock();
        while !state.closed {
            state = shared.ready.wait(state).unwrap();
        }
        worker_stopped.store(true, Ordering::Release);
    }));
    let execution = view.execution.clone();
    let failed_reader = std::thread::spawn(move || {
        let _worker = execution.worker.lock().unwrap();
        panic!("worker inspection failed while holding the handle lock");
    });
    assert!(failed_reader.join().is_err());
    assert!(view.execution.worker.is_poisoned());

    app.shutdown()?;
    assert!(
        stopped.load(Ordering::Acquire),
        "Shutdown must join the owned worker"
    );
    Ok(())
}

#[test]
fn shutdown_closes_every_task_before_waiting_for_database_writes() -> Result<()> {
    let (_root, original, mut flow) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let workspace = app.store.task(original.task_id)?.workspace;
    let second = app.store.create_task("Other running task", &workspace)?;
    flow["task_id"] = json!(second.id);
    app.store.db.execute(
        "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
        rusqlite::params![second.id, flow.to_string()],
    )?;
    let first = app.open_task(original.task_id)?;
    let second = app.open_task(second.id)?;
    // Isolate the admission barrier from provider/process cleanup. These states
    // represent workers waiting for a user response, with no external effects.
    for view in [&first, &second] {
        let mut state = view.execution.shared.state.lock().unwrap();
        state.running = true;
        state.pending = Some(Prompt {
            id: 1,
            kind: "fixture_prompt",
            detail: json!({}),
            approval: None,
        });
    }
    let executions = [first.execution.clone(), second.execution.clone()];
    let observations = Rc::new(RefCell::new(Vec::new()));
    let recorded = observations.clone();
    let _probe = Probe;
    ON_BUSY.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move || {
            // SQLite calls this while cancellation is blocked by another writer.
            // A held state lock is not a closed admission barrier for other tasks.
            recorded.borrow_mut().push(executions.iter().all(|e| {
                e.shared
                    .state
                    .try_lock()
                    .is_ok_and(|s| s.closed && s.cancelling && s.pending.is_none())
            }));
        }))
    });
    app.store.db.busy_handler(Some(|_| {
        ON_BUSY.with_borrow_mut(|hook| {
            if let Some(hook) = hook {
                hook();
            }
        });
        false
    }))?;
    let mut blocker = rusqlite::Connection::open(&original.store.path)?;
    let blocked = blocker.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let result = app.shutdown();
    blocked.rollback()?;
    assert!(result.is_err());
    assert!(!observations.borrow().is_empty());
    assert!(
        observations.borrow().iter().all(|closed| *closed),
        "shutdown reached database writes before closing every task"
    );
    app.shutdown()?;
    for view in [&first, &second] {
        assert_eq!(app.store.task(view.task_id)?.state, TaskState::Interrupted);
        assert!(
            app.tasks[&view.task_id]
                .execution
                .shared
                .state
                .lock()
                .unwrap()
                .closed
        );
    }
    Ok(())
}

#[test]
fn failed_close_retains_cancellation_while_browsing_other_tasks() -> Result<()> {
    let (_root, original, mut flow) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let workspace = app.store.task(original.task_id)?.workspace;
    let other = app.store.create_task("Other task", &workspace)?;
    flow["task_id"] = json!(other.id);
    app.store.db.execute(
        "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
        rusqlite::params![other.id, flow.to_string()],
    )?;
    let view = app.open_task(original.task_id)?;
    view.execution.shared.state.lock().unwrap().running = true;
    app.store.db.busy_timeout(std::time::Duration::ZERO)?;
    let mut blocker = rusqlite::Connection::open(&original.store.path)?;
    let blocked = blocker.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    assert!(app.close_task(original.task_id).is_err());
    // The worker has stopped, but its cancellation could not be saved.
    view.execution.shared.state.lock().unwrap().running = false;
    assert!(app.has_active_work());
    drop(view);
    blocked.rollback()?;
    let _other = app.open_task(other.id)?;
    app.shutdown()?;
    assert_eq!(
        app.store.task(original.task_id)?.state,
        TaskState::Interrupted
    );
    assert!(!app.has_active_work());
    Ok(())
}

#[test]
fn reopening_failed_close_retries_cancellation_and_replaces_closed_execution() -> Result<()> {
    let (_root, original, _) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let mut old = app.open_task(original.task_id)?;
    old.execution.shared.state.lock().unwrap().running = true;
    app.store.db.busy_timeout(std::time::Duration::ZERO)?;
    let mut blocker = rusqlite::Connection::open(&original.store.path)?;
    let blocked = blocker.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    assert!(app.close_task(original.task_id).is_err());
    old.execution.shared.state.lock().unwrap().running = false;
    // Reopening cannot bypass the failed write while the database stays locked.
    assert!(app.open_task(original.task_id).is_err());
    blocked.rollback()?;
    let reopened = app.open_task(original.task_id)?;
    assert_eq!(
        app.store.task(original.task_id)?.state,
        TaskState::Interrupted
    );
    assert!(!reopened.execution.shared.state.lock().unwrap().closed);
    assert!(!reopened.snapshot()?.running);
    assert!(!app.has_active_work());
    assert!(old
        .apply(Action::Message {
            session: old.session.clone(),
            message_id: "stale-view".into(),
            text: "Continue".into(),
            reply_to: None,
            to_attempt: None,
            queue: false,
        })
        .is_err());
    Ok(())
}

#[test]
fn policy_changes_reach_views_opened_before_the_change() -> Result<()> {
    let (_root, original, _flow) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let view = app.open_task(original.task_id)?;
    let mut policy = view.config.policy.read().unwrap().clone();
    policy.revision = "changed-limits".into();
    app.set_policy(policy)?;
    assert_eq!(
        view.config.policy.read().unwrap().revision,
        "changed-limits"
    );
    assert_eq!(
        app.open_task(original.task_id)?
            .config
            .policy
            .read()
            .unwrap()
            .revision,
        "changed-limits"
    );
    app.shutdown()?;
    assert!(app
        .set_policy(Policy {
            revision: "late".into(),
            models: vec![]
        })
        .is_err());
    Ok(())
}

#[test]
fn terminals_are_lazy_survive_switches_restart_and_close_before_task_or_app_cleanup() -> Result<()>
{
    let (_root, original, flow) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let first = original.task_id;
    let workspace = app.store.task(first)?.workspace;
    let other = app.store.create_task("Other task", &workspace)?;
    let mut other_flow = flow;
    other_flow["task_id"] = json!(other.id);
    app.store.db.execute(
        "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
        rusqlite::params![other.id, other_flow.to_string()],
    )?;
    let view = app.open_task(first)?;
    assert!(app.terminals.is_empty());
    let terminal = crate::terminal::Terminal::spawn_shell(
        &mut app.store,
        first,
        80,
        24,
        Path::new("/bin/zsh"),
        &["-f", "-i"],
    )?;
    let id = terminal.id.clone();
    app.terminals.insert(first, terminal);
    app.write_terminal(first, &id, b"print -r -- $$ > terminal-pid\n".to_vec())?;
    let pid_path = workspace.join("terminal-pid");
    let pid: i32 = crate::supervisor::tests::written(&pid_path);
    drop(view);
    drop(app.open_task(other.id)?);
    let mut current = app.open_task(first)?;
    let control = current.snapshot()?;
    for (session, revision, workflow) in [
        (
            "stale".to_owned(),
            control.revision,
            control.workflow_revision,
        ),
        (
            control.session.clone(),
            control.revision + 1,
            control.workflow_revision,
        ),
        (
            control.session.clone(),
            control.revision,
            control.workflow_revision + 1,
        ),
    ] {
        assert!(app
            .apply(
                &mut current,
                Action::RestoreAttempt {
                    session,
                    revision,
                    workflow_revision: workflow,
                    checkpoint: 0,
                    attempt_id: 0
                }
            )
            .is_err());
        assert!(app.read_terminal(first, &id, 0)?.state.running);
    }
    app.close_task_execution(first)?;
    assert_eq!(app.open_terminal(first, 90, 30)?.id, id);
    drop(current);
    let current = app.open_task(first)?;
    assert_eq!(app.shutdown_task_count()?, 0);
    assert!(app.restart_terminal(first, &id, 80, 24).is_err());
    app.write_terminal(first, &id, b"exit 3\n".to_vec())?;
    crate::supervisor::tests::until(|| !app.read_terminal(first, &id, 0).unwrap().state.running);
    assert_eq!(app.read_terminal(first, &id, 0)?.state.exit_code, Some(3));
    // Replacing a stopped shell uses a new generation and drops old output.
    let next_id = app.restart_terminal(first, &id, 80, 24)?.id;
    assert_ne!(id, next_id);
    // A stale id or cursor is a typed fact the page rejoins on, not prose.
    let stale = |result: Result<()>| result.is_err_and(|error| error.is::<crate::StaleTerminal>());
    assert!(stale(
        app.write_terminal(first, &id, b"stale\n".to_vec())
            .map(drop)
    ));
    assert!(stale(app.read_terminal(first, &id, 0).map(drop)));
    assert!(stale(app.resize_terminal(first, &id, 80, 24).map(drop)));
    assert!(stale(app.restart_terminal(first, &id, 80, 24).map(drop)));
    assert!(stale(
        app.read_terminal(first, &next_id, u64::MAX).map(drop)
    ));
    assert!(app.stop_terminal(first, &id).is_err());
    app.write_terminal(
        first,
        &next_id,
        b"/bin/sleep 30 & print ready > child-ready\n".to_vec(),
    )?;
    crate::supervisor::tests::until(|| workspace.join("child-ready").exists());
    assert_eq!(app.shutdown_task_count()?, 1);
    current.execution.shared.lock().running = true;
    assert_eq!(
        app.shutdown_task_count()?,
        1,
        "one task with both model and terminal work"
    );
    current.execution.shared.lock().running = false;
    app.close_task(first)?;
    assert!(app.terminals.is_empty());
    assert!(!crate::supervisor::terminal_test_alive(pid)?);
    app.store.set_task_archived(first, true)?;
    assert!(app.open_terminal(first, 80, 24).is_err());
    app.store.set_task_archived(first, false)?;
    app.store.trash_task(first)?;
    app.store.expire_trashed(Some(first))?;
    assert!(app.open_terminal(first, 80, 24).is_err());
    let terminal = crate::terminal::Terminal::spawn_shell(
        &mut app.store,
        other.id,
        80,
        24,
        Path::new("/bin/zsh"),
        &["-f", "-i"],
    )?;
    let other_id = terminal.id.clone();
    app.terminals.insert(other.id, terminal);
    app.shutdown()?;
    // A closed terminal is not rejoined: reopening would start a new shell.
    assert!(app
        .read_terminal(other.id, &other_id, 0)
        .is_err_and(|error| !error.is::<crate::StaleTerminal>()));
    assert!(app.open_terminal(other.id, 80, 24).is_err());
    drop(app);
    let fresh = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    assert!(fresh.terminals.is_empty());
    Ok(())
}

#[test]
fn task_close_attempts_both_owners_when_cancellation_and_terminal_receipts_fail() -> Result<()> {
    let (_root, original, _) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let task_id = original.task_id;
    let view = app.open_task(task_id)?;
    let terminal = app.open_terminal(task_id, 80, 24)?;
    view.execution.shared.lock().running = true;
    app.store.db.busy_timeout(std::time::Duration::ZERO)?;
    let mut blocker = rusqlite::Connection::open(&original.store.path)?;
    let blocked = blocker.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // A real database writer deterministically rejects both cancellation saving
    // and the terminal's closed receipt, after process cleanup has been tried.
    let result = app.close_task(task_id);
    let cancelled = {
        let state = view.execution.shared.lock();
        state.closed && state.cancelling
    };
    let execution_retained = app
        .tasks
        .get(&task_id)
        .is_some_and(|task| task.cancel_pending);
    let terminal_retained = app.terminals.contains_key(&task_id);
    blocked.rollback()?;
    let error = result.expect_err("Both ownership receipts must fail while the writer is held");
    assert!(format!("{error:#}").contains("Stopping task execution"));
    assert!(format!("{error:#}").contains("Stopping terminal"));
    assert!(
        cancelled,
        "terminal failure must not skip model cancellation"
    );
    assert!(
        execution_retained && terminal_retained,
        "failed owners remain reachable for retry"
    );
    assert!(
        !app.read_terminal(task_id, &terminal.id, 0)?.state.running,
        "cancellation saving failure must not skip terminal process cleanup"
    );
    view.execution.shared.lock().running = false;
    app.close_task(task_id)?;
    assert!(!app.tasks.contains_key(&task_id));
    assert!(!app.terminals.contains_key(&task_id));
    Ok(())
}

#[test]
fn a_limit_answer_goes_to_the_tasks_stopped_by_the_same_cause() -> Result<()> {
    let (_root, original, mut flow) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let workspace = app.store.task(original.task_id)?.workspace;
    let model = |account: &str, name: &str| json!({"provider":"fixture","account":account,"product":"fixture","model":name});
    let instead = model("local", "instead");
    // The asking task and another on the same model switch; one stopped on
    // another model of the same account waits; another account's keeps its question.
    let mut tasks = Vec::new();
    for (account, stopped) in [
        ("local", "stopped"),
        ("local", "stopped"),
        ("local", "other"),
        ("elsewhere", "stopped"),
    ] {
        let id = if tasks.is_empty() {
            original.task_id
        } else {
            app.store.create_task("Limit", &workspace)?.id
        };
        let mut request = flow["source"].clone();
        request["model"] = model(account, stopped);
        flow["task_id"] = json!(id);
        flow["action"] = json!({"kind": "model", "request": request});
        app.store.db.execute(
            "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)
             ON CONFLICT(task_id) DO UPDATE SET data=excluded.data",
            rusqlite::params![id, flow.to_string()],
        )?;
        crate::store::state(&app.store.db, id, TaskState::Waiting)?;
        let question = json!({
            "window": "five_hour", "role": request["role"], "model": model(account, stopped),
            "resets_ms": crate::store::now()? + 3_600_000, "reason": "Limit",
            "models": [{"model": instead, "effort": {"kind": "model_defined"}}], "waiting": false,
        });
        app.store.db.execute(
            "INSERT INTO task_limits VALUES(?1,?2)",
            rusqlite::params![id, question.to_string()],
        )?;
        tasks.push(id);
    }
    // Home names each stopped task's limit cause, for one alert per cause.
    let causes: Vec<_> = app
        .overview(None, 50)?
        .notification_tasks
        .into_iter()
        .filter(|t| tasks.contains(&t.id))
        .map(|t| {
            t.limit
                .map(|l| (t.id, l.provider, l.account, l.window, l.window_label))
        })
        .collect();
    let cause = |id: i64, account: &str| {
        Some((
            id,
            "fixture".to_owned(),
            account.to_owned(),
            Some("five_hour".to_owned()),
            Some("5-hour".to_owned()),
        ))
    };
    assert_eq!(
        causes,
        [
            cause(tasks[3], "elsewhere"),
            cause(tasks[2], "local"),
            cause(tasks[1], "local"),
            cause(tasks[0], "local"),
        ]
    );
    let mut asking = app.open_task(tasks[0])?;
    let current = asking.snapshot()?;
    assert_eq!(
        current
            .same_cause_limits
            .iter()
            .map(|other| other.task_id)
            .collect::<Vec<_>>(),
        tasks[1..3]
    );
    let choice = crate::LimitChoice::Switch {
        model: serde_json::from_value(instead)?,
        effort: Some(crate::Effort::ModelDefined),
    };
    app.apply(
        &mut asking,
        Action::AnswerLimit {
            session: current.session,
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            choice,
            same_cause: true,
        },
    )?;
    let switched = |id: i64| -> Result<bool> {
        Ok(app
            .store
            .task_model_changes(id)?
            .iter()
            .any(|change| change.model.model == "instead"))
    };
    assert!(switched(tasks[0])? && switched(tasks[1])?);
    assert!(!switched(tasks[2])? && !switched(tasks[3])?);
    assert!(app.store.limit_question(tasks[2])?.unwrap().waiting);
    assert!(!app.store.limit_question(tasks[3])?.unwrap().waiting);
    app.shutdown()?;
    Ok(())
}

#[test]
fn a_new_default_account_from_the_limit_card_moves_the_stopped_calls_to_it() -> Result<()> {
    let (_root, original, mut flow) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let workspace = app.store.task(original.task_id)?.workspace;
    app.store.set_default_account("fixture", "local")?;
    let model = |account: &str, name: &str| json!({"provider":"fixture","account":account,"product":"fixture","model":name});
    // The asking task and another stopped on the same model move to the new
    // default; one stopped on a model the new default does not offer waits,
    // and so does one whose stopped model was chosen for that task alone.
    let mut tasks = Vec::new();
    for stopped in ["stopped", "stopped", "other", "stopped"] {
        let id = if tasks.is_empty() {
            original.task_id
        } else {
            app.store.create_task("Limit", &workspace)?.id
        };
        let mut request = flow["source"].clone();
        request["model"] = model("local", stopped);
        flow["task_id"] = json!(id);
        flow["action"] = json!({"kind": "model", "request": request});
        app.store.db.execute(
            "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)
             ON CONFLICT(task_id) DO UPDATE SET data=excluded.data",
            rusqlite::params![id, flow.to_string()],
        )?;
        crate::store::state(&app.store.db, id, TaskState::Waiting)?;
        let question = json!({
            "window": "five_hour", "role": request["role"], "model": model("local", stopped),
            "resets_ms": crate::store::now()? + 3_600_000, "reason": "Limit",
            "models": [{"model": model("second", "stopped"), "effort": {"kind": "model_defined"}}],
            "waiting": false,
        });
        app.store.db.execute(
            "INSERT INTO task_limits VALUES(?1,?2)",
            rusqlite::params![id, question.to_string()],
        )?;
        tasks.push(id);
    }
    let change = crate::TaskModelChange {
        function: None,
        speed: crate::Speed::Standard,
        role: flow["source"]["role"].as_str().context("role")?.into(),
        previous: serde_json::from_value(model("local", "before"))?,
        model: serde_json::from_value(model("local", "stopped"))?,
        effort: crate::Effort::ModelDefined,
        at_ms: 1,
        reason: "Chosen for this task".into(),
    };
    app.store.db.execute(
        "INSERT INTO task_model_changes(task_id,role,data) VALUES(?1,?2,?3)",
        rusqlite::params![tasks[3], change.role, crate::store::encode(&change)?],
    )?;
    assert!(app.store.limit_question(tasks[3])?.unwrap().chosen_for_task);
    let mut asking = app.open_task(tasks[0])?;
    let current = asking.snapshot()?;
    let answer = |account: &str, same_cause| Action::AnswerLimit {
        session: current.session.clone(),
        revision: current.revision,
        workflow_revision: current.workflow_revision,
        choice: crate::LimitChoice::DefaultAccount {
            account: account.into(),
        },
        same_cause,
    };
    // The stopped account is already the default.
    assert!(app.apply(&mut asking, answer("local", false)).is_err());
    app.apply(&mut asking, answer("second", true))?;
    assert_eq!(
        app.store
            .default_accounts()?
            .get("fixture")
            .map(String::as_str),
        Some("second")
    );
    let pending = |id: i64| -> Result<String> {
        let saved = app.store.workflow(id)?.context("workflow")?;
        let crate::orchestration::Action::Model { request } = saved.action else {
            anyhow::bail!("no pending call");
        };
        Ok(request.model.account)
    };
    assert_eq!(pending(tasks[0])?, "second");
    assert_eq!(pending(tasks[1])?, "second");
    assert_eq!(pending(tasks[2])?, "local");
    assert_eq!(pending(tasks[3])?, "local");
    assert!(app.store.limit_question(tasks[3])?.unwrap().waiting);
    let revision = app.store.workflow(tasks[3])?.context("workflow")?.revision;
    assert!(app
        .store
        .answer_limit(
            tasks[3],
            revision,
            crate::LimitChoice::DefaultAccount {
                account: "second".into()
            }
        )
        .is_err());
    assert!(app.store.limit_question(tasks[0])?.is_none());
    assert!(app.store.limit_question(tasks[1])?.is_none());
    assert!(app.store.limit_question(tasks[2])?.unwrap().waiting);
    // Only the default changed: no task records a model change of its own.
    for id in &tasks[..3] {
        assert!(app.store.task_model_changes(*id)?.is_empty());
    }
    app.shutdown()?;
    Ok(())
}

/// Bremen's quit wakes each worker, and a woken worker stops its calls
/// before the quit saves the task's cancellation. Its stop is still the
/// quit's: the task shows the Resume card and keeps its queued message. A
/// Stop the user gave before the quit stays a quiet stop.
/// A working team task as the quit finds it: the Lead and one role call hold
/// it, and a message waits queued for the Lead.
struct Working {
    f: crate::orchestration::tests::Fixture,
    task: i64,
    parent: crate::Attempt,
    child: crate::Attempt,
    app: TaskRuntime,
}
fn working() -> Result<Working> {
    use crate::orchestration::tests::Fixture;
    use crate::orchestration::RoleCall;
    let mut f = Fixture::try_new()?;
    let task = f.flow.task_id;
    let parent = f.parent()?;
    let child = f.child(parent.id)?;
    f.reload()?;
    f.flow.calls.push(RoleCall {
        question_for: None,
        role: "implementation".into(),
        purpose: crate::Purpose::Work,
        instructions: "Edit files".into(),
        attempt_id: child.id,
        report: None,
        undelivered: false,
    });
    f.store.save_workflow(&mut f.flow)?;
    assert!(f
        .store
        .queue_message(task, "later", "Also check the prices")?);
    let mut app = TaskRuntime::try_new(
        &f.store.path,
        RuntimeConfig {
            catalog: Vec::new(),
            clients: vec![],
            policy: f.policy.clone(),
        },
    )?;
    let view = app.open_task(task)?;
    view.execution.shared.state.lock().unwrap().running = true;
    Ok(Working {
        f,
        task,
        parent,
        child,
        app,
    })
}

/// Another connection holds the database's write lock until the returned
/// sender sends or drops, as a long write would.
fn hold_lock(
    path: &std::path::Path,
) -> Result<(std::sync::mpsc::Sender<()>, JoinHandle<Result<()>>)> {
    let (held, wait) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let path = path.to_owned();
    let writer = std::thread::spawn(move || -> Result<()> {
        let mut db = rusqlite::Connection::open(path)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        held.send(())?;
        let _ = released.recv();
        tx.rollback()?;
        Ok(())
    });
    wait.recv()?;
    Ok((release, writer))
}

/// The woken worker ends its calls, then saves the task's stop.
fn worker_stops(w: &mut Working) -> Result<()> {
    use crate::orchestration::tests::stopped;
    for id in [w.child.id, w.parent.id] {
        w.f.store.request_stop(id, crate::Outcome::Cancelled)?;
        w.f.store
            .finish_attempt(id, crate::Outcome::Cancelled, stopped())?;
    }
    w.f.reload()?;
    if w.f.store.task(w.task)?.state != TaskState::Interrupted {
        w.f.store.cancel_workflow(&mut w.f.flow)?;
    }
    Ok(())
}

/// The quit's Resume card and the queued message the user sees.
fn assert_quit_kept(store: &Store, task: i64, child: i64) -> Result<()> {
    let card = store
        .quit_stop(task)?
        .context("the quit shows the Resume card")?;
    assert!(card.lead);
    assert_eq!(
        card.roles.iter().map(|r| r.attempt_id).collect::<Vec<_>>(),
        [child]
    );
    let queued = store.thread_open(task, 100)?.queued;
    assert_eq!(
        queued
            .iter()
            .map(|m| m.receipt.text.as_deref())
            .collect::<Vec<_>>(),
        [Some("Also check the prices")],
        "the quit keeps the queued message"
    );
    Ok(())
}

#[test]
fn a_quit_stays_the_quits_when_the_worker_stops_its_calls_first() -> Result<()> {
    for user_stopped in [false, true] {
        let mut w = working()?;
        if user_stopped {
            // The user's Stop commits before it wakes the worker.
            w.f.store.cancel_task(w.task)?;
            let view = w.app.open_task(w.task)?;
            view.execution.shared.state.lock().unwrap().cancelling = true;
        }
        // A working call's worker writes often; one write is under way
        // when the quit comes.
        let (release, writer) = hold_lock(&w.f.store.path)?;
        let short = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(release);
        });
        w.app.request_stop();
        short.join().unwrap();
        writer.join().unwrap()?;
        worker_stops(&mut w)?;
        w.app.shutdown()?;
        if user_stopped {
            assert!(
                w.f.store.quit_stop(w.task)?.is_none(),
                "the user's Stop stays quiet"
            );
            assert!(
                w.f.store.thread_open(w.task, 100)?.queued.is_empty(),
                "the user's Stop cancels queued messages"
            );
            continue;
        }
        assert_quit_kept(&w.f.store, w.task, w.child.id)?;
    }
    Ok(())
}

#[test]
fn a_quit_the_lock_kept_from_saving_is_saved_with_the_workers_first_stop() -> Result<()> {
    let log = crate::diagnostics::install_for_tests().to_owned();
    let mut w = working()?;
    // The lock outlasts the quit's own wait: it is released only once the
    // quit has given up, however slowly the machine runs.
    let (release, writer) = hold_lock(&w.f.store.path)?;
    w.app.request_stop();
    drop(release);
    writer.join().unwrap()?;
    worker_stops(&mut w)?;
    w.app.shutdown()?;
    assert_quit_kept(&w.f.store, w.task, w.child.id)?;
    crate::diagnostics::flush(std::time::Duration::from_secs(2));
    let lines = std::fs::read_to_string(&log)?;
    assert!(
        lines.lines().any(|line| line.contains("quit")
            && line.contains("could not save that the quit stopped task")),
        "the failure is in the diagnostics log"
    );
    Ok(())
}

/// A `sleep` in its own process group, saved as `attempt`'s CLI. The guard
/// kills the group on every exit path.
fn cli(
    store: &mut Store,
    attempt: i64,
) -> Result<(std::process::Child, crate::supervisor::tests::Group)> {
    use std::os::unix::process::CommandExt;
    let child = std::process::Command::new("/bin/sleep")
        .arg("60")
        .process_group(0)
        .spawn()?;
    let pid = child.id() as i32;
    let identity = crate::supervisor::tests::identity(pid);
    let mut record = store.prepare_process(attempt)?;
    record.leader = Some(identity.clone());
    record.members = vec![identity];
    record.phase = crate::ProcessPhase::Running;
    store.save_process(&record)?;
    Ok((child, crate::supervisor::tests::Group(pid)))
}
/// The next launch: it stops what the previous run left, as after a crash.
fn next_launch(store: &Store) -> Result<()> {
    let mut app = TaskRuntime::try_new(
        &store.path,
        RuntimeConfig {
            catalog: Vec::new(),
            clients: vec![],
            policy: crate::Policy {
                revision: "fixture".into(),
                models: vec![],
            },
        },
    )?;
    app.stop_left_running()?;
    app.finish_left_running();
    app.shutdown()
}

#[test]
fn a_quit_that_can_save_nothing_ends_the_clis_and_the_next_launch_shows_the_card() -> Result<()> {
    let log = crate::diagnostics::install_for_tests();
    // The longest quit the code allows: a save that starts just before the
    // deadline waits for the database, then the CLIs whose stop it could not
    // save get their TERM and KILL waits. The slack covers a slow runner.
    let longest = QUIT_LIMIT
        + crate::store::BUSY_WAIT
        + crate::supervisor::TERM_WAIT
        + crate::supervisor::KILL_WAIT
        + std::time::Duration::from_secs(2);
    // `partial`: the worker's call stops save before the lock comes back.
    for partial in [false, true] {
        let mut w = working()?;
        let mut clis = [
            cli(&mut w.f.store, w.parent.id)?,
            cli(&mut w.f.store, w.child.id)?,
        ];
        let (release, writer) = hold_lock(&w.f.store.path)?;
        let (release, writer) = if partial {
            w.app.request_stop();
            drop(release);
            writer.join().unwrap()?;
            for id in [w.child.id, w.parent.id] {
                w.f.store.request_stop(id, crate::Outcome::Cancelled)?;
            }
            hold_lock(&w.f.store.path)?
        } else {
            (release, writer)
        };
        let started = std::time::Instant::now();
        w.app.shutdown()?;
        let took = started.elapsed();
        if took > longest {
            crate::diagnostics::flush(std::time::Duration::from_secs(2));
            let lines = std::fs::read_to_string(log).unwrap_or_default();
            panic!("the quit took {took:?}; its diagnostics:\n{lines}");
        }
        for (child, _) in &mut clis {
            crate::supervisor::tests::until(|| child.try_wait().is_ok_and(|e| e.is_some()));
        }
        // The host's drop and the runtime's drop quit again; neither waits.
        let again = std::time::Instant::now();
        w.app.shutdown()?;
        assert!(
            again.elapsed() < std::time::Duration::from_secs(1),
            "the second quit took {:?}",
            again.elapsed()
        );
        drop(release);
        writer.join().unwrap()?;
        // The task still reads as stopping, so look at the record itself.
        assert_eq!(
            crate::quit_stop::recorded(&w.f.store.db, w.task)?,
            partial,
            "only a saved call stop carried the quit"
        );
        assert_eq!(w.f.store.thread_open(w.task, 100)?.queued.len(), 1);
        next_launch(&w.f.store)?;
        assert_quit_kept(&w.f.store, w.task, w.child.id)?;
    }
    Ok(())
}
