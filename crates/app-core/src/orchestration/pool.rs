//! The task's running executions. One worker polls a Lead or direct turn and
//! every role call the Lead started, so roles work while the Lead's turn
//! continues or ends. The Lead wakes once no role is running, with every
//! finished report in its input as data. An execution whose step fails ends
//! alone, with its cleanup confirmed; the failure is reported once nothing runs.
//! The worker checks every `POLL`, except that it sleeps while every running
//! execution's turn is quiet. A role call whose connection drops waits apart
//! (E64): its account is checked on a thread of its own, so the other roles
//! keep working, and the call continues in a new attempt once it answers.
use super::workflow::{
    failed, pause_for_user, role_request, Live, Polled, RunResult, Runner, POLL,
};
use super::{observe, storage, Action, Activity, Host, Status, Workflow};
use crate::changes::{ChangeKind, ChangeSubscription};
use crate::kqueue::Kqueue;
use crate::provider_io::OutputWait;
use crate::providers::Terminal;
use crate::{store, ModelCapabilities, Purpose, Store, TaskState};
use anyhow::{ensure, Context, Result};
use rusqlite::TransactionBehavior;
use serde::{Deserialize, Serialize};
use std::os::fd::AsFd;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// Product decision: while every running execution's turn is quiet, including
/// while one waits for the user's approval, checks that fall due by time alone,
/// such as a Claude usage refresh or a retry after an overload, run at most
/// this late. Answers, stops, messages and any CLI's output wake the worker at
/// once.
const PARKED: Duration = Duration::from_secs(1);
#[cfg(any(test, feature = "short-waits"))]
thread_local! {
    static ROLE_WAITS: std::cell::RefCell<Option<mpsc::Sender<mpsc::Receiver<Instant>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Observe this worker's quiet waits. Each receiver reports when one wait
/// ended, before any CLI teardown or database updates.
#[cfg(any(test, feature = "short-waits"))]
#[must_use]
pub fn observe_role_waits() -> mpsc::Receiver<mpsc::Receiver<Instant>> {
    let (send, receive) = mpsc::channel();
    ROLE_WAITS.set(Some(send));
    receive
}

/// Product decision: a role whose connection dropped checks its account again
/// after 1 second, doubling up to 30 seconds as the Lead does, and gives up
/// after 10 minutes offline with a failure the user can retry (E64).
const OFFLINE_FIRST: Duration = crate::provider_io::test_scaled(Duration::from_secs(1));
const OFFLINE_MAX: Duration = crate::provider_io::test_scaled(Duration::from_secs(30));
const OFFLINE_LIMIT: Duration = crate::provider_io::test_scaled(Duration::from_secs(600));
/// Product decision: as for the Lead, a call continues at most three times in
/// a row; a CLI that keeps failing while its account answers then fails the
/// call.
const MAX_CONTINUES: u32 = 3;

/// A role call waiting for its connection.
struct Offline {
    /// The attempt that lost its connection; the call still names it.
    attempt_id: i64,
    request: super::ModelRequest,
    parent: i64,
    writes: bool,
    since: Instant,
    due: Instant,
    delay: Duration,
    /// The account check under way.
    probe: Option<mpsc::Receiver<Result<()>>>,
    /// How many times this call already continued after a lost connection.
    continues: u32,
    last_error: String,
}

/// A work call waiting for the running writer to finish.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QueuedCall {
    /// The exact call interrupted by quit, never inferred from matching words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<i64>,
    pub request: super::ModelRequest,
    /// The Lead turn that made the call.
    pub parent: i64,
}

pub(super) struct Pool<'a, H> {
    runner: Runner<'a, H>,
    catalog: &'a [ModelCapabilities],
    /// The Lead's turn or a direct turn; at most one runs.
    top: Option<Live>,
    roles: Vec<Live>,
    /// The execution whose approval the host shows; the others wait.
    approval: Option<i64>,
    /// How the last top-level turn ended. A new user message clears it.
    status: Option<Status>,
    /// A failure that stops new turns; handled once nothing runs. A role's
    /// usage limit carries that call, so the limit question names the role.
    error: Option<(anyhow::Error, Option<super::ModelRequest>)>,
    /// A step of the pool's own bookkeeping failed while executions ran. No
    /// queued call starts after that: its save would fail the same way.
    stalled: bool,
    /// Without it the worker checks every `POLL`, as it does while any
    /// execution's turn is under way.
    wake: Option<Wake>,
    offline: Vec<Offline>,
    /// Calls that continued after a lost connection, by their new attempt,
    /// with how many times they did.
    continued: std::collections::HashMap<i64, u32>,
}

/// Woken by any change that can concern the task: an answer, a stop, a
/// message, a quit. Terminal output cannot.
struct Wake {
    queue: Arc<Kqueue>,
    _changes: ChangeSubscription,
}
impl Wake {
    fn try_new(store: &Store, task_id: i64) -> std::io::Result<Self> {
        let queue = Arc::new(Kqueue::try_new()?);
        let woken = queue.clone();
        let changes = store.observe_changes(move |change| {
            if change.kind != ChangeKind::Terminal
                && change
                    .tasks
                    .as_ref()
                    .is_none_or(|tasks| tasks.contains(&task_id))
            {
                let _ = woken.wake();
            }
        });
        Ok(Self {
            queue,
            _changes: changes,
        })
    }
}

/// Role reports the Lead has not read, failures to start included.
fn unread(flow: &Workflow) -> bool {
    !flow.start_failures.is_empty() || flow.calls.iter().any(|call| call.unread())
}

