use super::*;
use rusqlite::params;

thread_local! {
    static AFTER_TASK_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn after_task_read() {
    let hook = AFTER_TASK_READ.with_borrow_mut(Option::take);
    if let Some(hook) = hook {
        hook();
    }
}

struct ReadHook;
impl ReadHook {
    fn install(hook: impl FnOnce() + 'static) -> Self {
        AFTER_TASK_READ.with_borrow_mut(|slot| {
            assert!(slot.is_none());
            *slot = Some(Box::new(hook));
        });
        Self
    }
}
impl Drop for ReadHook {
    fn drop(&mut self) {
        AFTER_TASK_READ.with_borrow_mut(|slot| *slot = None);
    }
}

pub(super) fn fixture() -> Result<(tempfile::TempDir, TaskController, Value)> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
    let task = store.create_task("Read one committed state", &workspace)?;
    // A display-only fixture; it has no provider or admitted execution.
    let flow = json!({
        "task_id":task.id, "revision":1, "team":{"id":1,"revision":1},
        "checkpoint":null, "action":{"kind":"ask","question":"Before commit"},
        "source":{"role":"orchestrator","model":{"provider":"fixture","account":"local",
            "product":"fixture","model":"fixture"}, "effort":"low", "purpose":"work",
            "instructions":"Inspect", "reason":"Fixture"},
        "active":null, "feedback":"", "verification":null
    });
    store.db.execute(
        "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
        params![task.id, flow.to_string()],
    )?;
    let controller = TaskController {
        store,
        session: "view".into(),
        task_id: task.id,
        config: Arc::new(RuntimeSettings::new(RuntimeConfig {
            clients: vec![],
            policy: Policy {
                account_credits: Default::default(),
                revision: "fixture".into(),
                models: vec![],
            },
        })),
        execution: Arc::default(),
        _owned_runtime: None,
    };
    Ok((root, controller, flow))
}

#[test]
fn memory_only_approval_and_runtime_close_notify_observers() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (_root, original, _) = fixture()?;
    let mut runtime = TaskRuntime::new(&original.store.path, original.config.snapshot())?;
    let mut controller = runtime.open_task(original.task_id)?;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let _subscription = original.store.observe_changes(move |_| {
        seen.fetch_add(1, Ordering::Relaxed);
    });
    let mut host = InteractiveHost {
        shared: controller.execution.shared.clone(),
        policy_revision: "fixture".into(),
        input_request: None,
    };
    assert_eq!(host.poll_request("fixture_prompt", || Ok(json!({})))?, None);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let snapshot = controller.snapshot()?;
    controller.apply(Action::Respond {
        session: snapshot.session,
        revision: snapshot.revision,
        request_id: snapshot.pending.unwrap().id,
        accept: false,
    })?;
    assert_eq!(
        host.poll_request("fixture_prompt", || unreachable!())?,
        Some(false)
    );
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    runtime.close_task(original.task_id)?;
    assert!(calls.load(Ordering::Relaxed) > 2);
    Ok(())
}

#[test]
fn snapshot_does_not_mix_a_concurrent_commit_with_its_first_read() -> Result<()> {
    let (_root, c, mut next) = fixture()?;
    let mut writer = Store::open(&c.store.path)?;
    let task_id = c.task_id;
    next["revision"] = json!(2);
    next["action"]["question"] = json!("After commit");
    let _hook = ReadHook::install(move || {
        let tx = writer.db.transaction().unwrap();
        crate::store::state(&tx, task_id, TaskState::Interrupted).unwrap();
        tx.execute(
            "UPDATE orchestrations SET revision=2,data=?2 WHERE task_id=?1",
            params![task_id, next.to_string()],
        )
        .unwrap();
        tx.execute("INSERT INTO user_messages(task_id,client_id,at_ms,text,context_bytes,status) VALUES(?1,'new',1,'Continue',8,'pending')", [task_id]).unwrap();
        tx.commit().unwrap();
    });

    let before = c.snapshot()?;
    assert_eq!(before.workflow_revision, 1);
    assert_eq!(before.question.as_deref(), Some("Before commit"));
    assert_eq!(before.pending_messages, 0);
    assert!(!before.can_run && !before.can_cancel);
    assert!(c.store.db.is_autocommit());

    let after = c.snapshot()?;
    assert_eq!(after.workflow_revision, 2);
    assert_eq!(after.question, None);
    assert_eq!(after.pending_messages, 1);
    assert!(after.can_run && after.can_cancel);
    assert!(after.status.as_deref().unwrap().contains("interrupted"));
    assert!(c.store.db.is_autocommit());
    Ok(())
}

