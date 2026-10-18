use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The admitted purpose of one model call; role names grant no permissions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Work,
    Review,
    ReadOnly,
    /// Historical read-only follow-up purpose. New follow-ups use normal call purposes.
    FollowUp,
}
impl Purpose {
    pub(crate) fn of(kind: crate::RoleKind) -> Self {
        match kind {
            crate::RoleKind::Work => Self::Work,
            crate::RoleKind::Review => Self::Review,
            crate::RoleKind::ReadOnly => Self::ReadOnly,
        }
    }
}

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
    /// Missing only in historical or direct low-level assignments.
    #[serde(default)]
    pub purpose: Option<Purpose>,
    pub model: ModelId,
    /// None preserves historical records; new execution requires a resolved selection.
    #[serde(default)]
    pub selection: Option<crate::ExecutionSelection>,
    /// Filled from the task's pinned crew execution on admission. None is retained for
    /// historical unbound tasks; callers may supply a revision to reject drift.
    #[serde(default)]
    pub team: Option<crate::ExecutionBinding>,
    pub role: String,
    pub billing: Billing,
    pub writes_workspace: bool,
}
impl Assignment {
    fn saved_purpose(&self) -> Option<Purpose> {
        // Old writable attempts were work calls. Preserve their conversation
        // reuse without treating historical read-only evidence as a review.
        self.purpose
            .or_else(|| self.writes_workspace.then_some(Purpose::Work))
    }

    pub(crate) fn same_execution(&self, other: &Self) -> bool {
        self.model == other.model
            && self.role == other.role
            && self.team == other.team
            && self.billing == other.billing
            && self.writes_workspace == other.writes_workspace
            && self.saved_purpose() == other.saved_purpose()
            && self.selection.as_ref().map(|s| &s.effort)
                == other.selection.as_ref().map(|s| &s.effort)
            && self.selection.as_ref().map(|s| s.preferences.speed)
                == other.selection.as_ref().map(|s| s.preferences.speed)
    }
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
    /// Pinned execution for any crew. The legacy `team` field name is retained
    /// in stored records and the wire protocol; historical tasks can remain unbound.
    #[serde(default)]
    pub team: Option<crate::ExecutionRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileIdentity {
    pub device: u64,
    pub inode: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitWorkspacePhase {
    Preparing,
    Prepared,
    Ready,
}

/// Git's linked-worktree storage. HEAD and index are private; objects, ordinary
/// refs, configuration and remotes are shared with the source repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitWorktree {
    pub git_directory: PathBuf,
    pub common_directory: PathBuf,
    pub common_identity: FileIdentity,
    pub git_file_identity: FileIdentity,
    /// Initially created branch. Empty for historical snapshot worktrees.
    #[serde(default)]
    pub branch: String,
}

/// A linked Git worktree on a task branch starting at source_head.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitWorkspace {
    pub task_id: i64,
    pub source: PathBuf,
    pub directory: PathBuf,
    pub source_head: String,
    #[serde(default)]
    pub base_branch: Option<String>,
    /// Exact starting branch ref; absent in historical records.
    #[serde(default)]
    pub base_reference: Option<String>,
    pub initial_revision: Option<String>,
    pub phase: GitWorkspacePhase,
    pub directory_identity: FileIdentity,
    pub git_identity: Option<FileIdentity>,
    /// None for historical independent snapshots; retained without conversion.
    #[serde(default)]
    pub worktree: Option<GitWorktree>,
    pub owner_token: String,
}

/// A local or cached remote branch a new task can start from. The default is
/// origin/HEAD, then the configured local default, main/master, or current branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitBranch {
    pub name: String,
    /// Unambiguous selection value, even when a tag or another ref shares a name.
    pub reference: String,
    pub commit: String,
    pub current: bool,
    pub default: bool,
}

/// What a new worktree task would start from, read without hooks, filters,
/// fsmonitor or network access. Uncommitted paths are not copied into a new
/// worktree; the count lets the host say so before the task is created.
/// It includes the parent repository's index/worktree and submodule HEAD
/// changes, but excludes changes inside submodule working directories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSourceSummary {
    pub branches: Vec<GitBranch>,
    pub truncated: bool,
    pub uncommitted: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitDiff {
    pub files: Vec<crate::FileChange>,
    pub baseline_commit: String,
    pub workspace_revision: String,
    pub patch: Vec<u8>,
    pub total_bytes: u64,
    pub truncated: bool,
}

/// Historical fixed-publisher data, retained only to decode saved publications.
/// No current status calculation or execution uses this record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDeliveryStatus {
    pub task_id: i64,
    pub workspace: PathBuf,
    pub task_branch: String,
    pub branch: Option<String>,
    pub head_commit: String,
    pub baseline_commit: String,
    pub workspace_revision: String,
    /// Fingerprint of local status and index entries, including index flags.
    pub git_revision: String,
    pub changes: Vec<GitFileStatus>,
    pub operation_in_progress: bool,
}

