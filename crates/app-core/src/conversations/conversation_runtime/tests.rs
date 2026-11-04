use super::*;
use crate::test_support::Project;

thread_local! {
    static AFTER_ATTEMPT_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn after_attempt_read() {
    if let Some(hook) = AFTER_ATTEMPT_READ.with_borrow_mut(Option::take) {
        hook();
    }
}

struct ReadHook;
impl ReadHook {
    fn install(hook: impl FnOnce() + 'static) -> Self {
        AFTER_ATTEMPT_READ.with_borrow_mut(|slot| {
            assert!(slot.is_none());
            *slot = Some(Box::new(hook));
        });
        Self
    }
}
impl Drop for ReadHook {
    fn drop(&mut self) {
        AFTER_ATTEMPT_READ.with_borrow_mut(|slot| *slot = None);
    }
}

#[test]
fn execution_never_combines_finished_memory_with_an_older_cleanup_receipt() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) =
        crate::conversations::tests::setup(&mut project, crate::test_support::Provider::Codex)?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings.clone())?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "Complete this turn", None)?;
    let mut session =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    let state = Arc::new(Mutex::new(WorkerState {
        started: true,
        ..WorkerState::default()
    }));
    let (answers, _) = mpsc::sync_channel(1);
    let mut runtime = ConversationRuntime::new();
    runtime.workers.insert(
        conversation.id,
        Worker {
            settings,
            stop: Arc::new(AtomicBool::new(false)),
            state: state.clone(),
            answers,
            handle: None,
            retained: None,
            signal: project.store.change_signal(),
            wake: Arc::new(Condvar::new()),
        },
    );
    let finishing = state.clone();
    let _hook = ReadHook::install(move || {
        crate::conversations::tests::complete(&mut session).unwrap();
        // A snapshot may keep completion publication waiting until its read
        // ends; otherwise publish it between the durable and in-memory reads.
        if let Ok(mut state) = finishing.try_lock() {
            state.finished = true;
        }
    });
    let snapshot = runtime.execution(&project.store, conversation.id)?;
    assert!(
        snapshot.active
            || snapshot
                .attempt
                .as_ref()
                .and_then(|a| a.stop.as_ref())
                .is_some_and(StopEvidence::confirmed),
        "{snapshot:?}"
    );
    state.lock().unwrap().finished = true;
    let finished = runtime.execution(&project.store, conversation.id)?;
    assert!(!finished.active);
    assert!(finished.attempt.unwrap().stop.unwrap().confirmed());
    runtime.shutdown()?;
    Ok(())
}

#[test]
fn recovery_collects_the_owner_after_finished_is_published() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) =
        crate::conversations::tests::setup(&mut project, crate::test_support::Provider::Codex)?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings.clone())?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "Complete this turn", None)?;
    let mut session =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    let run_id = session.run().attempt_id;
    project.store.db.execute_batch("CREATE TRIGGER fail_cursor BEFORE UPDATE ON conversation_runs BEGIN SELECT RAISE(FAIL,'fixture final cursor failed'); END;")?;
    assert!(crate::conversations::tests::complete(&mut session).is_err());
    let state = Arc::new(Mutex::new(WorkerState {
        finished: true,
        cleanup_required: true,
        ..WorkerState::default()
    }));
    let (release, waiting) = mpsc::channel();
    let handle = thread::spawn(move || {
        waiting.recv().unwrap();
        Some(session)
    });
    let (answers, _) = mpsc::sync_channel(1);
    let mut runtime = ConversationRuntime::new();
    runtime.workers.insert(
        conversation.id,
        Worker {
            settings,
            stop: Arc::new(AtomicBool::new(false)),
            state,
            answers,
            handle: Some(handle),
            retained: None,
            signal: project.store.change_signal(),
            wake: Arc::new(Condvar::new()),
        },
    );
    let store = Store::open(&project.db)?;
    let id = conversation.id;
    let (entered, started) = mpsc::channel();
    let (returned, result) = mpsc::channel();
    let recovering = thread::spawn(move || {
        entered.send(()).unwrap();
        let recovered = runtime.recover(store, id, run_id);
        returned.send(()).unwrap();
        (runtime, recovered)
    });
    started.recv()?;
    let returned_before_owner = result.recv_timeout(Duration::from_millis(100)).is_ok();
    release.send(())?;
    let (mut runtime, recovered) = recovering.join().unwrap();
    recovered?;
    runtime.workers.get_mut(&id).unwrap().join();
    let retained = runtime.workers.get(&id).unwrap().retained.is_some();
    project.store.db.execute_batch("DROP TRIGGER fail_cursor")?;
    runtime.shutdown()?;
    assert!(
        !returned_before_owner,
        "Recovery must collect the returning owner"
    );
    assert!(
        retained,
        "Failed final writes must retain the original session"
    );
    Ok(())
}

