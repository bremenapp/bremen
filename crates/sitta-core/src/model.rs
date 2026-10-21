use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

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
    #[serde(default, rename = "team")]
    pub crew: Option<crate::CrewBinding>,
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
            && self.crew == other.crew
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
    /// Pinned execution for any crew. The stored and wire field name stays `team`;
    /// historical tasks can remain unbound.
    #[serde(default, rename = "team")]
    pub crew: Option<crate::CrewRef>,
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
    /// Why refreshing the starting branch failed; source_head is then the
    /// local commit, which may be behind the remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_error: Option<String>,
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
    #[serde(default, rename = "team")]
    pub crew: Option<crate::CrewRef>,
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
    /// The latest request's prompt, cache included, and the model's context
    /// window, when the provider reports them. Not cumulative.
    #[serde(default)]
    pub context_tokens: Option<i64>,
    #[serde(default)]
    pub context_window: Option<i64>,
}

/// How one outer turn's input was composed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptShape {
    /// The rules and the whole task data, sent when an attempt starts.
    Full,
    /// A resumed conversation receives only the pieces that changed since its
    /// earlier turns, plus a line saying the rest still applies.
    Delta,
    /// A same-attempt turn: the changed assignment, plan and notes.
    Continuation,
    /// Lead conversation prose written from an accepted decision.
    Conversation,
}

/// Sitta's share of one outer turn's input, measured as sent. The CLI adds its
/// own system context and tool output on top, and bytes are not tokens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptInput {
    /// Outer turn within the attempt, counted from 1.
    pub turn: u64,
    pub shape: PromptShape,
    /// Bytes of the message this turn sent.
    pub total_bytes: u64,
    /// Bytes of the rules Sitta handed to the CLI's session-level instructions
    /// when this attempt opened or resumed its conversation (the Claude system
    /// prompt, the Codex developer instructions, the Antigravity rule file).
    /// Recorded on the attempt's first turn only; later turns of the same
    /// process hand over nothing more.
    #[serde(default)]
    pub session_bytes: u64,
    /// JSON-encoded bytes of each sent piece; the remainder is the envelope.
    pub pieces: BTreeMap<String, u64>,
    /// Pieces the resumed conversation already held, so this turn left them out.
    #[serde(default)]
    pub omitted: Vec<String>,
    /// Digest of each stable piece as the conversation holds it after this
    /// turn, whether sent now or earlier. Later resumed turns compare against it.
    #[serde(default)]
    pub held: BTreeMap<String, String>,
    /// The provider resumed an earlier attempt's conversation of this execution.
    pub resumed: bool,
    /// The call went to the configured orchestrator role.
    pub lead: bool,
    /// None for a conversation call, which has no work purpose.
    pub purpose: Option<Purpose>,
    /// The call answers a rejected proposal.
    pub decision_repair: bool,
    /// Shared notes around this turn. Zero for records made before notes were
    /// measured and for a task that holds none.
    #[serde(default)]
    pub notes: NoteInput,
}

/// How this turn used the task's shared notes, counted when it was sent. The
/// notes a role writes in its answers are counted per attempt in the report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteInput {
    /// Notes the task held when this turn was sent.
    pub held: u64,
    /// Note references this call carried: the lead's selection, which a
    /// same-attempt continuation inherits and counts again.
    pub selected: u64,
    /// Notes this turn delivered, selected or recent.
    pub sent: u64,
    /// JSON-encoded bytes of the delivered notes array, zero when none went
    /// out. The `shared_notes` piece adds its envelope on top.
    pub bytes: u64,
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
    /// What Sitta sent in each outer turn, in turn order. Historical attempts
    /// have no records.
    #[serde(default)]
    pub inputs: Vec<PromptInput>,
    /// Observed outer turn requests submitted by Sitta, not provider-internal
    /// inference/tool calls. Missing historical counters or uncertain transport
    /// failures remain unknown; admitting an attempt alone is not a submission.
    #[serde(default)]
    pub submitted_turns: Option<u64>,
    /// Shared notes this attempt's accepted decisions wrote.
    #[serde(default)]
    pub notes_written: u64,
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
/// Outer model calls Sitta sent for the task, counted from saved prompt inputs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSubtotal {
    /// Calls to the configured orchestrator role.
    pub lead: u64,
    /// Calls to every other role.
    pub worker: u64,
    /// Calls that answered a rejected proposal.
    pub repairs: u64,
    /// Calls that resumed an earlier attempt's conversation.
    pub resumed: u64,
    /// An attempt sent turns, or may have, without saved inputs, as before
    /// inputs were measured. The counts are then a subtotal.
    pub incomplete: bool,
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
    #[serde(default)]
    pub calls: CallSubtotal,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Handoff {
    pub task: Task,
    pub checkpoint: Option<Checkpoint>,
    pub previous_attempt: Option<Attempt>,
    /// Load shared configuration once for the handoff, not into every event.
    #[serde(default, rename = "team")]
    pub crew: Option<crate::CrewRevision>,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublishedPullRequest {
    pub number: u64,
    pub url: String,
    pub state: String,
    pub head_commit: String,
    pub base: String,
    /// Present only when the observed command output carried them.
    pub title: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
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
