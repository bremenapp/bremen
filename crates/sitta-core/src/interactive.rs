//! Application-owned execution with detachable task views. Only an explicit
//! client action starts a worker; pending permissions are never replayed.
mod cleanup;
mod overview;
mod recovery;
mod runtime;
pub use overview::{TaskListItem, TaskOverview, TaskStatus, TaskStatusKind, TaskStatusReason};
#[cfg(test)]
mod tests;
pub use runtime::TaskRuntime;

use crate::{
    orchestration as flow,
    providers::{ApprovalDecision, NativeApproval},
    *,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{Arc, Condvar, Mutex, RwLock},
    thread::{self, JoinHandle},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeConfig {
    pub clients: Vec<flow::Client>,
    pub policy: Policy,
}

struct RuntimeSettings {
    clients: Vec<flow::Client>,
    policy: Arc<RwLock<Policy>>,
}
impl RuntimeSettings {
    fn new(config: RuntimeConfig) -> Self {
        Self {
            clients: config.clients,
            policy: Arc::new(RwLock::new(config.policy)),
        }
    }
    fn snapshot(&self) -> RuntimeConfig {
        RuntimeConfig {
            clients: self.clients.clone(),
            policy: self.policy.read().unwrap().clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Prompt {
    pub id: u64,
    pub kind: &'static str,
    pub detail: Value,
}
impl Prompt {
    fn survives_cancel(&self) -> bool {
        // Local commands have already stopped before this prompt. A native
        // session is still owned and must be allowed to abort on cancellation.
        self.kind == "command_cleanup"
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub session: String,
    pub revision: u64,
    pub workflow_revision: i64,
    pub running: bool,
    pub cancelling: bool,
    pub recovering: bool,
    pub recovery: Option<ProcessOwner>,
    pub recovery_detail: Option<Value>,
    pub pending: Option<Prompt>,
    pub status: Option<String>,
    pub can_run: bool,
    pub can_cancel: bool,
    pub question: Option<String>,
    pub next_instruction: Option<String>,
    /// Structured quota details from the same read transaction as the revisions.
    pub limit_question: Option<crate::LimitQuestion>,
    pub task_plan: Option<crate::TaskPlanState>,
    pub native_plan: Option<crate::NativePlan>,
    pub pending_messages: usize,
    pub publication: Option<GitPublication>,
    pub pull_request: Option<PullRequestObservation>,
    /// While set, the worker waits for this reported quota reset (ms) and then
    /// retries in this app session. Closing the app abandons the wait.
    pub waiting_until: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Message {
        session: String,
        message_id: String,
        text: String,
        #[serde(default)]
        reply_to: Option<i64>,
    },
    Run {
        session: String,
        revision: u64,
        workflow_revision: i64,
    },
    Answer {
        session: String,
        revision: u64,
        workflow_revision: i64,
        answer: String,
    },
    AnswerLimit {
        session: String,
        revision: u64,
        workflow_revision: i64,
        choice: crate::LimitChoice,
    },
    Recover {
        session: String,
        revision: u64,
        workflow_revision: i64,
        owner: ProcessOwner,
    },
    Cancel {
        session: String,
        revision: u64,
    },
    Respond {
        session: String,
        revision: u64,
        request_id: u64,
        accept: bool,
    },
}
impl Action {
    fn session(&self) -> &str {
        match self {
            Self::Message { session, .. }
            | Self::Run { session, .. }
            | Self::Answer { session, .. }
            | Self::AnswerLimit { session, .. }
            | Self::Recover { session, .. }
            | Self::Cancel { session, .. }
            | Self::Respond { session, .. } => session,
        }
    }
    fn revision(&self) -> Option<u64> {
        match self {
            Self::Message { .. } => None,
            Self::Run { revision, .. }
            | Self::Answer { revision, .. }
            | Self::AnswerLimit { revision, .. }
            | Self::Recover { revision, .. }
            | Self::Cancel { revision, .. }
            | Self::Respond { revision, .. } => Some(*revision),
        }
    }
}

#[derive(Default)]
struct State {
    changes: Option<Arc<crate::changes::Signal>>,
    changed_ms: Option<i64>,
    result_reason: Option<TaskStatusReason>,
    revision: u64,
    running: bool,
    cancelling: bool,
    recovering: bool,
    closed: bool,
    next_request: u64,
    pending: Option<Prompt>,
    answer: Option<bool>,
    status: Option<String>,
    waiting_until: Option<i64>,
    reset_ms: Option<i64>,
}
impl State {
    fn changed(&mut self) {
        self.revision += 1;
        self.changed_ms = crate::store::now().ok();
        if let Some(changes) = &self.changes {
            changes.notify();
        }
    }
}
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    ready: Condvar,
}

#[derive(Default)]
struct Execution {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

/// A view of a task owned by its application runtime.
pub struct TaskController {
    store: Store,
    session: String,
    task_id: i64,
    config: Arc<RuntimeSettings>,
    execution: Arc<Execution>,
    // Compatibility constructor: this view also owns its application lifetime.
    _owned_runtime: Option<TaskRuntime>,
}
impl TaskController {
    /// Open a standalone task. Dropping it shuts down its private runtime.
    /// Applications with replaceable views should use `TaskRuntime::open_task`.
    pub fn new(path: &Path, task_id: i64, config: RuntimeConfig) -> Result<Self> {
        let mut runtime = TaskRuntime::new(path, config)?;
        let mut controller = runtime.open_task(task_id)?;
        controller._owned_runtime = Some(runtime);
        Ok(controller)
    }
    /// Immutable identity of this view, separate from mutable execution state.
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn snapshot(&self) -> Result<Snapshot> {
        let store = &self.store;
        let state = self.execution.shared.state.lock().unwrap();
        // Every Store read below uses this connection. Keep one committed DB
        // version while other connections update task, workflow and message rows.
        // Runtime state is separately guarded; actions still revalidate on receipt.
        let _read = store.db.unchecked_transaction()?;
        let task = store.task(self.task_id)?;
        #[cfg(test)]
        tests::after_task_read();
        let pending_messages = store.pending_messages(self.task_id)?;
        let outstanding_messages = store.outstanding_messages(self.task_id)?;
        let flow = store
            .workflow(self.task_id)?
            .context("작업 실행 정보를 찾을 수 없습니다")?;
        let owner = recovery::owner(store, self.task_id)?;
        let publishing = task.state == TaskState::Completed
            && matches!(flow.action, flow::Action::Publish { .. });
        let idle = !state.closed
            && owner.is_none()
            && !state.running
            && flow.active.is_none()
            && !flow.decision_repair.as_ref().is_some_and(|r| r.repeated)
            && matches!(task.state, TaskState::Ready | TaskState::Waiting);
        let limit = store.limit_question(self.task_id)?;
        let question = if idle && limit.is_none() {
            match &flow.action {
                flow::Action::Ask { question } => Some(
                    flow.conversation_question
                        .clone()
                        .unwrap_or_else(|| question.clone()),
                ),
                _ => None,
            }
        } else {
            None
        };
        let next_instruction = if task.state == TaskState::Completed
            && matches!(
                flow.action,
                flow::Action::Complete { .. } | flow::Action::Reply
            )
            && !state.closed
            && !state.running
            && !state.cancelling
            && !state.recovering
            && state.pending.is_none()
            && state.waiting_until.is_none()
            && owner.is_none()
            && flow.active.is_none()
            && flow.pending_conversation.is_none()
            && flow.decision_repair.is_none()
            && limit.is_none()
            && outstanding_messages == 0
        {
            flow::normalize_next_instruction(flow.next_instruction.as_deref())
        } else {
            None
        };
        Ok(Snapshot {
            next_instruction,
            session: self.session.clone(),
            revision: state.revision,
            workflow_revision: flow.revision,
            running: state.running,
            cancelling: state.cancelling,
            recovering: state.recovering,
            waiting_until: state.waiting_until,
            recovery: if state.running { None } else { owner },
            recovery_detail: if state.running {
                None
            } else {
                owner
                    .map(|owner| cleanup::recovered(store, owner))
                    .transpose()?
            },
            pending: state.pending.clone(),
            status: if state.closed {
                Some("앱 실행기를 종료했습니다".into())
            } else if state.cancelling && !state.running {
                Some(
                    if task.state == TaskState::Completed && publishing {
                        "PR 게시를 취소했습니다"
                    } else if task.state == TaskState::Interrupted {
                        "작업 실행을 취소했습니다"
                    } else {
                        "취소를 저장했습니다. 파일 쓰기 종료 확인이 필요합니다"
                    }
                    .into(),
                )
            } else {
                state
                    .status
                    .clone()
                    .or_else(|| {
                        if !matches!(task.state, TaskState::Ready | TaskState::Waiting | TaskState::Running) {
                            return None;
                        }
                        let repair = flow.decision_repair.as_ref()?;
                        Some(if state.running && !repair.repeated {
                            format!("모델 응답을 보완하고 있습니다: {}", repair.reason)
                        } else if flow.active.is_some() && !repair.repeated {
                            "응답 보완 실행이 중단되었습니다. 진행 기록의 오류를 확인하고 후속 메시지로 재개하세요".into()
                        } else {
                            repair.status()
                        })
                    })
                    .or_else(|| match task.state {
                        TaskState::Blocked => Some("파일 쓰기 종료 확인이 필요합니다".into()),
                        TaskState::Interrupted => Some(
                            "작업이 중단되었습니다. 후속 메시지를 보내 재개할 수 있습니다".into(),
                        ),
                        TaskState::Completed => Some("작업을 완료했습니다".into()),
                        _ => None,
                    })
            },
            can_run: !state.closed
                && !state.running
                && owner.is_none()
                && limit.is_none()
                && (pending_messages != 0 || publishing || (idle && question.is_none())),
            can_cancel: !state.closed
                && (state.running
                    || outstanding_messages != 0
                    || limit.is_some()
                    || (flow.decision_repair.is_some()
                        && matches!(task.state, TaskState::Ready | TaskState::Waiting))),
            question,
            limit_question: limit,
            task_plan: store.task_plan(self.task_id)?,
            native_plan: if state.running && !state.recovering {
                crate::task_plan::native_plan(&store.db, &flow)?
            } else {
                None
            },
            pending_messages,
            pull_request: flow.pull_request.clone(),
            publication: flow
                .publication
                .map(|id| store.publication(id))
                .transpose()?,
        })
    }
    pub fn apply(&mut self, action: Action) -> Result<()> {
        ensure!(
            action.session() == self.session,
            "이전 실행기의 요청입니다. 화면을 새로고침하세요"
        );
        if let Action::Recover {
            revision,
            workflow_revision,
            owner,
            ..
        } = action
        {
            return self.start_recovery(revision, workflow_revision, owner);
        }
        let store = &mut self.store;
        let mut state = self.execution.shared.state.lock().unwrap();
        ensure!(!state.closed, "앱 실행기를 종료했습니다");
        let is_message = matches!(&action, Action::Message { .. });
        ensure!(
            action
                .revision()
                .is_none_or(|revision| state.revision == revision),
            "작업 상태가 바뀌었습니다. 갱신된 화면에서 다시 선택하세요"
        );
        if let Action::Message {
            message_id,
            text,
            reply_to,
            ..
        } = &action
        {
            if !store.send_message_at(self.task_id, message_id, text, *reply_to)? {
                return Ok(());
            }
            state.changed();
            // A worker waiting for a quota reset applies new input right away.
            self.execution.shared.ready.notify_all();
            if state.running || recovery::owner(store, self.task_id)?.is_some() {
                return Ok(());
            }
        }
        match action {
            Action::Cancel { .. } => {
                let pending_repair = !state.running
                    && store
                        .workflow(self.task_id)?
                        .is_some_and(|f| f.decision_repair.is_some())
                    && matches!(
                        store.task(self.task_id)?.state,
                        TaskState::Ready | TaskState::Waiting
                    );
                ensure!(
                    (state.running && !state.cancelling)
                        || (!state.running && store.outstanding_messages(self.task_id)? != 0)
                        || pending_repair
                        || store.limit_question(self.task_id)?.is_some(),
                    "취소할 실행이나 메시지가 없습니다"
                );
                // Commit before acknowledging the click or waking the worker.
                if !state.recovering {
                    store.cancel_task(self.task_id)?;
                }
                state.cancelling = true;
                if state.pending.as_ref().is_some_and(|p| !p.survives_cancel()) {
                    state.pending = None;
                    state.answer = Some(false);
                }
                state.changed();
                self.execution.shared.ready.notify_all();
                return Ok(());
            }
            Action::Respond {
                request_id, accept, ..
            } => {
                let prompt = state.pending.as_ref().context("이미 처리된 요청입니다")?;
                ensure!(
                    prompt.id == request_id && state.answer.is_none(),
                    "이미 처리됐거나 다른 실행의 요청입니다"
                );
                ensure!(
                    !state.cancelling || prompt.survives_cancel(),
                    "취소한 실행은 승인할 수 없습니다"
                );
                state.pending = None;
                state.answer = Some(accept);
                state.changed();
                self.execution.shared.ready.notify_all();
                return Ok(());
            }
            _ => {}
        }
        if state.running && state.waiting_until.is_some() {
            if let Action::AnswerLimit {
                workflow_revision,
                choice,
                ..
            } = action
            {
                // Reuse the waiting worker. The durable answer is committed
                // before it wakes, and core admission still checks every retry.
                store.answer_limit(self.task_id, workflow_revision, choice)?;
                state.changed();
                self.execution.shared.ready.notify_all();
                return Ok(());
            }
        }
        ensure!(!state.running, "이미 실행 중입니다");
        ensure!(
            recovery::owner(store, self.task_id)?.is_none(),
            "실행 전에 중단된 작업의 종료 확인이 필요합니다"
        );
        let mut saved = store
            .workflow(self.task_id)?
            .context("작업 실행 정보를 찾을 수 없습니다")?;
        match action {
            Action::Message { .. } => {}
            Action::Run {
                workflow_revision, ..
            } => ensure!(
                saved.revision == workflow_revision
                    && store.limit_question(self.task_id)?.is_none(),
                "실행할 내용이 바뀌었습니다. 다시 불러오세요"
            ),
            Action::Answer {
                workflow_revision,
                answer,
                ..
            } => {
                store.answer_workflow_at(self.task_id, Some(workflow_revision), &answer)?;
                saved = store.workflow(self.task_id)?.unwrap();
            }
            Action::AnswerLimit {
                workflow_revision,
                choice,
                ..
            } => {
                store.answer_limit(self.task_id, workflow_revision, choice)?;
                saved = store.workflow(self.task_id)?.unwrap();
            }
            _ => unreachable!(),
        }
        if store.task(self.task_id)?.state == TaskState::Interrupted
            && store.pending_messages(self.task_id)? == 0
        {
            state.status = Some("작업을 멈췄습니다".into());
            state.changed();
            return Ok(());
        }
        ensure!(
            is_message
                || store.pending_messages(self.task_id)? != 0
                || (saved.active.is_none()
                    && !matches!(saved.action, flow::Action::Ask { .. })
                    && matches!(
                        store.task(self.task_id)?.state,
                        TaskState::Ready | TaskState::Waiting
                    ))
                || (store.task(self.task_id)?.state == TaskState::Completed
                    && matches!(saved.action, flow::Action::Publish { .. })),
            "실행 전에 중단된 작업의 종료 확인과 재개가 필요합니다"
        );
        if let Some(worker) = self.execution.worker.lock().unwrap().take() {
            let _ = worker.join();
        }
        state.running = true;
        state.cancelling = false;
        state.status = None;
        state.result_reason = None;
        state.answer = None;
        state.changed();
        let (path, task_id, config, shared, mut revision) = (
            self.store.path.clone(),
            self.task_id,
            self.config.clone(),
            self.execution.shared.clone(),
            saved.revision,
        );
        let worker = thread::Builder::new()
            .name("sitta-task".into())
            .spawn(move || loop {
                let waiting_policy = config.policy.read().unwrap().clone();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run(&path, task_id, &config, shared.clone(), revision)
                }));
                if let Ok(Ok(flow::Status::QuotaWait { resets_ms, reason })) = &result {
                    if wait_for_reset(&shared, *resets_ms, reason, || {
                        *config.policy.read().unwrap() != waiting_policy
                            || Store::open(&path)
                                .and_then(|store| store.limit_question(task_id))
                                .map_or(true, |question| {
                                    question.is_none_or(|q| !q.waiting || q.resets_ms != *resets_ms)
                                })
                    }) {
                        // Cancellation or new input may have changed the workflow.
                        let current = Store::open(&path)
                            .and_then(|store| store.workflow(task_id))
                            .ok()
                            .flatten();
                        if let Some(saved) = current {
                            revision = saved.revision;
                            continue;
                        }
                    }
                }
                let mut result_reason = match &result {
                    Ok(Ok(flow::Status::Paused(_))) | Ok(Err(_)) | Err(_) => {
                        Some(TaskStatusReason::Error)
                    }
                    Ok(Ok(flow::Status::Interrupted)) => Some(TaskStatusReason::Interrupted),
                    _ => None,
                };
                let mut status = match result {
                    Ok(Ok(status)) => match status {
                        flow::Status::Completed => "작업을 완료했습니다".into(),
                        flow::Status::Interrupted => "작업이 중단되었습니다".into(),
                        flow::Status::AwaitingInput(_) => "답변을 기다리고 있습니다".into(),
                        flow::Status::Paused(error) => format!("실행을 멈췄습니다: {error}"),
                        flow::Status::QuotaWait { reason, .. } => {
                            format!("한도 대기를 멈췄습니다: {reason}")
                        }
                        flow::Status::Advanced => unreachable!(),
                    },
                    Ok(Err(error)) => format!("실행을 멈췄습니다: {error:#}"),
                    Err(_) => {
                        "실행기가 종료되었습니다. 작업을 재개하기 전에 종료 상태를 확인해야 합니다"
                            .into()
                    }
                };
                let mut state = shared.state.lock().unwrap();
                // Serialize the final inbox check with receipt, so a message
                // racing worker shutdown either joins this worker or starts the next.
                if !state.closed {
                    let next = (|| -> Result<Option<i64>> {
                        let mut store = Store::open(&path)?;
                        let mut saved = store.workflow(task_id)?.context("missing workflow")?;
                        Ok(store
                            .apply_pending_messages(&mut saved)?
                            .then_some(saved.revision))
                    })();
                    match next {
                        Ok(Some(next)) => {
                            revision = next;
                            state.pending = None;
                            state.answer = None;
                            state.cancelling = false;
                            drop(state);
                            continue;
                        }
                        Ok(None) => {}
                        Err(error) => {
                            result_reason = Some(TaskStatusReason::Error);
                            status = format!(
                                "메시지를 저장했습니다. 실행 전 확인이 필요합니다: {error:#}"
                            )
                        }
                    }
                }
                state.running = false;
                state.pending = None;
                state.answer = None;
                state.status = Some(status);
                state.result_reason = result_reason;
                state.changed();
                shared.ready.notify_all();
                break;
            });
        match worker {
            Ok(worker) => *self.execution.worker.lock().unwrap() = Some(worker),
            Err(error) => {
                state.running = false;
                state.status = Some(error.to_string());
                state.result_reason = Some(TaskStatusReason::Error);
                state.changed();
                return Err(error.into());
            }
        }
        Ok(())
    }
}

/// Margin after the reported reset: provider usage counters can lag behind it.
const RESET_MARGIN_MS: i64 = 5_000;
/// A reset already in the past still waits this long, avoiding a tight retry.
const MIN_RETRY_MS: i64 = 30_000;

/// Wait in the live worker until the reported reset, a new message, cancellation
/// or app shutdown. Returns true when the worker should run its loop again; that
/// run re-checks fresh usage, applies messages and honours a saved cancellation.
fn wait_for_reset(
    shared: &Shared,
    resets_ms: i64,
    reason: &str,
    changed: impl FnOnce() -> bool,
) -> bool {
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64)
    };
    let wake = resets_ms
        .saturating_add(RESET_MARGIN_MS)
        .max(now().saturating_add(MIN_RETRY_MS));
    let mut state = shared.state.lock().unwrap();
    if state.closed {
        return false;
    }
    // Receipt and policy notifications can precede this wait. Check durable
    // input and policy under the same lock used by their notifications.
    if state.cancelling || changed() {
        return true;
    }
    let messages = state.revision;
    state.waiting_until = Some(wake);
    state.reset_ms = Some(resets_ms);
    state.status = Some(format!(
        "선택한 대로 리셋을 기다립니다. 앱을 닫으면 대기를 끝냅니다: {reason}"
    ));
    state.changed();
    loop {
        let remaining = wake - now();
        // Any state change (message, cancel, close) ends the wait early.
        if state.closed || state.cancelling || remaining <= 0 || state.revision != messages + 1 {
            break;
        }
        state = shared
            .ready
            .wait_timeout(state, std::time::Duration::from_millis(remaining as u64))
            .unwrap()
            .0;
    }
    state.waiting_until = None;
    state.reset_ms = None;
    state.status = None;
    let resume = !state.closed;
    state.changed();
    resume
}

