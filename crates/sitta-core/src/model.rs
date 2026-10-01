use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelId {
    pub provider: String,
    pub account: String,
    pub product: String,
    pub model: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Billing {
    Subscription,
    Api,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Assignment {
    pub model: ModelId,
    /// None preserves historical records; new execution requires a resolved selection.
    #[serde(default)]
    pub selection: Option<crate::ExecutionSelection>,
    pub role: String,
    pub billing: Billing,
    pub writes_workspace: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    Ready,
    Running,
    Stopping,
    Waiting,
    Blocked,
    Interrupted,
    Completed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: i64,
    pub request: String,
    pub workspace: PathBuf,
    pub state: TaskState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Succeeded,
    Failed,
    Fallback,
    Cancelled,
}

/// Evidence must come from a trusted adapter/supervisor, never model text.
/// A provider turn completion or a vanished PGID alone is not sufficient.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StopEvidence {
    pub provider_finished: bool,
    pub owned_processes_stopped: bool,
    pub external_writers_stopped: bool,
    pub detail: String,
}
impl StopEvidence {
    pub fn confirmed(&self) -> bool {
        self.provider_finished
            && self.owned_processes_stopped
            && self.external_writers_stopped
            && !self.detail.trim().is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attempt {
    pub id: i64,
    pub task_id: i64,
    pub assignment: Assignment,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub last_seq: i64,
    pub outcome: Option<Outcome>,
    pub stop_requested: Option<Outcome>,
    pub stop: Option<StopEvidence>,
    pub reason: String,
    pub previous_attempt: Option<i64>,
    pub previous_seq: Option<i64>,
    pub input_checkpoint: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Progress {
    pub completed: Vec<String>,
    pub remaining: Vec<String>,
    pub constraints: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: i64,
    pub task_id: i64,
    pub attempt_id: Option<i64>,
    pub seq: Option<i64>,
    pub created_ms: i64,
    pub workspace_revision: String,
    pub progress: Progress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostBasis {
    Reported,
    Estimated,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cost {
    pub currency: String,
    pub micros: i64,
    pub basis: CostBasis,
}

/// Cumulative counters for ONE stable provider meter within an attempt.
/// Multiple calls/meters are separate rows; updates replace, never sum, a meter.
/// Cached/reasoning tokens are details, not additions to input/output totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub meter: String,
    pub model: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    #[serde(default)]
    pub cache_creation_input_tokens: Option<i64>,
    pub reasoning_output_tokens: Option<i64>,
    pub cost: Option<Cost>,
    /// True only when the provider closes this meter with a final report.
    pub is_final: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckResult {
    pub command: Vec<String>,
    pub exit_code: i32,
}

/// The execution layer runs these checks independently of the implementing model.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Verification {
    pub checkpoint_id: i64,
    pub workspace_revision: String,
    pub verifier: String,
    pub checks: Vec<CheckResult>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttemptReport {
    pub attempt: Attempt,
    pub usage: Vec<Usage>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TokenSubtotal {
    /// Known subtotal of provider-reported meters, not evidence that hidden calls were observed.
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub incomplete: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskReport {
    pub task: Task,
    pub attempts: Vec<AttemptReport>,
    pub tokens: TokenSubtotal,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Handoff {
    pub task: Task,
    pub checkpoint: Option<Checkpoint>,
    pub previous_attempt: Option<Attempt>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub id: i64,
    pub attempt_id: Option<i64>,
    pub at_ms: i64,
    pub kind: String,
    pub data: serde_json::Value,
}

/// Kernel-observed identity. A PID alone is never sufficient after restart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: i32,
    pub started_seconds: u64,
    pub started_microseconds: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessPhase {
    Preparing,
    Registered,
    Running,
    NeverExecuted,
    GroupStopped,
}

/// One launch per admitted attempt. Arguments, environment and output are not logged.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessRecord {
    pub attempt_id: i64,
    pub phase: ProcessPhase,
    pub leader: Option<ProcessIdentity>,
    pub members: Vec<ProcessIdentity>,
    pub exit_code: Option<i32>,
    pub exit_signal: Option<i32>,
}
