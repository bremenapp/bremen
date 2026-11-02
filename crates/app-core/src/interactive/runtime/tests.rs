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