fn run(
    path: &Path,
    task_id: i64,
    shared_config: &RuntimeSettings,
    shared: Arc<Shared>,
    mut revision: i64,
) -> Result<flow::Status> {
    let mut store = Store::open(path)?;
    store.live_policy = Some(shared_config.policy.clone());
    let mut config = shared_config.snapshot();
    let mut host = InteractiveHost {
        shared,
        policy_revision: config.policy.revision.clone(),
        delegated_tools: store
            .task_execution_snapshot(task_id)?
            .config
            .permission_contract
            == PermissionContract::PerCall,
        input_request: None,
    };
    let mut saved = store
        .workflow(task_id)?
        .context("작업 실행 정보를 찾을 수 없습니다")?;
    ensure!(saved.revision == revision, "작업 실행 정보가 바뀌었습니다");
    {
        let state = host.shared.state.lock().unwrap();
        if state.closed {
            return Ok(flow::Status::Interrupted);
        }
        if store.apply_pending_messages(&mut saved)? {
            revision = saved.revision;
        }
    }
    if store.task(task_id)?.state == TaskState::Interrupted {
        return Ok(flow::Status::Interrupted);
    }
    let mut catalog = None;
    loop {
        // Discover only when the current action needs a model. Migrating a
        // historical proposal can first return a new lead request.
        let pending = {
            let state = host.shared.state.lock().unwrap();
            if state.closed {
                return Ok(flow::Status::Interrupted);
            }
            let mut pending = store.workflow(task_id)?.context("missing workflow")?;
            if store.apply_pending_messages(&mut pending)? {
                revision = pending.revision;
            }
            pending
        };
        // Usage limits can change while a task runs; each step admits work
        // under the policy saved at that boundary. Clients never change here:
        // hosts replace the runtime only when no task is active.
        config.policy = shared_config.policy.read().unwrap().clone();
        host.policy_revision = config.policy.revision.clone();
        let waiting_for_limit = store.limit_question(task_id)?.is_some_and(|q| {
            !q.waiting || crate::store::now().map_or(true, |now| now < q.resets_ms)
        });
        if !waiting_for_limit
            && catalog.is_none()
            && matches!(pending.action, flow::Action::Model { .. })
        {
            catalog = Some(flow::discover(&mut store, task_id, &config.clients, &config.policy)?.0);
        }
        let status = flow::advance_at(
            &mut store,
            task_id,
            &config.clients,
            catalog.as_deref().unwrap_or(&[]),
            &config.policy,
            &mut host,
            Some(revision),
        )
        .unwrap_or_else(|error| flow::Status::Paused(format!("{error:#}")));
        // Input can arrive after the last boundary check, including during a
        // completion transaction. Drain it only after the old owner has stopped.
        let mut saved = store
            .workflow(task_id)?
            .context("작업 실행 정보를 찾을 수 없습니다")?;
        let applied = if !host.shared.state.lock().unwrap().closed {
            store.apply_pending_messages(&mut saved)?
        } else {
            false
        };
        {
            let mut state = host.shared.state.lock().unwrap();
            state.pending = None;
            state.answer = None;
            host.input_request = None;
            if store.task(task_id)?.state == TaskState::Waiting {
                state.cancelling = false;
            }
            state.changed();
        }
        if applied {
            revision = saved.revision;
            continue;
        }
        if status != flow::Status::Advanced {
            return Ok(status);
        }
        revision = store
            .workflow(task_id)?
            .context("작업 실행 정보를 찾을 수 없습니다")?
            .revision;
    }
}

