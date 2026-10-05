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
    let mut app = TaskRuntime::new(&original.store.path, (*original.config).clone())?;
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