#[test]
fn failed_snapshot_releases_its_read_transaction() -> Result<()> {
    let (_root, c, flow) = fixture()?;
    c.store.db.execute(
        "UPDATE orchestrations SET data='invalid JSON' WHERE task_id=?1",
        [c.task_id],
    )?;
    assert!(c.snapshot().is_err());
    assert!(c.store.db.is_autocommit());
    c.store.db.execute(
        "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
        params![c.task_id, flow.to_string()],
    )?;
    assert_eq!(c.snapshot()?.question.as_deref(), Some("Before commit"));
    assert!(c.store.db.is_autocommit());
    Ok(())
}

#[test]
fn trashed_task_rejects_new_input_until_restored() -> Result<()> {
    let (_root, mut controller, _) = fixture()?;
    let id = controller.task_id;
    controller
        .store
        .send_message(id, "saved", "Keep this message")?;
    let mut other = Store::open(&controller.store.path)?;
    other.trash_task(id)?;
    let before = controller.store.user_messages(id, 0, 10)?;
    assert!(controller
        .store
        .send_message(id, "late", "Run this hidden request")
        .is_err());
    assert_eq!(
        controller.store.user_messages(id, 0, 10)?.len(),
        before.len()
    );
    other.restore_task(id)?;
    assert!(!controller
        .store
        .send_message(id, "saved", "Keep this message")?);
    assert!(controller
        .store
        .send_message(id, "late", "Run this hidden request")?);
    assert_eq!(controller.store.user_messages(id, 0, 10)?.len(), 2);
    assert!(!controller.snapshot()?.running);
    Ok(())
}

#[test]
fn quota_wait_ends_on_input_cancellation_or_shutdown_and_clears_its_deadline() {
    let far = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
        + 3_600_000;
    for (change, resumes) in [("message", true), ("cancel", true), ("close", false)] {
        let shared = Arc::new(Shared::default());
        let waiting = shared.clone();
        let worker =
            std::thread::spawn(move || wait_for_reset(&waiting, far, "five_hour", || false));
        let started = std::time::Instant::now();
        loop {
            let state = shared.state.lock().unwrap();
            if let Some(until) = state.waiting_until {
                assert!(until >= far);
                assert!(state.status.as_deref().unwrap().contains("five_hour"));
                break;
            }
            drop(state);
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        {
            let mut state = shared.state.lock().unwrap();
            match change {
                "cancel" => state.cancelling = true,
                "close" => state.closed = true,
                _ => {}
            }
            state.changed();
            shared.ready.notify_all();
        }
        assert_eq!(worker.join().unwrap(), resumes, "{change}");
        let state = shared.state.lock().unwrap();
        assert!(state.waiting_until.is_none() && state.status.is_none());
    }
}

#[test]
fn poisoned_runtime_state_still_serves_readers_and_shutdown() {
    let shared = Arc::new(Shared::default());
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let holder = shared.clone();
    let panicked = std::thread::spawn(move || {
        let mut state = holder.lock();
        state.running = true;
        panic!("snapshot failed while holding the runtime state");
    })
    .join()
    .is_err();
    std::panic::set_hook(previous);
    assert!(panicked && shared.state.is_poisoned());
    // The worker's final status write and shutdown both go through lock().
    assert!(shared.lock().running);
    shared.lock().running = false;
    assert!(!shared.lock().running);
}

#[test]
fn quota_wait_does_not_lose_input_or_policy_changes_before_sleep() {
    let shared = Shared::default();
    assert!(wait_for_reset(&shared, i64::MAX, "five_hour", || true));
    assert!(shared.state.lock().unwrap().waiting_until.is_none());
}

#[test]
fn quota_wait_rechecks_wall_clock_without_notifications_or_repeated_admission_checks() {
    use std::sync::{
        atomic::{AtomicI64, AtomicUsize, Ordering},
        mpsc,
    };
    use std::time::Duration;

    // Cover a future reset and a stale reset that must retain the retry margin.
    for reset in [3_700_000, 50_000] {
        let shared = Arc::new(Shared::default());
        let clock = Arc::new(AtomicI64::new(100_000));
        let checks = Arc::new(AtomicUsize::new(0));
        let waiting = shared.clone();
        let time = clock.clone();
        let admissions = checks.clone();
        let (done, result) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let resume = wait_for_reset_with_clock(
                &waiting,
                reset,
                "five_hour",
                || {
                    admissions.fetch_add(1, Ordering::SeqCst);
                    false
                },
                || time.load(Ordering::SeqCst),
                Duration::from_millis(5),
            );
            done.send(resume).unwrap();
        });
        let started = std::time::Instant::now();
        let (deadline, revision) = loop {
            let state = shared.state.lock().unwrap();
            if let Some(deadline) = state.waiting_until {
                break (deadline, state.revision);
            }
            drop(state);
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(
            deadline,
            (reset + RESET_MARGIN_MS).max(100_000 + MIN_RETRY_MS)
        );
        // A backward correction must not resume work or change displayed state.
        clock.store(10_000, Ordering::SeqCst);
        assert!(result.recv_timeout(Duration::from_millis(30)).is_err());
        clock.store(deadline - 1, Ordering::SeqCst);
        assert!(result.recv_timeout(Duration::from_millis(30)).is_err());
        assert_eq!(shared.state.lock().unwrap().revision, revision);
        assert_eq!(checks.load(Ordering::SeqCst), 1);

        // No message, policy change or condition-variable signal accompanies
        // this forward correction. The clock check alone must end the wait.
        clock.store(deadline, Ordering::SeqCst);
        let resumed = result.recv_timeout(Duration::from_secs(2));
        if resumed.is_err() {
            shared.state.lock().unwrap().closed = true;
            shared.ready.notify_all();
        }
        worker.join().unwrap();
        assert!(resumed.unwrap());
        let state = shared.state.lock().unwrap();
        assert!(
            state.waiting_until.is_none() && state.reset_ms.is_none() && state.status.is_none()
        );
    }
}