struct InteractiveHost {
    shared: Arc<Shared>,
    policy_revision: String,
    // New tasks delegate tool choice to the model. Historical tasks retain
    // their saved host permission behavior; this is not a user setting.
    delegated_tools: bool,
    input_request: Option<InputRequest>,
}
struct InputRequest {
    id: u64,
    kind: &'static str,
    approval: Option<NativeApproval>,
}
impl InteractiveHost {
    fn native_approval(&mut self, request: NativeApproval) -> Result<Option<ApprovalDecision>> {
        if self.delegated_tools {
            let state = self.shared.state.lock().unwrap();
            return Ok(Some(if state.closed || state.cancelling {
                ApprovalDecision::Cancel
            } else {
                // The adapter still validates this exact live request, admitted
                // call purpose, quota, pending messages and cancellation.
                ApprovalDecision::Approve
            }));
        }
        ensure!(
            self.input_request
                .as_ref()
                .and_then(|input| input.approval.as_ref())
                .is_none_or(|pending| pending == &request),
            "다른 실행의 승인 요청입니다"
        );
        let (kind, detail) = match &request {
            NativeApproval::Codex(r) => (
                "codex_approval",
                json!({"attempt_id":r.attempt_id,"method":r.method,"params":r.params}),
            ),
            NativeApproval::Claude(r) => (
                "claude_approval",
                json!({"attempt_id":r.attempt_id,"turn_id":r.turn_id,"params":r.params}),
            ),
            NativeApproval::Gemini(r) => (
                "gemini_approval",
                json!({"attempt_id":r.attempt_id,"turn_id":r.turn_id,"params":r.params}),
            ),
        };
        let accepted = self.poll_request(kind, || Ok(detail))?;
        if let Some(input) = &mut self.input_request {
            input.approval = Some(request.clone());
        }
        if self.shared.state.lock().unwrap().cancelling {
            return Ok(Some(ApprovalDecision::Cancel));
        }
        Ok(accepted.map(|accepted| {
            if accepted {
                ApprovalDecision::Approve
            } else {
                ApprovalDecision::Decline
            }
        }))
    }
    fn native_approval_resolved(&mut self, request: NativeApproval) -> Result<()> {
        if self
            .input_request
            .as_ref()
            .and_then(|input| input.approval.as_ref())
            != Some(&request)
        {
            return Ok(());
        }
        let input = self.input_request.take().unwrap();
        let mut state = self.shared.state.lock().unwrap();
        ensure!(
            state
                .pending
                .as_ref()
                .is_none_or(|pending| pending.id == input.id && pending.kind == input.kind),
            "해결된 승인 요청이 현재 입력과 다릅니다"
        );
        // A response can race the provider's cancellation. Both the displayed
        // prompt and that response belong only to this resolved permission.
        state.pending = None;
        state.answer = None;
        state.changed();
        self.shared.ready.notify_all();
        Ok(())
    }

