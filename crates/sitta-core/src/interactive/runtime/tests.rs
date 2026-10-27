use super::*;
use crate::interactive::Action;
use crate::interactive::Prompt;
use crate::LimitChoice;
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
fn daily_rehearsals_reach_future_workers_only_after_saving() -> Result<()> {
    let (_root, original, _) = super::super::tests::fixture()?;
    let executable = tempfile::NamedTempFile::new()?;
    let mut config = original.config.snapshot();
    config.clients.push(crate::providers::Client::new(
        crate::providers::Provider::Codex,
        executable.path().to_owned(),
    ));
    let app = TaskRuntime::try_new(&original.store.path, config)?;
    let mut updates = app.config.clients.read().unwrap().clone();
    let receipt = crate::providers::Rehearsal::read("new-version", &[executable.path()])?;
    updates[0].rehearsal = Some(receipt.clone());
    let before = app.config.clients.read().unwrap()[0].rehearsal.clone();
    assert!(app
        .cache_rehearsals(&updates, || anyhow::bail!("settings disk unavailable"))
        .is_err());
    assert_eq!(app.config.clients.read().unwrap()[0].rehearsal, before);
    {
        let _reader = app.config.clients.read().unwrap();
        assert!(!app.cache_rehearsals(&updates, || {
            panic!("A busy reader must defer persistence instead of blocking")
        })?);
    }
    assert!(app.cache_rehearsals(&updates, || Ok(()))?);
    assert_eq!(
        app.config.clients.read().unwrap()[0].rehearsal,
        Some(receipt)
    );

    updates[0].executable = Path::new("/different/cli").to_owned();
    updates[0].rehearsal = None;
    assert!(app.cache_rehearsals(&updates, || Ok(()))?);
    assert!(app.config.clients.read().unwrap()[0].rehearsal.is_some());
    Ok(())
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
            account_credits: Default::default(),
            revision: "late".into(),
            models: vec![]
        })
        .is_err());
    Ok(())
}

fn limit_fixture(provider: &str) -> Result<(tempfile::TempDir, TaskRuntime, TaskController)> {
    let (root, original, mut flow) = super::super::tests::fixture()?;
    flow["source"]["model"]["provider"] = json!(provider);
    flow["action"] = json!({"kind": "model", "request": flow["source"].clone()});
    original.store.db.execute(
        "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
        rusqlite::params![original.task_id, flow.to_string()],
    )?;
    crate::store::state(&original.store.db, original.task_id, TaskState::Waiting)?;
    let question = json!({
        "window": "short", "can_continue": true, "role": "orchestrator",
        "model": flow["source"]["model"], "effort": "low", "resets_ms": i64::MAX,
        "reason": "The usage cap has been reached.", "waiting": false,
        "models": [{
            "model": {"provider": "openai", "account": "local", "product": "fixture", "model": "other"},
            "effort": {"kind": "levels", "values": ["low"]}
        }]
    });
    original.store.db.execute(
        "INSERT INTO task_limits VALUES(?1,?2)",
        rusqlite::params![original.task_id, question.to_string()],
    )?;
    // No CLI clients are configured: these tests exercise admission and durable
    // answers without opening a provider session after the gate is released.
    let mut runtime = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let view = runtime.open_task(original.task_id)?;
    Ok((root, runtime, view))
}

fn limit_action(view: &TaskController, choice: LimitChoice) -> Result<Action> {
    Ok(Action::AnswerLimit {
        session: view.session.clone(),
        revision: view.execution.shared.lock().revision,
        workflow_revision: view.store.workflow(view.task_id)?.unwrap().revision,
        choice,
    })
}