#[test]
fn interrupted_native_plan_is_hidden_until_a_real_worker_is_attached() -> Result<()> {
    let (_root, original, mut flow) = fixture()?;
    let task = original.store.task(original.task_id)?;
    // A crash leaves these durable rows while the new runtime has no worker.
    let attempt = Attempt {
        account_label: None,
        id: 1,
        task_id: task.id,
        assignment: Assignment {
            purpose: Some(Purpose::Work),
            model: ModelId {
                provider: "openai".into(),
                account: "fixture".into(),
                product: "codex".into(),
                model: "fixture".into(),
            },
            selection: None,
            team: None,
            role: "orchestrator".into(),
            billing: Billing::Subscription,
            writes_workspace: true,
        },
        started_ms: 1,
        ended_ms: None,
        last_seq: 0,
        outcome: None,
        stop_requested: None,
        stop: None,
        reason: "Interrupted display fixture".into(),
        previous_attempt: None,
        previous_seq: None,
        input_checkpoint: None,
    };
    original.store.db.execute(
        "INSERT INTO attempts VALUES(1,?1,?2)",
        params![task.id, serde_json::to_string(&attempt)?],
    )?;
    original.store.db.execute(
        "INSERT INTO leases VALUES(?1,?2,1)",
        params![task.workspace.to_string_lossy(), task.id],
    )?;
    original.store.db.execute("INSERT INTO provider_states VALUES(1,?1)", [json!({"turn_status":"Running","turn_id":"before-crash","plan":[["Inspect", "inProgress"]]}).to_string()])?;
    flow["active"] = json!({"Model":1});
    original.store.db.execute(
        "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
        params![task.id, flow.to_string()],
    )?;
    crate::store::state(&original.store.db, task.id, TaskState::Running)?;
    let mut app = TaskRuntime::new(&original.store.path, original.config.snapshot())?;
    let view = app.open_task(task.id)?;
    let reopened = view.snapshot()?;
    assert!(!reopened.running && reopened.native_plan.is_none());
    assert_eq!(
        reopened.recovery,
        Some(ProcessOwner::Attempt { attempt_id: 1 })
    );
    assert!(!reopened.can_run);
    // Reattaching to an existing running worker retains its current plan.
    view.execution.shared.state.lock().unwrap().running = true;
    let attached = app.open_task(task.id)?;
    assert_eq!(
        attached.snapshot()?.native_plan.unwrap().turn_id,
        "before-crash"
    );
    view.execution.shared.state.lock().unwrap().recovering = true;
    assert!(attached.snapshot()?.native_plan.is_none());
    assert_eq!(
        recovery::owner(&view.store, task.id)?,
        Some(ProcessOwner::Attempt { attempt_id: 1 })
    );
    view.execution.shared.state.lock().unwrap().running = false;
    app.shutdown()?;
    Ok(())
}