    fn request(&self, kind: &'static str, detail: Value) -> Result<Option<u64>> {
        ensure!(
            serde_json::to_vec(&detail)?.len() <= 256 * 1024,
            "요청이 표시 한도를 넘었습니다. 승인하지 않고 실행을 멈춥니다"
        );
        let mut state = self.shared.state.lock().unwrap();
        if state.closed || (state.cancelling && kind != "command_cleanup") {
            return Ok(None);
        }
        ensure!(
            state.pending.is_none() && state.answer.is_none(),
            "다른 요청이 처리 중입니다"
        );
        state.next_request += 1;
        state.pending = Some(Prompt {
            id: state.next_request,
            kind,
            detail,
        });
        state.changed();
        self.shared.ready.notify_all();
        Ok(Some(state.next_request))
    }

    fn poll_request(
        &mut self,
        kind: &'static str,
        detail: impl FnOnce() -> Result<Value>,
    ) -> Result<Option<bool>> {
        if self.input_request.is_none() {
            self.input_request = self.request(kind, detail()?)?.map(|id| InputRequest {
                id,
                kind,
                approval: None,
            });
        }
        ensure!(
            self.input_request
                .as_ref()
                .is_none_or(|request| request.kind == kind),
            "입력 요청의 종류가 바뀌었습니다"
        );
        let mut state = self.shared.state.lock().unwrap();
        let answer = if state.closed || state.cancelling {
            false
        } else if let Some(answer) = state.answer.take() {
            answer
        } else {
            ensure!(
                state.pending.as_ref().map(|p| p.id)
                    == self.input_request.as_ref().map(|request| request.id),
                "입력 요청이 바뀌었습니다"
            );
            return Ok(None);
        };
        self.input_request = None;
        Ok(Some(answer))
    }