#[test]
fn cli_update_blocks_limit_resumption_without_consuming_the_answer() -> Result<()> {
    for choice in [
        LimitChoice::Retry,
        LimitChoice::ContinueTo100,
        LimitChoice::Wait,
    ] {
        let (_root, mut runtime, mut view) = limit_fixture("openai")?;
        runtime.set_cli_updating(Some(flow::Provider::Codex))?;
        let question = serde_json::to_value(view.store.limit_question(view.task_id)?)?;
        let writes = view.store.db.total_changes();
        let error = view
            .apply(limit_action(&view, choice.clone())?)
            .unwrap_err();
        assert!(error.to_string().contains("CLI update and reconnection"));
        assert_eq!(view.store.db.total_changes(), writes);
        assert_eq!(view.store.workflow(view.task_id)?.unwrap().revision, 1);
        assert_eq!(
            serde_json::to_value(view.store.limit_question(view.task_id)?)?,
            question
        );
        assert!(!view.execution.shared.lock().running);
        assert!(view.execution.worker.lock().unwrap().is_none());

        runtime.set_cli_updating(None)?;
        view.apply(limit_action(&view, choice)?)?;
        assert_eq!(view.store.workflow(view.task_id)?.unwrap().revision, 2);
        assert!(view.execution.worker.lock().unwrap().is_some());
        runtime.shutdown()?;
    }
    Ok(())
}

#[test]
fn cli_update_blocks_structured_and_text_switches_into_its_provider() -> Result<()> {
    for text in [false, true] {
        for waiting in [false, true] {
            let (_root, mut runtime, mut view) = limit_fixture("anthropic")?;
            runtime.set_cli_updating(Some(flow::Provider::Codex))?;
            // A live worker waiting on another provider may be answered without
            // spawning a worker; the same gate must protect that wakeup.
            if waiting {
                let mut state = view.execution.shared.lock();
                state.running = true;
                state.waiting_until = Some(i64::MAX);
            }
            let switch = LimitChoice::Switch {
                model: view.store.limit_question(view.task_id)?.unwrap().models[0]
                    .model
                    .clone(),
                effort: None,
            };
            let action = if text {
                Action::Answer {
                    session: view.session.clone(),
                    revision: view.execution.shared.lock().revision,
                    workflow_revision: 1,
                    answer: "model 1".into(),
                }
            } else {
                limit_action(&view, switch.clone())?
            };
            let writes = view.store.db.total_changes();
            assert!(view
                .apply(action)
                .unwrap_err()
                .to_string()
                .contains("CLI update and reconnection"));
            assert_eq!(view.store.db.total_changes(), writes);
            assert_eq!(view.store.workflow(view.task_id)?.unwrap().revision, 1);
            assert!(view.store.task_model_changes(view.task_id)?.is_empty());
            assert!(view.store.limit_question(view.task_id)?.is_some());
            assert_eq!(view.execution.shared.lock().running, waiting);
            assert!(view.execution.worker.lock().unwrap().is_none());

            runtime.set_cli_updating(None)?;
            view.apply(limit_action(&view, switch)?)?;
            assert_eq!(view.store.task_model_changes(view.task_id)?.len(), 1);
            assert!(view.store.limit_question(view.task_id)?.is_none());
            // The synthetic waiting state has no actual worker to cancel.
            if waiting {
                view.execution.shared.lock().running = false;
            }
            runtime.shutdown()?;
        }
    }
    Ok(())
}

#[test]
fn cli_update_preserves_limit_stop_and_other_provider_continuation() -> Result<()> {
    for text in [false, true] {
        let (_root, mut runtime, mut view) = limit_fixture("openai")?;
        runtime.set_cli_updating(Some(flow::Provider::Codex))?;
        let action = if text {
            Action::Answer {
                session: view.session.clone(),
                revision: view.execution.shared.lock().revision,
                workflow_revision: 1,
                answer: "stop".into(),
            }
        } else {
            limit_action(&view, LimitChoice::Stop)?
        };
        view.apply(action)?;
        assert_eq!(view.store.task(view.task_id)?.state, TaskState::Interrupted);
        assert!(view.store.limit_question(view.task_id)?.is_none());
        assert!(!view.execution.shared.lock().running);
        assert!(view.execution.worker.lock().unwrap().is_none());
        runtime.shutdown()?;
    }
    let (_root, mut runtime, mut view) = limit_fixture("anthropic")?;
    runtime.set_cli_updating(Some(flow::Provider::Codex))?;
    view.apply(limit_action(&view, LimitChoice::Retry)?)?;
    assert_eq!(view.store.workflow(view.task_id)?.unwrap().revision, 2);
    assert!(view.store.limit_question(view.task_id)?.is_none());
    assert!(view.execution.worker.lock().unwrap().is_some());
    runtime.shutdown()?;
    Ok(())
}