/// The CLI's process ended on its own, killed by a signal or exiting with an
/// error, so the call failed rather than lost its connection; its row names
/// how (E43). A CLI that stopped answering is not one: Bremen's cleanup ends
/// that process itself.
fn crashed(store: &Store, attempt_id: i64, error: &anyhow::Error) -> Result<bool> {
    let unanswered = crate::LeadStopReason::from_error(error)
        == crate::LeadStopReason::Unresponsive
        || error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut);
    Ok(!unanswered
        && store.process(attempt_id)?.is_some_and(|process| {
            process.exit_signal.is_some() || process.exit_code.is_some_and(|code| code != 0)
        }))
}

fn record_of(flow: &mut Workflow, attempt_id: i64) -> Option<&mut super::OfflineRole> {
    flow.offline_roles
        .iter_mut()
        .find(|record| record.attempt_id == attempt_id)
}

/// End an offline call's wait: the Lead reads `failure`, or a stop without it.
fn end_wait(flow: &mut Workflow, waiting: &Offline, failure: Option<&anyhow::Error>) {
    if let Some(record) = record_of(flow, waiting.attempt_id) {
        record.retry_at_ms = None;
    }
    if let Some(call) = flow
        .calls
        .iter_mut()
        .find(|call| call.attempt_id == waiting.attempt_id)
    {
        call.undelivered = true;
        call.report = failure.map(|error| format!("Role failed: {error:#}"));
    }
}

const STARTED: &str = "Its report comes to you as data later. Start only independent calls now. Defer dependent reviews until the report arrives.";
const FINISHED: &str = "Task finished. Give the user your final response.";
/// A finish while roles work: their reports start the Lead's next turn. The
/// text names nothing the Lead could explain to the user.
const FINISH_WHILE_WORKING: &str =
    "Noted. Tell the user briefly what is under way; you continue once that work is done.";
/// A finish before the Lead has read a role's report or failed start: it
/// reads them in its next turn.
const FINISH_BEFORE_REPORTS: &str =
    "Noted. Results you have not read yet arrive in your next input; continue with them there.";

impl<'a, H: Host> Pool<'a, H> {
    pub(super) fn new(runner: Runner<'a, H>, catalog: &'a [ModelCapabilities]) -> Self {
        Self {
            runner,
            catalog,
            top: None,
            roles: Vec::new(),
            approval: None,
            status: None,
            error: None,
            stalled: false,
            wake: None,
            offline: Vec::new(),
            continued: std::collections::HashMap::new(),
        }
    }

    pub(super) fn run(mut self, store: &mut Store, flow: &mut Workflow) -> Result<Status> {
        self.wake = Wake::try_new(store, flow.task_id)
            .inspect_err(|error| crate::diagnostic!("orchestration", "task wake failed: {error}"))
            .ok();
        // While roles stream events, rounds end early; read messages and the
        // task state once per poll interval, not once per event.
        let mut checked: Option<std::time::Instant> = None;
        // A wait the worker no longer holds, such as one a restart cut off,
        // ends here: its call fails and the Lead reads that.
        let mut stale = false;
        for record in flow
            .offline_roles
            .iter_mut()
            .filter(|r| r.retry_at_ms.is_some())
        {
            record.retry_at_ms = None;
            stale = true;
            if let Some(call) = flow
                .calls
                .iter_mut()
                .find(|c| c.attempt_id == record.attempt_id)
            {
                call.report = Some("Role failed: its connection was lost".into());
                call.undelivered = true;
            }
        }
        if stale {
            store.save_workflow(flow)?;
        }
        loop {
            if self.top.is_none()
                && self.error.is_none()
                && checked.is_none_or(|at| self.roles.is_empty() || at.elapsed() >= POLL)
            {
                checked = Some(std::time::Instant::now());
                let started = self.start_top(store, flow);
                self.keep_running(store, flow, started)?;
            }
            if !self.stalled {
                let started = self.start_queued(store, flow);
                self.keep_running(store, flow, started)?;
            }
            let retried = self.retry_offline(store, flow);
            self.keep_running(store, flow, retried)?;
            if self.top.is_none() && self.roles.is_empty() && self.offline.is_empty() {
                break;
            }
            if self.poll(store, flow) {
                // The wake may be a message or a stop that only this check reads.
                checked = None;
            }
        }
        self.finish(store, flow)
    }

    /// A step that failed while executions run stops new turns and is
    /// reported once nothing runs. Returning it from the loop would drop those
    /// executions, which kills their processes without the evidence that
    /// releases the workspace.
    ///
    /// A Stop can land after `start_top` saw none and before the turn was
    /// claimed. The claim then refuses the stopped task, which is the Stop's
    /// doing and not a failure to report.
    fn keep_running(&mut self, store: &Store, flow: &Workflow, step: Result<()>) -> Result<()> {
        if step
            .as_ref()
            .is_err_and(|error| error.is::<storage::Stopped>())
        {
            return Ok(());
        }
        if self.top.is_none() && self.roles.is_empty() && self.offline.is_empty() {
            return step;
        }
        self.note(store, flow, step);
        Ok(())
    }

    /// Keep the first failure of the pool's own bookkeeping for `finish`.
    fn note(&mut self, store: &Store, flow: &Workflow, step: Result<()>) {
        let Err(error) = step else {
            return;
        };
        self.stalled = true;
        if self.error.is_none() {
            // Shown as the reason the task stopped, as a failed run is.
            let _ = store.record_lead_error(flow.task_id, &error);
            self.error = Some((error, None));
        }
    }

    fn busy(&self, flow: &Workflow) -> bool {
        !self.roles.is_empty() || !flow.queued.is_empty() || !self.offline.is_empty()
    }

    /// Whether the Lead has role work to wait for or read before the task
    /// can close, including reports from roles that ended during its turn.
    fn pending(&self, flow: &Workflow) -> bool {
        self.busy(flow) || unread(flow)
    }

    /// One execution changes the files at a time. A writer waiting for its
    /// connection keeps its turn.
    fn writing(&self) -> bool {
        self.running_writer() || self.offline.iter().any(|o| o.writes)
    }