#[test]
fn next_instruction_is_hidden_during_execution_questions_and_cleanup() -> Result<()> {
    let (_root, mut c, mut flow) = fixture()?;
    flow["action"] = json!({"kind":"reply"});
    flow["next_instruction"] = json!("다음 지시");
    c.store.db.execute(
        "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
        params![c.task_id, flow.to_string()],
    )?;
    crate::store::state(&c.store.db, c.task_id, TaskState::Completed)?;
    assert_eq!(c.snapshot()?.next_instruction.as_deref(), Some("다음 지시"));
    for mode in 0..6 {
        {
            let mut state = c.execution.shared.state.lock().unwrap();
            match mode {
                0 => state.running = true,
                1 => state.cancelling = true,
                2 => state.recovering = true,
                3 => {
                    state.pending = Some(Prompt {
                        id: 1,
                        kind: "agent_stop",
                        detail: json!({}),
                    })
                }
                4 => state.waiting_until = Some(i64::MAX),
                _ => state.closed = true,
            }
        }
        assert!(c.snapshot()?.next_instruction.is_none(), "mode {mode}");
        *c.execution.shared.state.lock().unwrap() = State::default();
    }
    for state in [
        TaskState::Ready,
        TaskState::Waiting,
        TaskState::Running,
        TaskState::Blocked,
        TaskState::Interrupted,
    ] {
        crate::store::state(&c.store.db, c.task_id, state)?;
        assert!(c.snapshot()?.next_instruction.is_none());
    }
    crate::store::state(&c.store.db, c.task_id, TaskState::Completed)?;
    c.store.send_message(c.task_id, "new", "계속해 줘")?;
    assert!(c.snapshot()?.next_instruction.is_none());
    crate::messages::cancel_outstanding(&c.store.db, c.task_id)?;
    assert!(
        c.snapshot()?.next_instruction.is_none(),
        "cancelling a pending message cannot restore an old suggestion"
    );
    Ok(())
}

#[test]
fn pending_message_edits_and_deletion_are_atomic_and_refresh_history() -> Result<()> {
    let (root, mut controller, _) = fixture()?;
    let id = controller.task_id;
    controller.store.send_message(id, "queue-1", "original")?;
    let message = controller.store.user_messages(id, 0, 10)?[0].id;
    let action = |text: &str, expected: &str| Action::EditPendingMessage {
        session: "view".into(),
        message_id: message,
        expected_text: expected.into(),
        text: text.into(),
    };
    controller.apply(action("edited", "original"))?;
    assert!(controller.apply(action("stale", "original")).is_err());
    assert!(controller.apply(action(" ", "edited")).is_err());
    assert_eq!(controller.store.user_messages(id, 0, 10)?[0].text, "edited");
    assert_eq!(controller.store.pending_messages(id)?, 1);
    let reader = crate::timeline::TimelineReader::open(&root.path().join("tasks.sqlite"))?;
    let page = reader.page(id, None, 100)?;
    let receipt = page
        .messages
        .iter()
        .find(|m| m.message_id == message)
        .unwrap();
    assert_eq!(receipt.text.as_deref(), Some("edited"));
    assert!(receipt.editable && !receipt.deleted);
    assert!(page
        .entries
        .iter()
        .filter(|e| matches!(e.reference, Some(crate::timeline::TimelineReference::Message(id)) if id == message))
        .all(|e| e.detail == "edited"));
    controller.apply(Action::DeletePendingMessage {
        session: "view".into(),
        message_id: message,
        expected_text: "edited".into(),
    })?;
    assert_eq!(controller.store.pending_messages(id)?, 0);
    let page = reader.page(id, None, 100)?;
    let receipt = page
        .messages
        .iter()
        .find(|m| m.message_id == message)
        .unwrap();
    assert!(receipt.deleted && !receipt.editable);
    assert_eq!(receipt.text.as_deref(), Some(""));
    assert!(controller.apply(action("revive", "")).is_err());
    // A concurrent store can claim a queued message; no stale edit can alter it.
    controller.store.send_message(id, "queue-2", "delivered")?;
    let next = controller.store.user_messages(id, message, 10)?[0].id;
    let other = Store::open(&root.path().join("tasks.sqlite"))?;
    for delivery in ["sending", "delivered", "handled"] {
        other.db.execute(
            "UPDATE user_messages SET delivery=?2 WHERE id=?1",
            params![next, delivery],
        )?;
        assert!(controller
            .store
            .change_pending_message(id, next, "delivered", Some("changed"))
            .is_err());
        assert!(controller
            .store
            .change_pending_message(id, next, "delivered", None)
            .is_err());
    }
    assert_eq!(
        controller.store.user_messages(id, message, 10)?[0].text,
        "delivered"
    );
    Ok(())
}

