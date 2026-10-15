//! Recovery is a separate worker: it never drains input or replays workflow steps.
use super::*;

pub(super) fn owner(store: &Store, task_id: i64) -> Result<Option<ProcessOwner>> {
    let mut query = store.db.prepare(
        "SELECT attempt_id,NULL FROM leases WHERE task_id=?1 UNION ALL SELECT NULL,command_id FROM command_leases WHERE task_id=?1",
    )?;
    let mut rows = query.query([task_id])?;
    let owner = rows
        .next()?
        .map(|row| -> rusqlite::Result<ProcessOwner> {
            Ok(match row.get::<_, Option<i64>>(0)? {
                Some(attempt_id) => ProcessOwner::Attempt { attempt_id },
                None => ProcessOwner::Command {
                    command_id: row.get(1)?,
                },
            })
        })
        .transpose()?;
    ensure!(
        rows.next()?.is_none(),
        "작업 공간의 실행 소유자가 여러 개입니다"
    );
    Ok(owner)
}

fn check(store: &Store, task_id: i64, revision: i64, expected: ProcessOwner) -> Result<()> {
    ensure!(
        owner(store, task_id)? == Some(expected),
        "종료 확인 대상이 바뀌었습니다"
    );
    ensure!(
        store
            .workflow(task_id)?
            .context("작업 실행 정보를 찾을 수 없습니다")?
            .revision
            == revision,
        "작업 실행 정보가 바뀌었습니다. 다시 불러오세요"
    );
    Ok(())
}

fn reconcile(store: &mut Store, target: ProcessOwner, confirmed: bool) -> Result<StopEvidence> {
    let detail = if confirmed {
        "사용자가 이 실행의 제공사 작업·대기열과 외부·분리 작업의 파일 쓰기가 모두 종료됐음을 확인했습니다"
    } else {
        "소유한 로컬 프로세스를 정리했습니다. 제공사 작업·대기열과 외부·분리 작업의 종료 확인이 필요합니다"
    }.to_owned();
    match target {
        ProcessOwner::Attempt { attempt_id } => supervisor::recover(
            store,
            attempt_id,
            supervisor::ProviderStop {
                attempt_id: Some(attempt_id),
                provider_finished: confirmed,
                external_writers_stopped: confirmed,
                detail,
            },
        ),
        ProcessOwner::Command { command_id } => commands::recover(
            store,
            command_id,
            CommandStop {
                command_id: Some(command_id),
                external_writers_stopped: confirmed,
                detail,
            },
        )?
        .stop
        .context("명령 종료 근거를 찾을 수 없습니다"),
    }
}

impl TaskController {
    pub(super) fn start_recovery(
        &mut self,
        revision: u64,
        workflow_revision: i64,
        target: ProcessOwner,
    ) -> Result<()> {
        let mut state = self.execution.shared.state.lock().unwrap();
        ensure!(!state.closed, "앱 실행기를 종료했습니다");
        ensure!(
            state.revision == revision,
            "작업 상태가 바뀌었습니다. 다시 불러오세요"
        );
        ensure!(!state.running, "이미 실행 중입니다");
        check(&self.store, self.task_id, workflow_revision, target)?;
        if let Some(worker) = self.execution.worker.lock().unwrap().take() {
            let _ = worker.join();
        }
        state.running = true;
        state.recovering = true;
        state.cancelling = false;
        state.pending = None;
        state.answer = None;
        state.status = None;
        state.changed();
        let (path, task_id, shared) = (
            self.store.path.clone(),
            self.task_id,
            self.execution.shared.clone(),
        );
        let worker = thread::Builder::new().name("sitta-recovery".into()).spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                recover(&path, task_id, workflow_revision, target, shared.clone())
            }));
            let status = match result {
                Ok(Ok(true)) => "종료를 확인했습니다. 후속 메시지를 보내거나 저장된 메시지를 실행해 재개하세요".into(),
                Ok(Ok(false)) => "종료 확인을 마치지 못했습니다. 작업 공간 잠금을 유지합니다".into(),
                Ok(Err(error)) => format!("종료 확인을 멈췄습니다: {error:#}"),
                Err(_) => "종료 확인 실행기가 중단되었습니다. 종료 상태를 다시 확인하세요".into(),
            };
            let mut state = shared.state.lock().unwrap();
            state.running = false;
            state.recovering = false;
            state.cancelling = false;
            state.pending = None;
            state.answer = None;
            state.status = Some(status);
            state.changed();
            shared.ready.notify_all();
        });
        match worker {
            Ok(worker) => *self.execution.worker.lock().unwrap() = Some(worker),
            Err(error) => {
                state.running = false;
                state.recovering = false;
                state.status = Some(error.to_string());
                state.changed();
                return Err(error.into());
            }
        }
        Ok(())
    }
}

fn recover(
    path: &Path,
    task_id: i64,
    revision: i64,
    target: ProcessOwner,
    shared: Arc<Shared>,
) -> Result<bool> {
    let mut store = Store::open(path)?;
    check(&store, task_id, revision, target)?;
    // The persistent supervisor claim rejects another live owner before cleanup.
    // Positive evidence that exec never happened can release without a receipt.
    let proof = reconcile(&mut store, target, false)?;
    if proof.confirmed() {
        return Ok(true);
    }
    ensure!(
        proof.owned_processes_stopped,
        "소유한 프로세스의 종료를 확인하지 못했습니다"
    );
    check(&store, task_id, revision, target)?;
    let execution = match target {
        ProcessOwner::Attempt { attempt_id } => {
            let attempt = store.attempt(attempt_id)?;
            json!({"provider": attempt.assignment.model.provider, "model": attempt.assignment.model.model, "role": attempt.assignment.role, "started_ms": attempt.started_ms, "outcome": attempt.outcome, "stop": attempt.stop})
        }
        ProcessOwner::Command { command_id } => {
            let command = store.command(command_id)?;
            json!({"request": command.request, "working_directory": command.working_directory, "started_ms": command.started_ms, "outcome": command.outcome, "stop": command.stop})
        }
    };
    let host = InteractiveHost {
        shared: shared.clone(),
        policy_revision: String::new(),
        delegated_tools: false,
        input_request: None,
    };
    let mut detail = cleanup::recovered(&store, target)?;
    detail.as_object_mut().unwrap().extend(json!({"owner": target, "workspace": store.task(task_id)?.workspace, "execution": execution}).as_object().unwrap().clone());
    if !host.ask("recovery_cleanup", detail)? {
        return Ok(false);
    }
    // Serialize accepting the receipt with Cancel/close, then verify the same
    // durable owner and acquire fresh physical evidence before releasing it.
    let state = shared.state.lock().unwrap();
    if state.closed || state.cancelling {
        return Ok(false);
    }
    check(&store, task_id, revision, target)?;
    let proof = reconcile(&mut store, target, true)?;
    ensure!(proof.confirmed(), "파일 쓰기 종료를 확인하지 못했습니다");
    Ok(true)
}
