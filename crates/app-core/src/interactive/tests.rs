use super::*;
use crate::interactive::task_controller::MIN_RETRY_MS;
use crate::interactive::task_controller::RESET_MARGIN_MS;
use crate::providers::ApprovalDecision;
use crate::providers::ApprovalResponse;
use crate::Assignment;
use crate::Attempt;
use crate::Billing;
use crate::Purpose;
use rusqlite::params;

mod blocked_tasks;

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
            catalog: Vec::new(),
            clients: vec![],
            policy: Policy {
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
    let mut runtime = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let mut controller = runtime.open_task(original.task_id)?;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let task_id = original.task_id;
    let _subscription = original.store.observe_changes(move |change| {
        // Memory-only state belongs to its task, whatever the commit hints say.
        if change.tasks.as_deref() == Some(&[task_id]) {
            seen.fetch_add(1, Ordering::Relaxed);
        }
    });
    let mut host = InteractiveHost {
        shared: controller.execution.shared.clone(),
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
fn every_reply_checks_the_pending_request_before_validating_its_contents() -> Result<()> {
    let (_root, mut controller, _) = fixture()?;
    let mut host = InteractiveHost {
        shared: controller.execution.shared.clone(),
        input_request: None,
    };
    assert_eq!(host.poll_request("fixture_prompt", || Ok(json!({})))?, None);
    let snapshot = controller.snapshot()?;
    let id = snapshot.pending.unwrap().id;
    let replies = |request_id, revision| {
        let session = snapshot.session.clone();
        [
            Action::Respond {
                session: session.clone(),
                revision,
                request_id,
                accept: true,
            },
            Action::RespondNative {
                session: session.clone(),
                revision,
                request_id,
                response: json!({}),
                instructions: None,
                for_task: true,
            },
            Action::RespondElicitation {
                session,
                revision,
                request_id,
                decision: ElicitationDecision::Accept,
                content: None,
            },
        ]
    };
    for action in replies(id + 1, snapshot.revision) {
        let error = controller.apply(action).unwrap_err();
        assert!(error.to_string().contains("another execution"));
    }
    host.shared.lock().cancelling = true;
    for action in replies(id, snapshot.revision) {
        let error = controller.apply(action).unwrap_err();
        assert!(error.to_string().contains("cancelled"));
    }
    host.shared.lock().cancelling = false;
    controller.apply(Action::Respond {
        session: snapshot.session.clone(),
        revision: snapshot.revision,
        request_id: id,
        accept: false,
    })?;
    // Use the current revision so only the consumed request blocks a second answer.
    for action in replies(id, controller.snapshot()?.revision) {
        let error = controller.apply(action).unwrap_err();
        assert!(error.to_string().contains("already been handled"));
    }
    assert_eq!(
        host.poll_request("fixture_prompt", || unreachable!())?,
        Some(false)
    );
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
    // The interrupted state says it; the status adds no sentence.
    assert_eq!(after.status, None);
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
        let worker = std::thread::spawn(move || {
            crate::interactive::task_controller::wait_for_reset(&waiting, far, "five_hour", || {
                false
            })
        });
        let started = std::time::Instant::now();
        loop {
            let state = shared.state.lock().unwrap();
            if let Some(until) = state.waiting_until {
                assert!(until >= far);
                assert!(state
                    .status
                    .as_ref()
                    .and_then(|line| line.text.as_deref())
                    .unwrap()
                    .contains("five_hour"));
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
fn poisoned_policy_finishes_the_worker_without_admitting_execution() -> Result<()> {
    let (_root, original, _) = fixture()?;
    let mut runtime = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let mut controller = runtime.open_task(original.task_id)?;
    let config = controller.config.clone();
    assert!(thread::spawn(move || {
        let _policy = config.policy.write().unwrap();
        panic!("policy update failed");
    })
    .join()
    .is_err());

    controller.apply(Action::Message {
        session: controller.session.clone(),
        message_id: "poisoned-policy".into(),
        text: "Continue".into(),
        reply_to: None,
        to_attempt: None,
        // Nothing runs, so a queued message is sent now.
        queue: true,
    })?;
    let held: bool = controller.store.db.query_row(
        "SELECT held FROM user_messages WHERE client_id='poisoned-policy'",
        [],
        |r| r.get(0),
    )?;
    assert!(!held);
    let worker = controller.execution.worker.lock().unwrap().take().unwrap();
    assert!(worker.join().is_ok(), "the worker must record its failure");
    let snapshot = controller.snapshot()?;
    assert!(!snapshot.running);
    assert_eq!(
        controller.execution.shared.lock().result_reason,
        Some(TaskStatusReason::Error)
    );
    assert_eq!(
        controller
            .store
            .db
            .query_row("SELECT count(*) FROM attempts", [], |row| {
                row.get::<_, i64>(0)
            })?,
        0
    );
    runtime.shutdown()?;
    Ok(())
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
    assert!(crate::interactive::task_controller::wait_for_reset(
        &shared,
        i64::MAX,
        "five_hour",
        || true
    ));
    assert!(shared.state.lock().unwrap().waiting_until.is_none());
}

#[test]
fn quota_wait_rechecks_wall_clock_without_notifications_or_repeated_admission_checks() {
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
    use std::sync::mpsc;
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
            let resume = crate::interactive::task_controller::wait_for_reset_with_clock(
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
        question_for: None,
        question_id: None,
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
            crew: None,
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
        parent_attempt: None,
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
    original
        .store
        .db
        .execute("INSERT INTO lease_holders VALUES(1,?1)", params![task.id])?;
    original.store.db.execute("INSERT INTO provider_states VALUES(1,?1)", [json!({"turn_status":"Running","turn_id":"before-crash","plan":[["Inspect", "inProgress"]]}).to_string()])?;
    flow["active"] = json!({"Model":1});
    original.store.db.execute(
        "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
        params![task.id, flow.to_string()],
    )?;
    crate::store::state(&original.store.db, task.id, TaskState::Running)?;
    let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
    let view = app.open_task(task.id)?;
    let reopened = view.snapshot()?;
    assert!(!reopened.running && reopened.native_plan.is_none());
    assert_eq!(reopened.recovery, Some(ProcessOwner { attempt_id: 1 }));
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
        Some(ProcessOwner { attempt_id: 1 })
    );
    view.execution.shared.state.lock().unwrap().running = false;
    app.shutdown()?;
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
fn form_prompts_reject_invalid_or_stale_answers_and_keep_user_content() -> Result<()> {
    use crate::providers::fixtures;
    let elicitation = json!({"mode":"form","serverName":"test","requestedSchema":{
        "type":"object","required":["choice"],"properties":{"choice":{"type":"string","enum":["a","b"]}}
    }});
    let codex = json!({"questions":[{"id":"placement","header":"Placement","question":"Where?",
        "options":[{"label":"Top","description":"First screen"}],"isOther":true}]});
    let claude = json!({"questions":[{"question":"Which branch?","header":"Branch",
        "options":[{"label":"main","description":"Default"}]}]});
    for (request, params, invalid, valid, stale) in [
        (
            fixtures::elicitation_request(elicitation.clone()),
            elicitation,
            vec![json!({}), json!({"choice":"invalid"})],
            json!({"choice":"b"}),
            json!({"choice":"a"}),
        ),
        (
            fixtures::codex_question_request(codex.clone()),
            codex,
            vec![
                json!({"answers":{}}),
                json!({"answers":{"other":{"answers":["Top"]}}}),
                json!({"answers":{"placement":{"answers":[" "]}}}),
            ],
            json!({"answers":{"placement":{"answers":["Below the schedule"]}}}),
            json!({"answers":{"placement":{"answers":["Top"]}}}),
        ),
        (
            fixtures::claude_question_request(claude.clone()),
            claude,
            vec![
                json!({}),
                json!({"answers":{"Other question":"main"}}),
                json!({"answers":{"Which branch?":"main"},"questions":[]}),
            ],
            json!({"answers":{"Which branch?":"feature"}}),
            json!({"answers":{"Which branch?":"main"}}),
        ),
    ] {
        let kind = request.kind();
        let (_root, mut controller, _) = fixture()?;
        let mut host = InteractiveHost {
            shared: controller.execution.shared.clone(),
            input_request: None,
        };
        // A display-only prompt: no attempt stands behind it.
        let detail = json!({ "params": params });
        assert!(host
            .poll_native(kind, Some(&request), || Ok(detail))?
            .is_none());
        let snapshot = controller.snapshot()?;
        let id = snapshot.pending.unwrap().id;
        let answer = |content| Action::RespondElicitation {
            session: snapshot.session.clone(),
            revision: snapshot.revision,
            request_id: id,
            decision: ElicitationDecision::Accept,
            content: Some(content),
        };
        for content in invalid {
            assert!(controller.apply(answer(content)).is_err(), "{kind}");
            assert_eq!(controller.snapshot()?.pending.unwrap().id, id);
        }
        // An old approve button cannot silently satisfy a required field.
        assert!(
            controller
                .apply(Action::Respond {
                    session: snapshot.session.clone(),
                    revision: snapshot.revision,
                    request_id: id,
                    accept: true
                })
                .is_err(),
            "{kind}"
        );
        controller.apply(answer(valid.clone()))?;
        assert!(controller.apply(answer(stale)).is_err(), "{kind}");
        assert_eq!(
            host.poll_native(kind, Some(&request), || unreachable!())?,
            Some(ApprovalResponse {
                decision: ApprovalDecision::Approve,
                content: Some(valid),
                answered: None,
            })
        );
        assert!(controller.snapshot()?.pending.is_none());
    }
    Ok(())
}

#[test]
fn an_answer_retired_before_collection_is_reported_and_never_replayed() -> Result<()> {
    let (_root, mut controller, _) = fixture()?;
    let mut host = InteractiveHost {
        shared: controller.execution.shared.clone(),
        input_request: None,
    };
    let request = crate::providers::fixtures::elicitation_request(
        json!({"mode":"form","serverName":"test","requestedSchema":{"type":"object","required":["choice"],"properties":{"choice":{"type":"string","enum":["a","b"]}}}}),
    );
    // This fixture has no persisted attempt. Omit its synthetic attempt id.
    let offer = |host: &mut InteractiveHost| -> Result<()> {
        assert!(host
            .poll_native(request.kind(), Some(&request), || Ok(json!({})))?
            .is_none());
        host.input_request.as_mut().unwrap().approval = Some(request.clone());
        Ok(())
    };
    offer(&mut host)?;
    let snapshot = controller.snapshot()?;
    let id = snapshot.pending.unwrap().id;
    controller.apply(Action::RespondElicitation {
        session: snapshot.session,
        revision: snapshot.revision,
        request_id: id,
        decision: ElicitationDecision::Accept,
        content: Some(json!({"choice":"a"})),
    })?;
    host.native_approval_resolved(request.clone(), true)?;
    assert_eq!(controller.snapshot()?.undelivered_request, Some(id));
    offer(&mut host)?;
    assert_ne!(controller.snapshot()?.pending.unwrap().id, id);
    Ok(())
}

/// An admitted attempt with a saved workflow, before anything runs.
fn admitted() -> Result<crate::supervisor::tests::Project> {
    let p = crate::supervisor::tests::Project::new();
    let flow = json!({
        "task_id":p.task.id, "revision":1, "team":{"id":1,"revision":1},
        "checkpoint":null, "action":{"kind":"ask","question":"Before the stop"},
        "source":{"role":"orchestrator","model":{"provider":"fixture","account":"local",
            "product":"fixture","model":"fixture"}, "effort":"low", "purpose":"work",
            "instructions":"Inspect", "reason":"Fixture"},
        "active":null, "feedback":"", "verification":null
    });
    p.store.db.execute(
        "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
        params![p.task.id, flow.to_string()],
    )?;
    Ok(p)
}

/// A run whose process group stopped without the provider's stop report, so
/// it still owns the workspace, as after Stop or an error mid-turn.
fn stopped_without_report(script: &str) -> Result<crate::supervisor::tests::Project> {
    let mut p = admitted()?;
    let mut running = crate::supervisor::RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        crate::supervisor::tests::command(script),
    )?;
    crate::supervisor::tests::until(|| running.poll(&mut p.store).unwrap().is_some());
    let proof = running.finish(&mut p.store, crate::supervisor::ProviderStop::default())?;
    assert!(proof.owned_processes_stopped && !proof.confirmed());
    Ok(p)
}

#[test]
fn a_stopped_run_with_nothing_left_in_the_workspace_releases_it_without_asking() -> Result<()> {
    let p = stopped_without_report("pass")?;
    let shared: Arc<Shared> = Arc::default();
    shared.lock().cancelling = true;
    assert!(recovery::after_run(
        &p.store.path,
        p.task.id,
        shared.clone()
    )?);
    assert!(shared.lock().pending.is_none());
    assert_eq!(recovery::owner(&p.store, p.task.id)?, None);
    let stop = p
        .store
        .attempt(p.attempt.id)?
        .stop
        .context("the release keeps its evidence")?;
    assert!(stop.confirmed());
    assert!(
        stop.detail
            .contains("had its working directory or an open file under"),
        "{}",
        stop.detail
    );
    Ok(())
}

#[test]
fn a_process_the_run_left_in_the_workspace_is_named_and_keeps_the_workspace() -> Result<()> {
    // The child leaves the run's group, as a daemon or `nohup` would, and stays
    // in the workspace after the group stops.
    let p = stopped_without_report(
        "import subprocess; subprocess.Popen(['/bin/sleep', '30'], start_new_session=True)",
    )?;
    let (path, task_id) = (p.store.path.clone(), p.task.id);
    let shared: Arc<Shared> = Arc::default();
    let worker = {
        let shared = shared.clone();
        std::thread::spawn(move || recovery::after_run(&path, task_id, shared))
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let prompt = loop {
        if let Some(prompt) = shared.lock().pending.as_ref() {
            break (prompt.kind, prompt.detail.clone());
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no question about the process"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(prompt.0, "recovery_cleanup");
    let command = prompt.1["targets"][0]["command"]
        .as_str()
        .context("the process is named")?
        .to_owned();
    assert!(command.contains("sleep (PID "), "{command}");
    let pid: i32 = command
        .rsplit("(PID ")
        .next()
        .and_then(|s| s.strip_suffix(')'))
        .context("the PID is shown")?
        .parse()?;
    let recovered = cleanup::recovered(
        &p.store,
        ProcessOwner {
            attempt_id: p.attempt.id,
        },
    )?;
    assert_eq!(
        recovered["targets"][0]["command"],
        prompt.1["targets"][0]["command"]
    );
    assert_eq!(
        recovered["targets"][0]["working_directory"],
        prompt.1["targets"][0]["working_directory"]
    );
    {
        let mut state = shared.lock();
        state.answer = Some(ApprovalResponse::from(ApprovalDecision::Decline));
        shared.ready.notify_all();
    }
    let released = worker.join().expect("the check does not panic")?;
    // SAFETY: kill takes no pointers; pid is the sleep this test started.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    assert!(!released);
    assert!(recovery::owner(&p.store, p.task.id)?.is_some());
    Ok(())
}

#[test]
fn changed_workspace_requires_explicit_acceptance_and_preserves_queued_input() -> Result<()> {
    let (root, mut controller, _) = fixture()?;
    let id = controller.task_id;
    let workspace = root.path().join("workspace");
    let path = workspace.join("note.txt");
    std::fs::write(&path, "saved")?;
    let progress = crate::Progress {
        completed: vec!["saved work".into()],
        remaining: vec!["next work".into()],
        constraints: vec!["keep files".into()],
    };
    let checkpoint = controller.store.reconcile_workspace(id, progress.clone())?;
    let mut flow = controller.store.workflow(id)?.unwrap();
    flow.action = flow::Action::Complete;
    crate::orchestration::storage::update(&controller.store.db, &mut flow)?;
    crate::store::state(&controller.store.db, id, TaskState::Completed)?;
    controller
        .store
        .send_message(id, "after-edit", "Continue using my edits")?;
    std::fs::write(&path, "external edit")?;
    assert!(controller.store.apply_pending_messages(&mut flow).is_err());
    let conflict = controller.snapshot()?;
    assert_eq!(conflict.workspace_conflict, Some(checkpoint.id));
    assert!(!conflict.can_run && conflict.can_cancel && !conflict.running);
    assert_eq!(controller.store.pending_messages(id)?, 1);
    let runtime = TaskRuntime::try_new(&controller.store.path, controller.config.snapshot())?;
    let status = runtime.overview(None, 10)?.tasks[0].status.clone().unwrap();
    assert_eq!(
        (status.kind, status.reason),
        (
            TaskStatusKind::ResponseNeeded,
            Some(TaskStatusReason::WorkspaceChanged)
        )
    );
    let action = |revision, checkpoint| Action::ReconcileWorkspace {
        session: conflict.session.clone(),
        revision: conflict.revision,
        workflow_revision: revision,
        checkpoint,
    };
    assert!(controller
        .apply(action(conflict.workflow_revision - 1, checkpoint.id))
        .is_err());
    assert!(controller
        .apply(action(conflict.workflow_revision, checkpoint.id + 1))
        .is_err());
    // Even a matching UI decision cannot accept files while another writer owns them.
    controller.store.db.execute(
        "INSERT INTO attempts(id,task_id,data) VALUES(1,?1,'{}')",
        [id],
    )?;
    controller.store.db.execute(
        "INSERT INTO leases VALUES(?1,?2,1)",
        params![workspace.to_str(), id],
    )?;
    assert!(controller
        .apply(action(conflict.workflow_revision, checkpoint.id))
        .is_err());
    controller
        .store
        .db
        .execute("DELETE FROM leases WHERE task_id=?1", [id])?;
    controller
        .store
        .db
        .execute("DELETE FROM attempts WHERE id=1", [])?;
    controller.apply(action(conflict.workflow_revision, checkpoint.id))?;
    let accepted = controller.snapshot()?;
    assert!(accepted.workspace_conflict.is_none() && accepted.can_run && !accepted.running);
    assert_eq!(controller.store.pending_messages(id)?, 1);
    assert_eq!(
        runtime.overview(None, 10)?.tasks[0]
            .status
            .as_ref()
            .unwrap()
            .reason,
        Some(TaskStatusReason::Queued)
    );
    let current = crate::store::latest_checkpoint(&controller.store.db, id)?.unwrap();
    assert_eq!(
        serde_json::to_value(&current.progress)?,
        serde_json::to_value(progress)?
    );
    assert_ne!(current.workspace_revision, checkpoint.workspace_revision);
    assert_eq!(std::fs::read_to_string(&path)?, "external edit");
    assert_eq!(
        controller.store.db.query_row(
            "SELECT count(*) FROM attempts WHERE task_id=?1",
            [id],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    // A later edit must require a new decision, even after accepting this one.
    std::fs::write(&path, "edited again")?;
    let mut flow = controller.store.workflow(id)?.unwrap();
    assert!(controller.store.apply_pending_messages(&mut flow).is_err());
    let again = controller.snapshot()?;
    assert_eq!(again.workspace_conflict, Some(current.id));
    controller.apply(Action::Cancel {
        session: again.session,
        revision: again.revision,
        workflow_revision: Some(again.workflow_revision),
        owner: None,
    })?;
    assert!(controller.snapshot()?.workspace_conflict.is_none());
    assert_eq!(controller.store.pending_messages(id)?, 0);
    assert_eq!(std::fs::read_to_string(&path)?, "edited again");
    Ok(())
}

#[test]
fn a_direct_turn_that_failed_to_start_can_run_again() -> Result<()> {
    let (_root, mut controller, _) = fixture()?;
    let run = |controller: &mut TaskController| -> Result<()> {
        let s = controller.snapshot()?;
        controller.apply(Action::Run {
            session: s.session,
            revision: s.revision,
            workflow_revision: s.workflow_revision,
        })
    };
    let id = controller.task_id;
    // A direct message paused the Lead, then its turn failed before running.
    let mut flow = controller.store.workflow(id)?.unwrap();
    flow.action = flow::Action::Ask {
        question: String::new(),
    };
    crate::orchestration::storage::update(&controller.store.db, &mut flow)?;
    crate::store::state(&controller.store.db, id, TaskState::Waiting)?;
    assert!(
        !controller.snapshot()?.can_run,
        "Without a direct turn, the paused Lead waits for the user"
    );
    assert!(run(&mut controller).is_err());
    flow.direct = Some(crate::orchestration::direct::DirectTurn {
        id: flow.revision,
        call: 1,
        request: flow.source.clone(),
        state: TaskState::Waiting,
    });
    crate::orchestration::storage::update(&controller.store.db, &mut flow)?;
    assert!(controller.snapshot()?.can_run);
    assert_eq!(controller.snapshot()?.retry_direct, Some(1));
    run(&mut controller)?;
    Ok(())
}

#[test]
fn completed_workspace_conflict_disables_role_questions() -> Result<()> {
    let (_root, controller, _) = fixture()?;
    let id = controller.task_id;
    let mut flow = controller.store.workflow(id)?.unwrap();
    flow.action = flow::Action::Complete;
    flow.workspace_conflict = Some(1);
    crate::orchestration::storage::update(&controller.store.db, &mut flow)?;
    crate::store::state(&controller.store.db, id, TaskState::Completed)?;
    assert_eq!(controller.store.outstanding_messages(id)?, 0);
    let snapshot = controller.snapshot()?;
    assert!(snapshot.workspace_conflict.is_some() && snapshot.can_cancel);
    assert!(!snapshot.can_run);
    Ok(())
}

/// The Lead asks; returns the saved workflow.
fn ask(controller: &TaskController, question: &str, options: &[&str]) -> Result<flow::Workflow> {
    let mut flow = controller.store.workflow(controller.task_id)?.unwrap();
    flow.action = flow::Action::Ask {
        question: question.into(),
    };
    flow.question_options = options
        .iter()
        .map(|label| flow::QuestionOption {
            label: (*label).into(),
            description: String::new(),
            recommended: false,
            preview: None,
        })
        .collect();
    crate::orchestration::storage::update(&controller.store.db, &mut flow)?;
    crate::store::state(&controller.store.db, controller.task_id, TaskState::Waiting)?;
    Ok(flow)
}

fn reply(controller: &mut TaskController, id: &str, seen: i64) -> Result<bool> {
    let task = controller.task_id;
    controller
        .store
        .send_message_at(task, id, "Home", Some(seen))
}

#[test]
fn a_reply_answers_its_question_after_an_unrelated_workflow_save() -> Result<()> {
    let (_root, mut controller, _) = fixture()?;
    let mut flow = ask(&controller, "Which page?", &["Home", "About"])?;
    let seen = flow.revision;
    // A role that was still working ends.
    flow.awaiting_roles = !flow.awaiting_roles;
    crate::orchestration::storage::update(&controller.store.db, &mut flow)?;
    reply(&mut controller, "reply", seen)?;
    Ok(())
}

#[test]
fn a_reply_to_a_replaced_or_answered_question_is_stale() -> Result<()> {
    let stale = |result: Result<bool>| {
        let error = result.unwrap_err();
        assert!(error.is::<crate::StaleMessageQuestion>(), "{error:#}");
    };
    let (_root, mut controller, _) = fixture()?;
    let seen = ask(&controller, "Which page?", &["Home", "About"])?.revision;
    // The same words with other choices are another question.
    ask(&controller, "Which page?", &["Home", "Pricing"])?;
    stale(reply(&mut controller, "choices", seen));
    let seen = ask(&controller, "Which color?", &[])?.revision;
    ask(&controller, "Which size?", &[])?;
    stale(reply(&mut controller, "replaced", seen));
    // An answered question leaves nothing to reply to.
    let mut flow = controller.store.workflow(controller.task_id)?.unwrap();
    let seen = flow.revision;
    flow.action = flow::Action::Complete;
    crate::orchestration::storage::update(&controller.store.db, &mut flow)?;
    stale(reply(&mut controller, "answered", seen));
    Ok(())
}