/// Native porcelain status: index/worktree XY, with '.' for unchanged and
/// '??' for an untracked file. Rename detection is disabled (delete + add).
/// A staged removal and untracked replacement can share the same path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFileStatus {
    pub path: PathBuf,
    pub status: String,
    pub conflicted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Succeeded,
    Failed,
    Fallback,
    Cancelled,
}

/// The scope of a stop receipt. Missing scope in historical records retains
/// the old requirement to confirm every external writer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopScope {
    #[default]
    AllWriters,
    OwnedProcesses,
}

/// Evidence must come from a trusted adapter/supervisor, never model text.
/// A provider turn completion or a vanished PGID alone is not sufficient.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StopEvidence {
    #[serde(default)]
    pub scope: StopScope,
    pub provider_finished: bool,
    pub owned_processes_stopped: bool,
    pub external_writers_stopped: bool,
    pub detail: String,
}
impl StopEvidence {
    pub fn confirmed(&self) -> bool {
        self.provider_finished
            && self.owned_processes_stopped
            && (self.scope == StopScope::OwnedProcesses || self.external_writers_stopped)
            && !self.detail.trim().is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attempt {
    pub id: i64,
    pub task_id: i64,
    /// Display name captured on admission; absent in historical records.
    #[serde(default)]
    pub account_label: Option<String>,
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
    #[serde(default)]
    pub team: Option<crate::ExecutionRef>,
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

/// The model's assessment of a task that does not need another executable check.
/// This is attributed narrative evidence, never a process result or test pass.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assessment {
    pub summary: String,
    pub evidence: String,
    pub limitations: Vec<String>,
}
impl Assessment {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.summary.trim().is_empty() && !self.evidence.trim().is_empty(),
            "completion requires a result and task-specific evidence"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelAssessment {
    pub attempt_id: i64,
    pub assessment: Assessment,
}

/// Completion evidence bound to the current task artifacts. Command results and
/// a model's assessment remain separate so callers cannot present one as the other.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Verification {
    pub checkpoint_id: i64,
    pub workspace_revision: String,
    pub verifier: String,
    pub checks: Vec<CheckResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assessment: Option<ModelAssessment>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttemptReport {
    #[serde(default)]
    pub speed_observations: Vec<crate::SpeedObservation>,
    pub attempt: Attempt,
    pub usage: Vec<Usage>,
    /// Observed outer turn requests submitted by Sitta, not provider-internal
    /// inference/tool calls. Missing historical counters or uncertain transport
    /// failures remain unknown; admitting an attempt alone is not a submission.
    #[serde(default)]
    pub submitted_turns: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TokenSubtotal {
    /// Known subtotal of provider-reported meters, not evidence that hidden calls were observed.
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub incomplete: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderTokenSubtotal {
    pub provider: String,
    pub tokens: TokenSubtotal,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskReport {
    pub task: Task,
    /// These meters cover provider model execution, excluding charges from
    /// user-configured external services. Unknown external charges are not zero.
    #[serde(default)]
    pub external_service_costs_included: bool,
    /// Account names at task creation, never backfilled from current settings.
    #[serde(default)]
    pub account_labels: Vec<crate::AccountLabel>,
    pub attempts: Vec<AttemptReport>,
    /// Provider token units remain separate. Providers with missing observations
    /// retain an incomplete subtotal; tasks with no model attempts have none.
    pub tokens: Vec<ProviderTokenSubtotal>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Handoff {
    pub task: Task,
    pub checkpoint: Option<Checkpoint>,
    pub previous_attempt: Option<Attempt>,
    /// Load shared configuration once for the handoff, not into every event.
    #[serde(default)]
    pub team: Option<crate::ExecutionSnapshot>,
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

/// The flattened representation keeps existing attempt process records readable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProcessOwner {
    Attempt { attempt_id: i64 },
    Command { command_id: i64 },
}

/// One launch per admitted execution. Arguments, environment and output are not stored here.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessRecord {
    #[serde(flatten)]
    pub owner: ProcessOwner,
    pub phase: ProcessPhase,
    pub leader: Option<ProcessIdentity>,
    pub members: Vec<ProcessIdentity>,
    pub exit_code: Option<i32>,
    pub exit_signal: Option<i32>,
}

/// A proposed local invocation. The execution layer authorizes it separately.
/// `directory` is relative to the task workspace; no shell is inserted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRequest {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub directory: PathBuf,
}

/// Trusted permission decision for this invocation, never supplied by model text.
/// This authorizes execution; it is not an OS sandbox or a command classifier.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandPermission {
    pub policy_revision: String,
    pub allowed: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandRun {
    /// Display attribution captured at admission; absent in older records.
    #[serde(default)]
    pub after_attempt_id: Option<i64>,
    pub id: i64,
    pub task_id: i64,
    /// Publication commands never count as artifact verification.
    #[serde(default)]
    pub publication: Option<PublicationCommand>,
    pub request: CommandRequest,
    pub working_directory: PathBuf,
    pub policy_revision: String,
    pub permission_reason: String,
    pub input_checkpoint: i64,
    pub input_revision: String,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub outcome: Option<Outcome>,
    pub stop_requested: Option<Outcome>,
    pub stop: Option<StopEvidence>,
    pub process: Option<ProcessRecord>,
    pub final_revision: Option<String>,
}

/// Historical fixed-runner request retained for saved records and migration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicationRequest {
    pub remote: String,
    pub base: String,
    pub commit_message: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PublicationStep {
    Inspect,
    Stage,
    Commit,
    Push,
    CreatePullRequest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublicationCommand {
    pub publication_id: i64,
    pub step: PublicationStep,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublishedPullRequest {
    pub number: u64,
    pub url: String,
    pub state: String,
    pub head_commit: String,
    pub base: String,
}

/// A provider-observed native command result, separate from model prose.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PullRequestObservation {
    pub tool_id: i64,
    pub attempt_id: i64,
    pub observed_ms: i64,
    #[serde(flatten)]
    pub pr: PublishedPullRequest,
}

/// Historical fixed-runner observations and grants; never replayed as execution.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitPublication {
    pub id: i64,
    pub task_id: i64,
    pub verification_id: i64,
    pub request: PublicationRequest,
    pub review: GitDeliveryStatus,
    pub tree: String,
    pub remote_url: String,
    pub repository: String,
    pub commit: Option<String>,
    pub committed_review: Option<GitDeliveryStatus>,
    pub pull_request: Option<PublishedPullRequest>,
    pub cancelled: bool,
    pub last_error: Option<String>,
    #[serde(default)]
    pub permission: Option<CommandPermission>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// A bounded tail of raw bytes. Display with lossy UTF-8 decoding if necessary.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandOutput {
    pub bytes: Vec<u8>,
    pub total_bytes: i64,
    pub closed: bool,
}
impl CommandOutput {
    pub fn truncated(&self) -> bool {
        self.total_bytes > self.bytes.len() as i64
    }
}

/// Fresh execution-layer evidence for work outside the owned process group.
/// Exit code zero cannot establish this. The default deliberately remains unknown.
#[derive(Clone, Debug, Default)]
pub struct CommandStop {
    pub scope: StopScope,
    pub command_id: Option<i64>,
    pub external_writers_stopped: bool,
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_scope_preserves_historical_evidence_and_never_claims_external_cleanup() {
        let old = serde_json::json!({"provider_finished":true,"owned_processes_stopped":true,"external_writers_stopped":false,"detail":"provider and owned processes stopped"});
        let mut proof: StopEvidence = serde_json::from_value(old).unwrap();
        assert_eq!(proof.scope, StopScope::AllWriters);
        assert!(!proof.confirmed());
        proof.scope = StopScope::OwnedProcesses;
        assert!(proof.confirmed());
        assert!(!proof.external_writers_stopped);
        proof.owned_processes_stopped = false;
        assert!(!proof.confirmed());
        proof.owned_processes_stopped = true;
        proof.provider_finished = false;
        assert!(!proof.confirmed());
    }

    #[test]
    fn execution_identity_preserves_legacy_work_but_separates_readonly_and_review() {
        let old: Assignment = serde_json::from_value(serde_json::json!({
            "model":{"provider":"p","account":"a","product":"s","model":"m"},
            "role":"lead", "billing":"Subscription", "writes_workspace":true
        }))
        .unwrap();
        let mut new = old.clone();
        new.purpose = Some(Purpose::Work);
        assert!(old.same_execution(&new));
        new.writes_workspace = false;
        new.purpose = Some(Purpose::ReadOnly);
        let mut review = new.clone();
        review.purpose = Some(Purpose::Review);
        assert!(!new.same_execution(&review));
        review.purpose = None;
        assert!(!new.same_execution(&review));
    }
}

/// Optional public model claims in the task journal. These are not verification
/// results or role evidence, even when a fact cites a check or another artifact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkNote {
    Fact {
        text: String,
        references: Vec<String>,
    },
    Question {
        text: String,
        target: String,
    },
    Concern {
        text: String,
    },
}
/// Stable task-local reference with its original author and execution attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedNote {
    pub id: i64,
    pub attempt_id: i64,
    pub role: String,
    pub note: WorkNote,
}