#[test]
fn a_panicked_worker_keeps_cleanup_ownership_without_poisoning_the_runtime() -> Result<()> {
    let project = Project::try_new()?;
    let state = Arc::new(Mutex::new(WorkerState::default()));
    let panicking_state = state.clone();
    let handle = thread::spawn(move || {
        let _state = panicking_state.lock().unwrap();
        panic!("fixture control-state panic");
    });
    let (answers, _) = mpsc::sync_channel(1);
    let mut worker = Worker {
        settings: ConversationSettings {
            model: crate::ModelId {
                provider: "openai".into(),
                product: "codex".into(),
                account: "fixture".into(),
                model: "fixture".into(),
            },
            billing: crate::Billing::Subscription,
            selection: crate::ExecutionSelection {
                preferences: Default::default(),
                effort: crate::Effort::ModelDefined,
                reason: "Fixture".into(),
            },
            instructions: String::new(),
            writes_workspace: false,
        },
        stop: Arc::new(AtomicBool::new(false)),
        state,
        answers,
        handle: Some(handle),
        retained: None,
        signal: project.store.change_signal(),
        wake: Arc::new(Condvar::new()),
    };
    worker.join();
    assert!(worker.active());
    assert!(worker.state.lock().unwrap().cleanup_required);
    assert!(worker
        .state
        .lock()
        .unwrap()
        .error
        .as_ref()
        .unwrap()
        .contains("unexpectedly"));
    let mut runtime = ConversationRuntime::new();
    runtime.workers.insert(1, worker);
    runtime.refresh();
    assert_eq!(runtime.active_count(), 1);
    assert!(runtime
        .ensure_account_idle("openai", Some("fixture"))
        .is_err());
    assert!(runtime.ensure_account_idle("anthropic", None).is_ok());
    assert!(runtime.shutdown().is_err());
    Ok(())
}

#[test]
fn pending_approvals_only_reads_live_requests_still_waiting_for_the_user() -> Result<()> {
    let project = Project::try_new()?;
    let mut runtime = ConversationRuntime::new();
    let state = Arc::new(Mutex::new(WorkerState {
        started: true,
        approval: Some(ConversationPermission {
            receipt: "receipt".into(),
            run_id: 42,
            kind: "codex_approval",
            detail: json!({"method":"test"}),
            answering: false,
        }),
        ..WorkerState::default()
    }));
    let stop = Arc::new(AtomicBool::new(false));
    let (answers, _) = mpsc::sync_channel(1);
    runtime.workers.insert(
        7,
        Worker {
            settings: ConversationSettings {
                model: crate::ModelId {
                    provider: "openai".into(),
                    product: "codex".into(),
                    account: "fixture".into(),
                    model: "fixture".into(),
                },
                billing: crate::Billing::Subscription,
                selection: crate::ExecutionSelection {
                    preferences: Default::default(),
                    effort: crate::Effort::ModelDefined,
                    reason: "Fixture".into(),
                },
                instructions: String::new(),
                writes_workspace: false,
            },
            stop: stop.clone(),
            state: state.clone(),
            answers,
            handle: None,
            retained: None,
            signal: project.store.change_signal(),
            wake: Arc::new(Condvar::new()),
        },
    );
    let pending = runtime.pending_approvals()?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].0, 7);
    assert_eq!(pending[0].1.receipt, "receipt");
    state.lock().unwrap().approval.as_mut().unwrap().answering = true;
    assert!(runtime.pending_approvals()?.is_empty());
    state.lock().unwrap().approval.as_mut().unwrap().answering = false;
    stop.store(true, Ordering::Release);
    assert!(runtime.pending_approvals()?.is_empty());
    stop.store(false, Ordering::Release);
    state.lock().unwrap().finished = true;
    assert!(runtime.pending_approvals()?.is_empty());
    assert!(project.store.conversations()?.is_empty());
    runtime.shutdown()?;
    Ok(())
}