#[test]
fn question_options_follow_question_visibility_and_keep_free_form_reply_guards() -> Result<()> {
    let (_root, mut c, mut flow) = fixture()?;
    assert!(c.snapshot()?.question_options.is_empty()); // Historical record without options.
    flow["action"]["options"] = json!([
        {"label":"Inspect","description":"Review the result.","recommended":true},
        {"label":"Revise","description":"Update the result."}
    ]);
    c.store.db.execute(
        "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
        params![c.task_id, flow.to_string()],
    )?;
    let shown = c.snapshot()?;
    assert_eq!(shown.question_options.len(), 2);
    c.execution.shared.state.lock().unwrap().running = true;
    let hidden = c.snapshot()?;
    assert!(hidden.question.is_none() && hidden.question_options.is_empty());
    c.execution.shared.state.lock().unwrap().running = false;
    crate::store::state(&c.store.db, c.task_id, TaskState::Blocked)?;
    let hidden = c.snapshot()?;
    assert!(hidden.question.is_none() && hidden.question_options.is_empty());
    crate::store::state(&c.store.db, c.task_id, TaskState::Ready)?;
    assert!(c
        .store
        .send_message_at(
            c.task_id,
            "stale-choice",
            "Inspect",
            Some(shown.workflow_revision + 1)
        )
        .unwrap_err()
        .is::<crate::StaleMessageQuestion>());
    assert!(c.store.user_messages(c.task_id, 0, 10)?.is_empty());
    c.store.send_message_at(
        c.task_id,
        "custom-reply",
        "다른 방법으로 진행해 줘",
        Some(shown.workflow_revision),
    )?;
    assert_eq!(
        c.store.user_messages(c.task_id, 0, 10)?[0].text,
        "다른 방법으로 진행해 줘"
    );
    Ok(())
}

#[test]
fn elicitation_rejects_invalid_or_stale_answers_and_keeps_user_content() -> Result<()> {
    let (_root, mut controller, _) = fixture()?;
    let mut host = InteractiveHost {
        shared: controller.execution.shared.clone(),
        policy_revision: "fixture".into(),
        input_request: None,
    };
    let detail = json!({"params":{"mode":"form","serverName":"test","requestedSchema":{
        "type":"object","required":["choice"],"properties":{"choice":{"type":"string","enum":["a","b"]}}
    }}});
    assert!(host
        .poll_response("mcp_elicitation", || Ok(detail))?
        .is_none());
    let snapshot = controller.snapshot()?;
    let id = snapshot.pending.unwrap().id;
    for content in [json!({}), json!({"choice":"invalid"})] {
        assert!(controller
            .apply(Action::RespondElicitation {
                session: snapshot.session.clone(),
                revision: snapshot.revision,
                request_id: id,
                decision: ElicitationDecision::Accept,
                content: Some(content)
            })
            .is_err());
        assert_eq!(controller.snapshot()?.pending.unwrap().id, id);
    }
    // An old approve button cannot silently satisfy a required field.
    assert!(controller
        .apply(Action::Respond {
            session: snapshot.session.clone(),
            revision: snapshot.revision,
            request_id: id,
            accept: true
        })
        .is_err());
    controller.apply(Action::RespondElicitation {
        session: snapshot.session.clone(),
        revision: snapshot.revision,
        request_id: id,
        decision: ElicitationDecision::Accept,
        content: Some(json!({"choice":"b"})),
    })?;
    assert!(controller
        .apply(Action::RespondElicitation {
            session: snapshot.session,
            revision: snapshot.revision,
            request_id: id,
            decision: ElicitationDecision::Accept,
            content: Some(json!({"choice":"a"}))
        })
        .is_err());
    assert_eq!(
        host.poll_response("mcp_elicitation", || unreachable!())?,
        Some(ApprovalResponse {
            decision: ApprovalDecision::Approve,
            content: Some(json!({"choice":"b"}))
        })
    );
    assert!(controller.snapshot()?.pending.is_none());
    Ok(())
}