    fn ask(&self, kind: &'static str, detail: Value) -> Result<bool> {
        if self.request(kind, detail)?.is_none() {
            return Ok(false);
        }
        let mut state = self.shared.state.lock().unwrap();
        loop {
            if state.closed {
                state.pending = None;
                return Ok(false);
            }
            if let Some(answer) = state.answer.take() {
                return Ok(answer);
            }
            state = self.shared.ready.wait(state).unwrap();
        }
    }
}
impl flow::Host for InteractiveHost {
    fn command_permission(
        &mut self,
        request: &CommandRequest,
    ) -> Result<Option<CommandPermission>> {
        if self.delegated_tools {
            let state = self.shared.state.lock().unwrap();
            return Ok(Some(CommandPermission {
                policy_revision: self.policy_revision.clone(),
                allowed: !state.closed && !state.cancelling,
                reason: "작업에 위임된 검사 실행입니다. 현재 권한·한도·취소 상태를 실행 직전에 다시 확인합니다".into(),
            }));
        }
        let Some(allowed) = self.poll_request("command_permission", || {
            serde_json::to_value(request).map_err(Into::into)
        })?
        else {
            return Ok(None);
        };
        Ok(Some(CommandPermission {
            policy_revision: self.policy_revision.clone(),
            allowed,
            reason: if allowed {
                "사용자가 표시된 명령 한 번의 실행을 승인했습니다"
            } else {
                "사용자가 명령 실행을 허용하지 않았습니다"
            }
            .into(),
        }))
    }
    fn approval(&mut self, request: &NativeApproval) -> Result<Option<ApprovalDecision>> {
        self.native_approval(request.clone())
    }
    fn approval_resolved(&mut self, request: &NativeApproval) -> Result<()> {
        self.native_approval_resolved(request.clone())
    }
    fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
        let mut detail = serde_json::to_value(command)?;
        detail
            .as_object_mut()
            .unwrap()
            .extend(cleanup::command(command).as_object().unwrap().clone());
        let confirmed = self.ask("command_cleanup", detail)?;
        Ok(CommandStop {
            command_id: Some(command.id),
            external_writers_stopped: confirmed,
            detail: if confirmed {
                "사용자가 이 명령에서 시작한 외부·분리 작업의 쓰기 종료를 확인했습니다"
            } else {
                "외부·분리 작업의 쓰기 종료를 확인하지 못했습니다"
            }
            .into(),
        })
    }
    fn agent_stop(
        &mut self,
        attempt: &Attempt,
        turn: &str,
        tools: &[AgentToolRun],
    ) -> Result<Option<AgentStop>> {
        let Some(confirmed) = self.poll_request("agent_cleanup", || {
            // Full command inputs and outputs remain in the tool history. A
            // long successful turn must not exceed the permission UI's limit.
            let mut detail = cleanup::agent(tools);
            detail.as_object_mut().unwrap().extend(json!({"attempt_id":attempt.id,"turn_id":turn,
                "tool_count":tools.len(),
                "executed_commands":tools.iter().filter(|r| r.status != AgentToolStatus::Declined && matches!(r.tool, AgentTool::Command { .. })).count(),
                "first_tool_id":tools.first().map(|r| r.id),
                "last_tool_id":tools.last().map(|r| r.id)}).as_object().unwrap().clone());
            Ok(detail)
        })?
        else {
            return Ok(None);
        };
        Ok(Some(AgentStop {
            attempt_id: attempt.id,
            turn_id: turn.into(),
            external_writers_stopped: confirmed,
            detail: if confirmed {
                "사용자가 확인하지 않은 턴들이 시작한 외부·분리 작업의 쓰기 종료를 확인했습니다"
            } else {
                "외부·분리 작업의 쓰기 종료를 확인하지 못했습니다"
            }
            .into(),
        }))
    }
    fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
        let state = self.shared.state.lock().unwrap();
        Ok(state.cancelling || state.closed)
    }
}
