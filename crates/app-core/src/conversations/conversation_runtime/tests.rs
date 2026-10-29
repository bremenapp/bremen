use super::*;
use crate::test_support::Project;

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
