use super::*;
use tempfile::TempDir;

struct CompletedCheck {
    _root: TempDir,
    store: Store,
    flow: Workflow,
    command: i64,
}
impl CompletedCheck {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let task = store.create_task("verify current files", &workspace)?;
        let request = ModelRequest {
            role: "orchestrator".into(),
            function: None,
            fallback: None,
            alternatives: vec![],
            model: ModelId {
                provider: "fixture".into(),
                account: "local".into(),
                product: "fixture".into(),
                model: "fixture-model".into(),
            },
            effort: Effort::ModelDefined,
            purpose: Purpose::Review,
            instructions: "inspect then verify current files".into(),
            reason: "storage fixture".into(),
        };
        let mut flow = store.start_workflow(task.id, request.clone())?;
        let command = CommandRequest {
            program: "/usr/bin/true".into(),
            args: vec![],
            directory: ".".into(),
        };
        flow.action = Action::Check {
            commands: vec![command.clone()],
            on_failure: request,
        };
        store.claim_workflow(&mut flow)?;
        let mut running = RunningCommand::start_in_workflow(
            &mut store,
            task.id,
            command,
            &CommandPermission {
                policy_revision: "fixture".into(),
                allowed: true,
                reason: "fixed true executable".into(),
            },
            Some(WorkflowBoundary {
                checkpoint: flow.checkpoint,
                revision: flow.revision,
            }),
        )?;
        let command = running.id();
        flow.active = Some(ActiveStep::Command(command));
        store.save_workflow(&mut flow)?;
        while !running.poll(&mut store, POLL)? {}
        let run = running.finish(
            &mut store,
            CommandStop {
                command_id: Some(command),
                external_writers_stopped: true,
                detail: "true creates no detached work".into(),
            },
        )?;
        ensure!(
            run.outcome == Some(Outcome::Succeeded),
            "fixture check failed"
        );
        Ok(Self {
            _root: root,
            store,
            flow,
            command,
        })
    }
    fn verification_count(&self) -> Result<i64> {
        Ok(self.store.db.query_row(
            "SELECT count(*) FROM verifications WHERE task_id=?1",
            [self.flow.task_id],
            |r| r.get(0),
        )?)
    }
}

#[test]
fn a_replanned_workflow_cannot_be_completed_by_previous_checks() -> Result<()> {
    let mut fixture = CompletedCheck::new()?;
    let id = fixture.flow.task_id;
    // Stop at the exact public race boundary: the command released its lease,
    // but its originating workflow has not yet committed completion.
    let mut other = Store::open(&fixture.store.path)?;
    let mut next = fixture.flow.source.clone();
    next.purpose = Purpose::Work;
    next.instructions = "implement the newly requested change".into();
    other.replan_workflow(id, next, "user changed the plan after the check")?;
    let replanned = other.workflow(id)?.unwrap();
    assert_eq!(replanned.checkpoint, fixture.flow.checkpoint);
    assert!(replanned.revision > fixture.flow.revision);
    assert!(fixture
        .store
        .complete_workflow(
            &mut fixture.flow,
            storage::Evidence::Commands(&[fixture.command])
        )
        .is_err());
    assert_eq!(fixture.store.task(id)?.state, TaskState::Waiting);
    assert_eq!(fixture.verification_count()?, 0);
    assert_eq!(
        fixture.store.workflow(id)?.unwrap().revision,
        replanned.revision
    );
    assert!(!fixture
        .store
        .events(id)?
        .iter()
        .any(|e| e.kind == "completed"));
    Ok(())
}

#[test]
fn workflow_save_failure_rolls_back_completion_and_verification() -> Result<()> {
    let mut fixture = CompletedCheck::new()?;
    let id = fixture.flow.task_id;
    let revision = fixture.flow.revision;
    fixture.store.db.execute_batch("CREATE TRIGGER reject_completion BEFORE UPDATE ON orchestrations WHEN json_extract(NEW.data,'$.verification') IS NOT NULL BEGIN SELECT RAISE(FAIL,'injected workflow save failure'); END;")?;
    assert!(fixture
        .store
        .complete_workflow(
            &mut fixture.flow,
            storage::Evidence::Commands(&[fixture.command])
        )
        .is_err());
    assert_eq!(fixture.store.task(id)?.state, TaskState::Waiting);
    assert_eq!(fixture.flow.revision, revision);
    assert_eq!(fixture.store.workflow(id)?.unwrap().revision, revision);
    assert_eq!(fixture.verification_count()?, 0);
    assert!(!fixture
        .store
        .events(id)?
        .iter()
        .any(|e| e.kind == "completed"));
    fixture
        .store
        .db
        .execute_batch("DROP TRIGGER reject_completion")?;
    fixture.store.complete_workflow(
        &mut fixture.flow,
        storage::Evidence::Commands(&[fixture.command]),
    )?;
    assert_eq!(fixture.store.task(id)?.state, TaskState::Completed);
    assert_eq!(fixture.verification_count()?, 1);
    let saved = fixture.store.workflow(id)?.unwrap();
    assert!(saved.active.is_none());
    assert_eq!(saved.verification, fixture.flow.verification);
    assert!(saved.verification.is_some());
    Ok(())
}

#[test]
fn idle_cancellation_is_atomic_and_cannot_overwrite_another_dispatch() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .replan_workflow(id, f.flow.source.clone(), "new proposal")?;
    let mut idle = f.store.workflow(id)?.unwrap();
    let revision = idle.revision;
    f.store.db.execute_batch("CREATE TRIGGER reject_cancel BEFORE UPDATE ON tasks WHEN NEW.state='\"Interrupted\"' BEGIN SELECT RAISE(FAIL,'injected cancellation save failure'); END;")?;
    assert!(f.store.cancel_workflow(&mut idle).is_err());
    assert_eq!(idle.revision, revision);
    assert_eq!(f.store.workflow(id)?.unwrap().revision, revision);
    assert_eq!(f.store.task(id)?.state, TaskState::Waiting);
    assert!(!f
        .store
        .events(id)?
        .iter()
        .any(|e| e.kind == "user_cancelled"));
    f.store.db.execute_batch("DROP TRIGGER reject_cancel")?;
    let mut other = Store::open(&f.store.path)?;
    let mut dispatched = other.workflow(id)?.unwrap();
    other.claim_workflow(&mut dispatched)?;
    assert!(f.store.cancel_workflow(&mut idle).is_err());
    assert_eq!(f.store.task(id)?.state, TaskState::Waiting);
    assert_eq!(f.store.workflow(id)?.unwrap().revision, dispatched.revision);
    Ok(())
}