    fn running_writer(&self) -> bool {
        self.top
            .iter()
            .chain(&self.roles)
            .any(|live| live.attempt.assignment.writes_workspace)
    }

    fn cancelled(&mut self, store: &Store, flow: &Workflow) -> Result<bool> {
        Ok(self
            .runner
            .host
            .cancelled(super::Active::Task(flow.task_id))?
            || store.task(flow.task_id)?.state == TaskState::Interrupted)
    }

    /// Start the Lead or a direct turn when one should run now.
    fn start_top(&mut self, store: &mut Store, flow: &mut Workflow) -> Result<()> {
        if self.cancelled(store, flow)? {
            return Ok(());
        }
        // The Lead wakes once no role works: queued messages go with it.
        if self.top.is_none() && !self.busy(flow) {
            store.release_held_messages(flow.task_id)?;
        }
        let applied = match store.apply_pending_messages(flow) {
            Ok(applied) => applied,
            Err(error) if self.busy(flow) => {
                // Roles keep running; the message waits for them.
                self.error = Some((error, None));
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if applied {
            self.status = None;
        }
        if self.status.is_some() {
            return Ok(());
        }
        if let Some(direct) = &flow.direct {
            // It continues that call's conversation once the call has ended,
            // and a work call's turn waits for the running writer.
            let writes = direct.request.purpose == Purpose::Work;
            if !self.roles.iter().any(|r| r.id() == direct.call) && !(writes && self.writing()) {
                self.start_direct(store, flow)?;
            }
            return Ok(());
        }
        if matches!(flow.action, Action::Model { .. })
            && !(flow.awaiting_roles && self.busy(flow))
            && self.start_lead(store, flow)?
        {
            // The user wrote while the Lead was being prepared.
            self.status = None;
            return self.start_top(store, flow);
        }
        Ok(())
    }

    /// Returns true when user messages that arrived before the Lead started
    /// were applied instead, so the caller decides again what starts.
    fn start_lead(&mut self, store: &mut Store, flow: &mut Workflow) -> Result<bool> {
        if let Some(status) = store.limit_status(flow)? {
            self.status = Some(status);
            return Ok(false);
        }
        // A limit decision may have changed a worker's execution. The lead
        // receives the saved reports and continues from its session.
        let crew = store.task_crew_revision(flow.task_id)?;
        let request = storage::lead_request(&crew, flow, &flow.feedback)?;
        // An addition approved while roles worked may not have reached the
        // workflow, if its message was stopped first. The Lead starts under
        // the task's team either way, and a team the user switched to while
        // the task ran drops the old team's proposal.
        crate::task_team::seat_team(flow, &crew);
        flow.crew = crew.reference;
        flow.source = request.clone();
        flow.orchestration_request = Some(request.clone());
        flow.action = Action::Model {
            request: request.clone(),
        };
        flow.question_options.clear();
        flow.question_loop_rounds = None;
        flow.team_proposal = None;
        flow.next_instruction = None;
        store.claim_workflow(flow)?;
        store.clear_lead_error(flow.task_id)?;
        match self.runner.launch(store, flow, request, None, None) {
            Ok(live) => self.top = Some(live),
            Err(error) => {
                if error.is::<store::PendingUserMessages>() {
                    self.idle(flow);
                    store.save_workflow(flow)?;
                    if store.apply_pending_messages(flow)? {
                        return Ok(true);
                    }
                }
                self.lead_failed(store, flow, error)?;
            }
        }
        Ok(false)
    }

    fn start_direct(&mut self, store: &mut Store, flow: &mut Workflow) -> Result<()> {
        let request = flow
            .direct
            .as_ref()
            .context("The direct message was lost")?
            .request
            .clone();
        store.claim_workflow(flow)?;
        let mut result = self.runner.launch(store, flow, request.clone(), None, None);
        if result
            .as_ref()
            .is_err_and(|error| error.is::<crate::providers::ResumeUnavailable>())
        {
            self.idle(flow);
            store.save_workflow(flow)?;
            store.claim_workflow(flow)?;
            result = self.runner.launch(store, flow, request, None, None);
        }
        match result {
            Ok(live) => self.top = Some(live),
            // The turn stays set, so a retry repeats this message, not a new one.
            Err(error) => self.error = Some((error, None)),
        }
        Ok(())
    }

    /// Start the next queued work call once no writer runs.
    fn start_queued(&mut self, store: &mut Store, flow: &mut Workflow) -> Result<()> {
        if flow.queued.is_empty() || self.writing() {
            return Ok(());
        }
        let next = flow.queued.remove(0);
        let (calls, failures) = (flow.calls.len(), flow.start_failures.len());
        let started = self.start_dequeued(store, flow, next.clone());
        // A step that failed before the call was admitted or reported leaves
        // it queued, to start when the user continues.
        if started.is_err() && flow.calls.len() == calls && flow.start_failures.len() == failures {
            flow.queued.insert(0, next);
        }
        started
    }

    fn start_dequeued(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        next: QueuedCall,
    ) -> Result<()> {
        store.save_workflow(flow)?;
        if self.cancelled(store, flow)? {
            flow.discard_queued();
            return store.save_workflow(flow);
        }
        // A call queued before the user changed a model or the team starts
        // as the task's team runs now; a role the team lost does not start.
        let crew = store.task_crew_revision(flow.task_id)?;
        crate::task_team::seat_team(flow, &crew);
        let request = match next.request.reconfigured(&crew) {
            Ok(request) => request,
            Err(error) => {
                flow.start_failures
                    .push(format!("{} could not start: {error:#}", next.request.role));
                return store.save_workflow(flow);
            }
        };
        let before = flow.calls.len();
        if let Err(report) = self.start_role(store, flow, request, next.parent, next.previous)? {
            // The Lead reads the failure with the other reports.
            match flow.calls.get_mut(before) {
                Some(call) => call.undelivered = true,
                None => flow.start_failures.push(report),
            }
            store.save_workflow(flow)?;
        }
        Ok(())
    }

    /// Admit a role call, or say why it could not start. An admitted call
    /// that failed keeps the failure as its report.
    fn start_role(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        request: super::ModelRequest,
        parent: i64,
        previous: Option<i64>,
    ) -> Result<std::result::Result<i64, String>> {
        let caller = store.attempt(parent)?;
        observe(
            store,
            self.runner.host,
            Activity::RoleCall {
                parent: &caller,
                request: &request,
            },
        )?;
        let role = request.role.clone();
        let before = flow.calls.len();
        match self
            .runner
            .launch(store, flow, request.clone(), Some(parent), previous)
        {
            Ok(live) => {
                let id = live.id();
                self.roles.push(live);
                Ok(Ok(id))
            }
            Err(error) => {
                let report = format!("{role} could not start: {error:#}");
                if error.is::<crate::policy::QuotaLimitReached>() {
                    self.limit(error, request);
                } else if error.is::<store::WorkspaceChanged>() {
                    // The user decides about files changed outside the task.
                    self.error.get_or_insert((error, None));
                }
                if flow.calls.len() > before {
                    if let Some(call) = flow.calls.last_mut() {
                        call.report = Some(report.clone());
                    }
                }
                self.idle(flow);
                store.save_workflow(flow)?;
                Ok(Err(report))
            }
        }
    }

    /// Stop starting turns; the user decides how this role continues once
    /// nothing runs.
    fn limit(&mut self, error: anyhow::Error, request: super::ModelRequest) {
        self.error.get_or_insert((error, Some(request)));
    }

    /// Point `active` at a running execution, or clear it when none runs.
    fn idle(&self, flow: &mut Workflow) {
        flow.active = self
            .top
            .iter()
            .chain(&self.roles)
            .next()
            .map(|live| super::ActiveStep::Model(live.id()));
    }

    /// While every execution's turn is quiet, sleep until any CLI writes, a
    /// change can concern the task, or `PARKED` passes.
    /// Returns whether it slept, so the poll that follows need not wait.
    fn park(&self, store: &mut Store) -> bool {
        let Some(wake) = &self.wake else {
            return false;
        };
        let lives = || self.top.iter().chain(&self.roles);
        // An approval held back behind another execution's is shown by the
        // next poll once that one is answered, so it must not wait out a sleep.
        if lives().any(|live| {
            live.stopping
                || !live.session.quiet()
                || (self.approval.is_none() && live.session.awaiting_approval())
        }) || store.flush_timeline_due().is_err()
        {
            return false;
        }
        let mut output = OutputWait::new(wake.queue.as_fd());
        for live in lives() {
            live.session.watch_output(&mut output);
        }
        // Text held for the next flush wakes the sleep when it falls due, so
        // streamed text keeps its batching and is not held for `PARKED`.
        let timeout = store
            .timeline_due_in()
            .map_or(PARKED, |due| due.min(PARKED));
        #[cfg(any(test, feature = "short-waits"))]
        let observer = ROLE_WAITS.with_borrow(|observer| {
            if timeout != PARKED || self.top.is_some() || self.roles.is_empty() {
                return None;
            }
            let observer = observer.as_ref()?;
            let (send, receive) = mpsc::channel();
            observer.send(receive).ok()?;
            Some(send)
        });
        // A timeout must exceed the wake tests' 2.5 second bound.
        #[cfg(any(test, feature = "short-waits"))]
        let timeout = if observer.is_some() {
            Duration::from_secs(4)
        } else {
            timeout
        };
        let slept = output.wait(timeout);
        #[cfg(any(test, feature = "short-waits"))]
        if let Some(observer) = observer {
            let _ = observer.send(Instant::now());
        }
        // Take the trigger after the sleep and before the checks, so the next
        // sleep ends only on a change those checks have not seen.
        let _ = wake.queue.wait(Some(Duration::ZERO));
        slept.is_ok()
    }

    /// Returns whether the worker slept first.
    fn poll(&mut self, store: &mut Store, flow: &mut Workflow) -> bool {
        let count = self.roles.len() + usize::from(self.top.is_some());
        let parked = self.park(store);
        if count == 0 {
            // Only offline calls wait: their checks come due by time.
            if !parked {
                std::thread::sleep(POLL);
            }
            return parked;
        }
        let wait = if parked {
            Duration::ZERO
        } else {
            POLL / u32::try_from(count).unwrap_or(u32::MAX).max(1)
        };
        // An execution whose step fails ends as a failed run of its own, with
        // its cleanup confirmed; the others keep working.
        if let Some(mut live) = self.top.take() {
            let polled = self.poll_one(store, &mut live, wait);
            let step = polled.and_then(|polled| match polled {
                Polled::Running => Ok(None),
                Polled::Call(call) => self.lead_call(store, flow, &mut live, call).map(|()| None),
                Polled::Ended(result) => Ok(Some(result)),
            });
            match step.transpose() {
                None => self.top = Some(live),
                Some(result) => {
                    let ended = self.top_ended(store, flow, live, result);
                    self.note(store, flow, ended);
                }
            }
        }
        for mut live in std::mem::take(&mut self.roles) {
            let polled = self.poll_one(store, &mut live, wait);
            let step = polled.and_then(|polled| match polled {
                Polled::Running => Ok(None),
                // Roles get no team tools; refuse rather than hang the call.
                Polled::Call(call) => live
                    .session
                    .role_result(&call.receipt, "This tool is for the Lead.", false)
                    .map(|()| None),
                Polled::Ended(result) => Ok(Some(result)),
            });
            match step.transpose() {
                None => self.roles.push(live),
                Some(result) => {
                    let ended = self.role_ended(store, flow, live, result);
                    self.note(store, flow, ended);
                }
            }
        }
        parked
    }

    fn poll_one(
        &mut self,
        store: &mut Store,
        live: &mut Live,
        wait: std::time::Duration,
    ) -> Result<Polled> {
        let id = live.id();
        let approvals = self.approval.is_none_or(|owner| owner == id);
        let polled = self.runner.poll(store, live, wait, approvals);
        if approvals {
            let waiting = matches!(polled, Ok(Polled::Running | Polled::Call(_)))
                && live.session.awaiting_approval();
            self.approval = waiting.then_some(id);
        }
        polled
    }

    fn role_ended(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        mut live: Live,
        result: Result<RunResult>,
    ) -> Result<()> {
        let id = live.id();
        let continues = self.continued.remove(&id).unwrap_or(0);
        let concluded = self.runner.conclude(store, flow, &mut live, result);
        if let Err(error) = &concluded {
            if self.goes_offline(store, flow, &live, error, continues)? {
                self.idle(flow);
                return store.save_workflow(flow);
            }
        }
        let call = flow
            .calls
            .iter_mut()
            .find(|call| call.attempt_id == id)
            .context("Missing role call")?;
        call.undelivered = true;
        if let Err(error) = concluded {
            let quota = error.is::<crate::policy::QuotaLimitReached>();
            // Cleanup is unconfirmed: the workspace stays held.
            let held = !quota && store::holds(&store.db, id, flow.task_id)?;
            // A role the user stopped reads as stopped, as when its provider
            // ends the turn, even if its process group had to be stopped.
            let stopped =
                !quota && !held && store.attempt(id)?.outcome == Some(crate::Outcome::Cancelled);
            if !stopped {
                call.report = Some(format!("Role failed: {error:#}"));
            }
            if quota {
                self.limit(error, live.request.clone());
            } else if held {
                self.error.get_or_insert((error, None));
            }
        }
        self.idle(flow);
        store.save_workflow(flow)
    }

    /// A role call that lost its connection waits for it instead of failing,
    /// unless the user stopped it, its cleanup is unconfirmed, its process
    /// was killed or exited with an error, or it already continued
    /// `MAX_CONTINUES` times in a row.
    fn goes_offline(
        &mut self,
        store: &Store,
        flow: &mut Workflow,
        live: &Live,
        error: &anyhow::Error,
        continues: u32,
    ) -> Result<bool> {
        let id = live.id();
        if !crate::LeadStopReason::retryable_error(error)
            || continues >= MAX_CONTINUES
            || self.cancelled_quietly(store, flow)
            || store::holds(&store.db, id, flow.task_id)?
            || store.attempt(id)?.outcome == Some(crate::Outcome::Cancelled)
            || crashed(store, id, error)?
        {
            return Ok(false);
        }
        let Some(parent) = live.attempt.parent_attempt else {
            return Ok(false);
        };
        let now = Instant::now();
        crate::diagnostic!(
            "orchestration",
            "role call {id} lost its connection; checking its account again"
        );
        flow.offline_roles.push(super::OfflineRole {
            attempt_id: id,
            since_ms: store::now()?,
            retry_at_ms: Some(store::now()?.saturating_add(OFFLINE_FIRST.as_millis() as i64)),
            continued_in: None,
            restarted: false,
        });
        self.offline.push(Offline {
            attempt_id: id,
            request: live.request.clone(),
            parent,
            writes: live.attempt.assignment.writes_workspace,
            since: now,
            due: now + OFFLINE_FIRST,
            delay: OFFLINE_FIRST,
            probe: None,
            continues,
            last_error: format!("{error:#}"),
        });
        Ok(true)
    }

    fn cancelled_quietly(&mut self, store: &Store, flow: &Workflow) -> bool {
        self.cancelled(store, flow).unwrap_or(true)
    }

    /// Check the accounts of offline calls that are due, continue the calls
    /// whose account answered, and end the waits that ran out. Stop, quit or a
    /// failure that stops new turns ends every wait.
    fn retry_offline(&mut self, store: &mut Store, flow: &mut Workflow) -> Result<()> {
        if self.offline.is_empty() {
            return Ok(());
        }
        if self.error.is_some() || self.stalled || self.cancelled(store, flow)? {
            for waiting in std::mem::take(&mut self.offline) {
                // Without a report the call reads as stopped.
                end_wait(flow, &waiting, None);
            }
            return store.save_workflow(flow);
        }
        let mut changed = false;
        for mut waiting in std::mem::take(&mut self.offline) {
            if let Some(probe) = &waiting.probe {
                let answer = match probe.try_recv() {
                    Err(mpsc::TryRecvError::Empty) => {
                        self.offline.push(waiting);
                        continue;
                    }
                    Ok(answer) => answer,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Err(anyhow::anyhow!("The account check ended without an answer"))
                    }
                };
                waiting.probe = None;
                changed = true;
                // Never use an old account's answer after a model switch.
                match waiting.request.refresh_model(store, flow.task_id) {
                    Ok(true) => {
                        waiting.due = Instant::now();
                        self.offline.push(waiting);
                        continue;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        self.give_up(flow, &waiting, error);
                        continue;
                    }
                }
                match answer {
                    Ok(()) if waiting.writes && self.running_writer() => {
                        // Another writer took the files meanwhile; check again.
                        self.reschedule(flow, &mut waiting)?;
                    }
                    Ok(()) => {
                        self.continue_call(store, flow, waiting)?;
                        continue;
                    }
                    Err(error) if crate::LeadStopReason::retryable_error(&error) => {
                        waiting.last_error = format!("{error:#}");
                        self.reschedule(flow, &mut waiting)?;
                    }
                    Err(error) => {
                        self.give_up(flow, &waiting, error);
                        continue;
                    }
                }
            }
            if waiting.probe.is_none() && Instant::now() >= waiting.due {
                if waiting.since.elapsed() >= OFFLINE_LIMIT {
                    let error = anyhow::anyhow!(
                        "{} stayed offline for 10 minutes: {}",
                        waiting.request.role,
                        waiting.last_error
                    );
                    self.give_up(flow, &waiting, error);
                    changed = true;
                    continue;
                }
                if let Err(error) = waiting.request.refresh_model(store, flow.task_id) {
                    self.give_up(flow, &waiting, error);
                    changed = true;
                    continue;
                }
                match self.probe(store, &waiting.request) {
                    Ok(probe) => waiting.probe = Some(probe),
                    Err(error) => {
                        self.give_up(flow, &waiting, error);
                        changed = true;
                        continue;
                    }
                }
            }
            self.offline.push(waiting);
        }
        if changed {
            store.save_workflow(flow)?;
        }
        Ok(())
    }

    fn reschedule(&self, flow: &mut Workflow, waiting: &mut Offline) -> Result<()> {
        waiting.delay = (waiting.delay * 2).min(OFFLINE_MAX);
        waiting.due = Instant::now() + waiting.delay;
        let at = store::now()?.saturating_add(waiting.delay.as_millis() as i64);
        if let Some(record) = record_of(flow, waiting.attempt_id) {
            record.retry_at_ms = Some(at);
        }
        Ok(())
    }

    /// The call fails with `error`, and the task stops on it once nothing
    /// runs, with Try again.
    fn give_up(&mut self, flow: &mut Workflow, waiting: &Offline, error: anyhow::Error) {
        crate::diagnostic!(
            "orchestration",
            "role call {} stopped waiting for its connection: {error:#}",
            waiting.attempt_id
        );
        end_wait(flow, waiting, Some(&error));
        self.error.get_or_insert((error, None));
    }

    /// Official account metadata on a thread of its own, without starting a
    /// model turn; the continued call still goes through normal admission.
    fn probe(
        &self,
        store: &Store,
        request: &super::ModelRequest,
    ) -> Result<mpsc::Receiver<Result<()>>> {
        let client = self
            .runner
            .clients
            .iter()
            .find(|client| client.matches(&request.model))
            .cloned()
            .context("The selected account is no longer connected")?;
        let path = store.path.clone();
        let connections = store.connections.clone();
        let metadata_policy = store.metadata_policy.clone();
        let live_policy = store.live_policy.clone();
        let workspace = path
            .parent()
            .context("Missing app data folder")?
            .join("discovery");
        let (answer, probe) = mpsc::channel();
        std::thread::Builder::new()
            .name("app-role-offline".into())
            .spawn(move || {
                let checked = (|| {
                    std::fs::create_dir_all(&workspace)?;
                    let mut store = Store::open(&path)?;
                    store.connections = connections;
                    store.metadata_policy = metadata_policy;
                    store.live_policy = live_policy;
                    client.probe_connection(&mut store, &workspace)
                })();
                let _ = answer.send(checked);
            })?;
        Ok(probe)
    }

    /// Continue the call in a new attempt: the same call, now naming that
    /// attempt, so the Lead reads one report for it.
    fn continue_call(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        mut waiting: Offline,
    ) -> Result<()> {
        let before = flow.calls.len();
        let launched = self.runner.launch(
            store,
            flow,
            waiting.request.clone(),
            Some(waiting.parent),
            Some(waiting.attempt_id),
        );
        // The launch records a new call; this call goes on instead.
        flow.calls.truncate(before);
        match launched {
            Ok(live) => {
                let id = live.id();
                let restarted = !live.session.resumed();
                if let Some(call) = flow
                    .calls
                    .iter_mut()
                    .find(|call| call.attempt_id == waiting.attempt_id)
                {
                    call.attempt_id = id;
                    call.report = None;
                    call.undelivered = false;
                }
                if let Some(record) = record_of(flow, waiting.attempt_id) {
                    record.retry_at_ms = None;
                    record.continued_in = Some(id);
                    record.restarted = restarted;
                }
                crate::diagnostic!(
                    "orchestration",
                    "role call {} continued in {id}{}",
                    waiting.attempt_id,
                    if restarted {
                        " with the same instructions"
                    } else {
                        ""
                    }
                );
                self.continued.insert(id, waiting.continues + 1);
                self.roles.push(live);
            }
            Err(error) if error.is::<crate::policy::QuotaLimitReached>() => {
                end_wait(flow, &waiting, Some(&error));
                self.limit(error, waiting.request.clone());
            }
            Err(error) if crate::LeadStopReason::retryable_error(&error) => {
                waiting.last_error = format!("{error:#}");
                self.reschedule(flow, &mut waiting)?;
                self.offline.push(waiting);
            }
            Err(error) => self.give_up(flow, &waiting, error),
        }
        self.idle(flow);
        store.save_workflow(flow)
    }

    fn lead_failed(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        error: anyhow::Error,
    ) -> Result<()> {
        if store.task(flow.task_id)?.state == TaskState::Interrupted {
            // A cancelled startup can fail its next admission check after the
            // process stop has already released the workspace.
            store.clear_lead_error(flow.task_id)?;
            self.status = Some(Status::Interrupted);
        } else {
            store.record_lead_error(flow.task_id, &error)?;
            self.error = Some((error, None));
        }
        self.idle(flow);
        store.save_workflow(flow)
    }

    fn top_ended(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        mut live: Live,
        result: Result<RunResult>,
    ) -> Result<()> {
        let direct = live.attempt.question_for.is_some();
        let result = self.runner.conclude(store, flow, &mut live, result);
        if direct {
            return self.direct_ended(store, flow, result);
        }
        let result = match result {
            Ok(result) => result,
            Err(error) => return self.lead_failed(store, flow, error),
        };
        self.idle(flow);
        // A turn that ended on its own handled its input. Record that before
        // newer messages are applied: a resumed Lead already holds the
        // handled ones, so its next turn sends only the newer ones.
        if result.terminal == Terminal::Completed || result.question.is_some() {
            flow.consumed_user_message = flow.user_message;
        }
        let interrupted = store.task(flow.task_id)?.state == TaskState::Interrupted;
        // The Lead's turn ended. With no role working, queued messages start
        // its next turn now; otherwise they go with the roles' reports.
        if !interrupted && self.error.is_none() && !self.busy(flow) {
            store.release_held_messages(flow.task_id)?;
        }
        if interrupted {
            store.save_workflow(flow)?;
            self.status = Some(Status::Interrupted);
        } else if self.error.is_some() {
            // A role's failure stops the task before the Lead's next step.
            store.save_workflow(flow)?;
        } else if store.apply_pending_messages(flow)? {
            // The Lead starts again with the new messages.
        } else if let Some(question) = result.question {
            flow.feedback.clear();
            flow.action = Action::Ask {
                question: question.clone(),
            };
            store.save_workflow(flow)?;
            self.status = Some(Status::AwaitingInput(question));
        } else if result.terminal != Terminal::Completed {
            store.save_workflow(flow)?;
            self.status = Some(Status::Paused(
                crate::timeline::ProblemCause::Interrupted,
                "Execution stopped: The lead response was interrupted".into(),
            ));
        } else {
            flow.last_response = Some(result.text.clone());
            flow.feedback.clear();
            // A role that ends after the Lead's accepted finish still reports
            // before the task closes.
            let pending = self.pending(flow);
            if (result.finished && !pending) || store.is_standalone_chat(flow.task_id)? {
                self.status = Some(match store.finish_workflow(flow) {
                    Ok(()) => Status::Completed,
                    Err(error) => {
                        // The lead can change files after its finish call.
                        // Cleanup succeeded, so a rejected final commit must
                        // leave a resumable boundary, not a stale active run.
                        flow.feedback = error.to_string();
                        store.save_workflow(flow)?;
                        Status::paused(&error)
                    }
                });
            } else if pending {
                // The Lead wakes with the reports once no role is running,
                // including reports from roles that ended during its turn.
                flow.awaiting_roles = true;
                store.save_workflow(flow)?;
            } else {
                flow.action = Action::Ask {
                    question: result.text.clone(),
                };
                store.save_workflow(flow)?;
                self.status = Some(Status::AwaitingInput(result.text));
            }
        }
        Ok(())
    }

    fn direct_ended(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        result: Result<RunResult>,
    ) -> Result<()> {
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                self.idle(flow);
                store.save_workflow(flow)?;
                self.error = Some((error, None));
                return Ok(());
            }
        };
        self.idle(flow);
        let turn = flow.direct.take().context("The direct message was lost")?;
        let tx = store
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        storage::update_running(&tx, flow)?;
        // Read inside the transaction, so a Stop saved before it is kept.
        let interrupted = store::task(&tx, flow.task_id)?.state == TaskState::Interrupted;
        if !interrupted && !store::leased(&tx, flow.task_id)? {
            store::state(&tx, flow.task_id, turn.state)?;
        }
        tx.commit()?;
        self.status = Some(if interrupted || turn.state == TaskState::Interrupted {
            Status::Interrupted
        } else if result.terminal != Terminal::Completed {
            Status::Paused(
                crate::timeline::ProblemCause::Interrupted,
                "Execution stopped: The role response was interrupted".into(),
            )
        } else if turn.state == TaskState::Completed {
            Status::Completed
        } else {
            Status::AwaitingInput(match &flow.action {
                Action::Ask { question } => question.clone(),
                _ => String::new(),
            })
        });
        Ok(())
    }

    /// Once nothing runs: stop on a cancel, report a failure, or say why the
    /// task waits.
    fn finish(mut self, store: &mut Store, flow: &mut Workflow) -> Result<Status> {
        self.idle(flow);
        if self.cancelled(store, flow)? {
            flow.discard_queued();
            if store.task(flow.task_id)?.state == TaskState::Interrupted {
                store.save_workflow(flow)?;
            } else {
                store.cancel_workflow(flow)?;
            }
            return Ok(Status::Interrupted);
        }
        if let Some((error, limited)) = self.error.take() {
            if let Some(request) = limited {
                // The limit question is about the role, not the Lead.
                flow.action = Action::Model { request };
            }
            return failed(store, flow, self.catalog, &error);
        }
        if let Some(status) = self.status.take() {
            return Ok(status);
        }
        Ok(match &flow.action {
            Action::Ask { question } => Status::AwaitingInput(question.clone()),
            Action::Complete => Status::Completed,
            Action::Model { .. } => Status::Advanced,
        })
    }

    /// Answer a team tool call from the running Lead.
    fn lead_call(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        live: &mut Live,
        call: crate::role_tools::Call,
    ) -> Result<()> {
        let session = &mut live.session;
        match call.name.as_str() {
            crate::role_tools::TITLE => {
                // The first valid title is final; later calls succeed without
                // changing it so the lead has no reason to retry.
                let result = (|| -> Result<&str> {
                    let title: crate::role_tools::Title = serde_json::from_value(call.arguments)?;
                    ensure!(
                        !title.title.trim().is_empty(),
                        "The title must not be empty"
                    );
                    if flow.title.is_some() {
                        return Ok("The task already has a title; it stays unchanged.");
                    }
                    let mut next = flow.clone();
                    next.title = Some(title.title.trim().to_owned());
                    store.save_workflow(&mut next)?;
                    *flow = next;
                    Ok("Task title saved.")
                })();
                let success = result.is_ok();
                let message = match result {
                    Ok(message) => message.to_owned(),
                    Err(error) => error.to_string(),
                };
                session.role_result(&call.receipt, &message, success)
            }
            crate::role_tools::PLAN => {
                let result = serde_json::from_value::<crate::TaskPlan>(call.arguments)
                    .map_err(anyhow::Error::from)
                    .and_then(|plan| store.save_task_plan(flow.task_id, &plan));
                let success = result.is_ok();
                let message = result
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "Plan saved.".into());
                session.role_result(&call.receipt, &message, success)
            }
            crate::role_tools::HISTORY => {
                let result = serde_json::from_value::<crate::role_tools::History>(call.arguments)
                    .map_err(anyhow::Error::from)
                    .and_then(|query| query.read(store, flow.task_id));
                let success = result.is_ok();
                let text = result.unwrap_or_else(|error| error.to_string());
                session.role_result(&call.receipt, &text, success)
            }
            crate::role_tools::ASK => {
                let result = serde_json::from_value::<crate::role_tools::Ask>(call.arguments)
                    .map_err(anyhow::Error::from)
                    .and_then(|ask| {
                        // One round is no loop, whatever a provider let past the schema.
                        let rounds = ask.loop_rounds.filter(|rounds| *rounds >= 2);
                        Ok((ask.choices(&store.task(flow.task_id)?.workspace)?, rounds))
                    });
                let ((text, choices), rounds) = match result {
                    Ok(question) => question,
                    Err(error) => {
                        return session.role_result(&call.receipt, &error.to_string(), false)
                    }
                };
                flow.question_options = choices;
                flow.question_loop_rounds = rounds;
                flow.team_proposal = None;
                flow.last_response = Some(format!("{text}\n\n{}", flow.question_detail()));
                pause_for_user(
                    store,
                    flow,
                    session,
                    &call.receipt,
                    &text,
                    "Waiting for the user's answer.",
                )?;
                live.question = Some(text);
                live.finished = false;
                live.stopping = true;
                Ok(())
            }
            crate::role_tools::PROPOSE => {
                let result = serde_json::from_value::<super::Propose>(call.arguments.clone())
                    .map_err(anyhow::Error::from)
                    .and_then(|propose| {
                        propose.proposal(
                            &store.roles()?,
                            &store.task_crew_revision(flow.task_id)?.config,
                            self.catalog,
                        )
                    });
                let proposal = match result {
                    Ok(proposal) => proposal,
                    Err(error) => {
                        return session.role_result(&call.receipt, &error.to_string(), false)
                    }
                };
                let settings = proposal.settings();
                flow.question_options.clear();
                flow.question_loop_rounds = None;
                flow.team_proposal = Some(proposal);
                if let Some(auto) = flow.auto_team.as_mut() {
                    auto.rejected = false;
                }
                flow.last_response = Some(flow.question_detail());
                let asked = flow.proposal_question();
                let waiting = if flow.awaiting_team() {
                    "Waiting for the user to approve the team."
                } else {
                    "Waiting for the user. If they reply instead of approving, the roles were not added: continue with the current team, or propose again if the reply asks for it."
                };
                pause_for_user(
                    store,
                    flow,
                    session,
                    &call.receipt,
                    asked,
                    &format!("{settings}\n{waiting}"),
                )?;
                live.question = Some(asked.into());
                live.finished = false;
                live.stopping = true;
                Ok(())
            }
            crate::role_tools::FINISH => {
                // A finish that cannot close the task yet is not refused: the
                // Lead repeats refusals to the user. While the user's newer
                // message waits, it hears what any finish hears; it cannot see
                // that message yet, and the message starts its next turn.
                let later = if store.pending_messages(flow.task_id)? != 0 {
                    Some(FINISHED)
                } else {
                    self.pending(flow).then(|| {
                        if self.busy(flow) {
                            FINISH_WHILE_WORKING
                        } else {
                            FINISH_BEFORE_REPORTS
                        }
                    })
                };
                if let Some(noted) = later {
                    live.finished = false;
                    return live.session.role_result(&call.receipt, noted, true);
                }
                let result = (|| {
                    let finish: crate::role_tools::Finish = serde_json::from_value(call.arguments)?;
                    finish.suggestion()
                })();
                live.finished = result.is_ok();
                flow.next_instruction = result.as_ref().ok().cloned().flatten();
                let message = result
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| FINISHED.into());
                live.session
                    .role_result(&call.receipt, &message, live.finished)
            }
            _ => {
                live.finished = false;
                flow.next_instruction = None;
                let crew = store.task_crew_revision(flow.task_id)?;
                // A team the user switched to mid-turn takes the Lead's calls.
                crate::task_team::seat_team(flow, &crew);
                let request = match role_request(&crew, flow, &call) {
                    Ok(request) => request,
                    Err(error) => {
                        return live
                            .session
                            .role_result(&call.receipt, &error.to_string(), false)
                    }
                };
                let role = crew
                    .config
                    .role(&request.role)
                    .map_or_else(|_| request.role.clone(), |r| r.name.clone());
                if request.purpose == Purpose::Work && (self.writing() || !flow.queued.is_empty()) {
                    flow.queued.push(QueuedCall {
                        previous: None,
                        request,
                        parent: live.id(),
                    });
                    store.save_workflow(flow)?;
                    let message =
                        format!("{role} starts once the current file changes are done. {STARTED}");
                    return live.session.role_result(&call.receipt, &message, true);
                }
                match self.start_role(store, flow, request, live.id(), None)? {
                    Ok(id) => {
                        let message = format!("Started {role} (attempt_id={id}). {STARTED}");
                        live.session.role_result(&call.receipt, &message, true)
                    }
                    // The user answers a limit question or decides about the
                    // changed files before the Lead goes on; its turn ends on
                    // its own, so its session stays.
                    Err(report) if self.error.is_some() => {
                        live.stopping = true;
                        live.session.pause_for_question(&call.receipt, &report)
                    }
                    Err(report) => live.session.role_result(&call.receipt, &report, false),
                }
            }
        }
    }
}
