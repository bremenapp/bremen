use super::*;
use std::{cell::RefCell, rc::Rc};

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
fn shutdown_closes_every_task_before_waiting_for_database_writes() -> Result<()> {
    let (_root, original, mut flow) = super::super::tests::fixture()?;
    let mut app = TaskRuntime::new(
        &original.store.path,
        original.config.read().unwrap().clone(),
    )?;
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
            kind: "command_permission",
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
    let mut app = TaskRuntime::new(
        &original.store.path,
        original.config.read().unwrap().clone(),
    )?;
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
    let mut app = TaskRuntime::new(
        &original.store.path,
        original.config.read().unwrap().clone(),
    )?;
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
    let mut app = TaskRuntime::new(
        &original.store.path,
        original.config.read().unwrap().clone(),
    )?;
    let view = app.open_task(original.task_id)?;
    let mut policy = view.config.read().unwrap().policy.clone();
    policy.revision = "changed-limits".into();
    app.set_policy(policy)?;
    assert_eq!(
        view.config.read().unwrap().policy.revision,
        "changed-limits"
    );
    assert_eq!(
        app.open_task(original.task_id)?
            .config
            .read()
            .unwrap()
            .policy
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
