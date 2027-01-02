// The Native contract: host replies and the screen data inside them. Each
// schema is the single definition of its wire shape (see schema.ts); the
// comments say what the data means for screens. Display facts are observations;
// they never authorize execution or replace the revisioned actions in
// ControlSnapshot.
import {
  arr,
  bool,
  int,
  isTrue,
  json,
  lit,
  nullable,
  num,
  obj,
  oneOf,
  optional,
  record,
  str,
  type Infer,
  type JSONValue,
} from "./schema";
import { PullRequestJob, WorkspaceLocation, WorkspaceRestoreStatus } from "./workspace";
import {
  ClientConfiguration,
  AccountLabel,
  AccountUse,
  ProviderConnectionInfo,
  CLIConnectionProgress,
  SignInProgress,
} from "./connections";
import { ThreadBatch } from "./thread";
import {
  ExecutionReference,
  ModelIdentity,
  RoleReference,
  RoleSymbol,
  Speed,
  Effort,
  ModelCapability,
} from "./roles";

export * from "./roles";
export * from "./thread";
export * from "./connections";
export * from "./workspace";
export * from "./terminal";

// can_continue permits continue_to_100 only for a Bremen cap with a known,
// unexpired reset. A provider limit cannot be bypassed. Continue-to-100 applies
// only to this task/model/window/reset. Credit checks use this model's
// provider/account permission; the UI must not infer it from a sibling account.
// waiting describes an explicit wait in the current app session; restart does
// not resume it. Displayed usage below the limit does not clear this question or
// a provider rejection. Retrying checks execution eligibility again; waiting
// remains an explicit option.
export const LimitQuestion = obj({
  window: optional(str),
  can_continue: bool,
  role: str,
  model: ModelIdentity,
  effort: optional(Effort),
  resets_ms: int,
  reason: str,
  models: arr(ModelCapability),
  waiting: bool,
  // The stopped model was chosen for this task alone; a new default account
  // would not move the role, so the card does not offer one.
  chosen_for_task: optional(bool),
});
export type LimitQuestion = Infer<typeof LimitQuestion>;

// Another task waiting on a limit with the same cause (the same provider,
// account and window), which the limit card's answer can also go to. A switch
// reaches one stopped on the same model whose models include the chosen one;
// every other waits for its reset, unless it already does.
export const SameCauseLimit = obj({
  task_id: int,
  title: str,
  model: ModelIdentity,
  models: arr(ModelIdentity),
  resets_ms: int,
  waiting: bool,
  chosen_for_task: optional(bool),
});
export type SameCauseLimit = Infer<typeof SameCauseLimit>;

export const ProcessOwner = obj({ attempt_id: int });
export type ProcessOwner = Infer<typeof ProcessOwner>;

// pending.kind == "codex_user_input" preserves the official questions in
// detail.params. Send {answers:{questionID:{answers:[text]}}} using the same
// respondElicitation envelope. No selection or timer supplies an answer.
// For pending.kind == "mcp_elicitation", detail.params preserves serverName,
// message and mode. Form modes carry requestedSchema (properties/required);
// URL mode carries url/elicitationId. Render provider text as untrusted content.
// Submit respondElicitation with the current session, revision and prompt id.
// Accept sends only entered fields; do not fill defaults as implicit consent.
// Decline omits content. Task cancellation is handled by core termination.
// Invalid fields keep the prompt pending; stale/replayed responses are rejected.
// Form answers stay in memory and are not persisted in task history.
export type ElicitationDecision = "accept" | "decline";

// Platform choices (detail.choices: [{label, response}]) are not preselected.
// Echo response through respondNative. detail.request (ApprovalRequest) says
// what an approval asks; read it, not detail.params. Choices carry
// turn/session grants or decline through this contract. A permission decline has empty permissions, without a
// decision string. Question kinds use respondElicitation instead:
// codex_user_input answers by question ID, claude_user_input by the exact
// question text. Both retain params. detail.pushes is true for one plain
// `git push` or `gh pr create`, which respondNative's forTask may allow for
// the rest of the task.
export const ApprovalPrompt = obj({ id: int, kind: str, detail: json });
export type ApprovalPrompt = Infer<typeof ApprovalPrompt>;

// What an approval asks the user to allow, as the core reads it from the
// provider's params; the thread's record of the answer keeps the same lines
// joined on one line. kind is a command, a file change, access (paths or
// network), or another tool. Each line is an access kind or tool name, such as
// "write" or "WebFetch", and its target; a command is one line with no kind and
// runs in cwd when the provider names it. kind or target can be empty. input is
// the tool's whole input as JSON when no line names what the tool acts on.
export const ApprovalRequest = obj({
  kind: lit("command", "file", "access", "tool"),
  lines: arr(obj({ kind: str, target: str })),
  cwd: nullable(str),
  reason: nullable(str),
  input: nullable(str),
});
export type ApprovalRequest = Infer<typeof ApprovalRequest>;

export const QuestionOption = obj({
  label: str,
  description: str,
  recommended: bool,
  // A workspace-relative file that shows this choice; the host checked it exists.
  preview: optional(str),
});
export type QuestionOption = Infer<typeof QuestionOption>;

// A role in a team proposal: a saved role (`role` set) or a new one the Lead
// invented, saved to the library only when the user approves.
// A saved role carries its own model, or the connected model the Lead gave it
// for this task. A new role carries the connected model the Lead gave it, or
// null when the Lead named none, and the user picks one. Rows start from these
// values.
export const ProposedRole = obj({
  role: nullable(RoleReference),
  name: str,
  instructions: str,
  symbol: RoleSymbol,
  model: nullable(ModelIdentity),
  effort: nullable(Effort),
  reason: str,
});
export type ProposedRole = Infer<typeof ProposedRole>;
export const TeamProposal = obj({ roles: arr(ProposedRole) });
export type TeamProposal = Infer<typeof TeamProposal>;

export const RoleIdentity = obj({ id: str, name: str, symbol: RoleSymbol });
export type RoleIdentity = Infer<typeof RoleIdentity>;

// unresponsive: the local CLI never answered a session-start request, before
// any model request, so the network is not involved. It is retried like disconnected.
// kept_exiting and kept_not_responding: the connection retry gave up after its
// automatic resumes, because the account answered but the CLI kept ending
// without a completed turn (kept_exiting) or kept not answering its session
// start (kept_not_responding). Neither is retried automatically. Both are saved
// with the task, so they survive a restart; the failure's own text, in the
// worker's status, does not.
export const LeadStopReason = lit(
  "signed_out", "disconnected", "unresponsive", "kept_exiting", "kept_not_responding", "other",
);
export type LeadStopReason = Infer<typeof LeadStopReason>;

export const RunningCommandData = obj({
  // Match CommandRecord.id within the branch for attempt_id.
  record_id: str,
  attempt_id: int,
  role: optional(RoleIdentity),
  command: str,
  directory: str,
  // First observed start in Unix milliseconds; nil for older saved commands.
  started_ms: optional(int),
});
export type RunningCommandData = Infer<typeof RunningCommandData>;

export const RunningRoleData = obj({ attempt_id: int, role: optional(RoleIdentity), started_ms: int });
export type RunningRoleData = Infer<typeof RunningRoleData>;
// A work call waiting for the role that is changing files; it has no attempt yet.
export const QueuedRoleData = obj({ role: optional(RoleIdentity), instructions: str });
export type QueuedRoleData = Infer<typeof QueuedRoleData>;

// How a push ended. behind: the remote has commits the branch lacks (fetch
// first, non-fast-forward or a stale lease). rejected: the remote, its hook or
// Bremen's push guard refused the ref. no_remote: the repository has no remote
// and the push named none. detached: HEAD is on no branch and the push named
// no refspec. other: any other failure, such as a branch with no upstream.
// remote is Git's "To" destination without its account or query, and branch
// the first pushed ref's name on the remote; each is nil when Git printed
// none, as after a failure before connecting or a quiet push. text is Git's
// error lines, masked like diagnostics (accounts, tokens and the home folder)
// and at most 300 characters; nil on ok. at_ms is when the push ended. A dry
// run or help is not recorded.
export const PushResult = obj({
  outcome: lit("ok", "behind", "rejected", "no_remote", "detached", "other"),
  remote: nullable(str),
  branch: nullable(str),
  text: nullable(str),
  at_ms: int,
});
export type PushResult = Infer<typeof PushResult>;

// Revisions identify accepted actions. Display evidence cannot authorize execution.
// Store-backed fields share a read transaction; runtime state comes from the live worker.
// A task branch Merge into main brought into its starting branch. commit:
// the starting branch's commit after the merge. rebased: the branch went onto
// a starting branch that had moved on, so the roles' tests ran on an older
// base. continued: the next message started a new branch.
export const LocalMerge = obj({
  base: str,
  commit: str,
  rebased: bool,
  merged_ms: int,
  continued: bool,
});
export type LocalMerge = Infer<typeof LocalMerge>;
export const ControlSnapshot = obj({
  session: str,
  revision: int,
  workflow_revision: int,
  running: bool,
  // A live worker is waiting on official account/usage metadata, without model
  // calls. Stop/quit interrupts the wait. No automatic retry after app restart,
  // uncertain input delivery, sign-out or unconfirmed cleanup.
  retrying_connection: optional(bool),
  connection_retry_at_ms: optional(int),
  // A live run's model request failed and goes again at `at_ms`: Claude Code
  // retries after an API error, and Bremen resends a turn Codex rejected as
  // overloaded. `at_ms` is null while Codex retries a failed response stream
  // itself, which gives no time. `provider` names the retrying attempt's
  // provider. The earliest wait of the task's attempts, a retry without a time
  // first; null once the request goes again or the run ends.
  request_retry: optional(obj({ provider: str, at_ms: nullable(int) })),
  cancelling: bool,
  recovering: bool,
  recovery: nullable(ProcessOwner),
  // Saved commands or observed surviving processes and paths for the blocked
  // owner. Display facts never count as cleanup evidence.
  recovery_detail: nullable(json),
  // Saved checkpoint that needs explicit acceptance of external file changes.
  workspace_conflict: nullable(int),
  pending: nullable(ApprovalPrompt),
  status: nullable(str),
  // Pending native request (or Lead question) uses the task's pinned role identity.
  requesting_role: optional(RoleIdentity),
  // Requests behind the displayed request, excluding the displayed one.
  queued_requests: optional(int),
  // A reply retired before the CLI collected it. Never resend it.
  undelivered_request: optional(int),
  // Original role attempt of a saved direct message waiting to start again.
  retry_direct: optional(int),
  running_commands: optional(arr(RunningCommandData)),
  // Role calls working beside the Lead, oldest first. Each is stoppable on its
  // own; the Lead is not. Work calls behind a writer are queued_roles.
  running_roles: optional(arr(RunningRoleData)),
  // Role calls asked to stop, alone or with the task, that have not ended;
  // their rows say Stopping… until they end.
  stopping_roles: optional(arr(int)),
  queued_roles: optional(arr(QueuedRoleData)),
  // While the task works, the steps of the Lead's plan that name a role and
  // are neither done nor running, less roles with a queued call; instructions
  // is the step's text.
  planned_roles: optional(arr(QueuedRoleData)),
  // Role calls whose connection dropped (E64): one still waiting has
  // retry_at_ms; one that went on names the attempt it continued in, and
  // whether that started over with the same instructions.
  offline_roles: optional(arr(obj({
    attempt_id: int, since_ms: int, retry_at_ms: nullable(int), continued_in: nullable(int), restarted: bool,
  }))),
  // Machine account/transport evidence; nil while running or after a normal stop.
  // Set while retrying_connection, naming what the retry waits out. When the
  // retry gives up on a CLI that kept failing while its account answered, it
  // reads kept_exiting or kept_not_responding.
  lead_stop_reason: optional(LeadStopReason),
  // The saved text of the Lead failure behind lead_stop_reason, as the CLI or
  // the connection check gave it, without Bremen's framing; null with no
  // reason or no saved text. It survives a restart, unlike status. A sign-out
  // or give-up keeps the text of the failure before it, never an account
  // check's. Show this, not status, for kept_exiting and kept_not_responding.
  lead_stop_detail: optional(str),
  // With signed_out, the account the Lead ran on; Reconnect checks it. Once
  // that account passes a check after the stop, both read null and the task
  // shows an ordinary Resume.
  lead_account: nullable(str),
  can_run: bool,
  // Enable the resume action for a user-stopped task; Run does not reset cancellation.
  can_resume: optional(bool),
  // Set while the task is stopped because Bremen closed (quit or crash), not
  // by the user. lead: the Lead's turn was under way (or only the Lead was
  // starting). roles: the role calls that were working, oldest first. Resume
  // starts those calls again with the same instructions; Resume with
  // hand_back resumes the Lead alone.
  quit_stop: optional(nullable(obj({ at_ms: int, lead: bool, roles: arr(RunningRoleData) }))),
  // Stop also cleans up the saved owner after a crash; send its owner and workflow revision.
  can_cancel: bool,
  // UTF-8 budget for the whole message, including quoted code and Plan items.
  message_limit_bytes: int,
  question: nullable(str),
  // team_ask choices appear only after provider cleanup and while this question
  // is pending. The recommended choice is first, never selected automatically.
  // Send its exact label as a user message with workflow_revision as reply_to;
  // free-form answers remain available. Empty for prose questions and other states.
  // A role's direct turn hides these choices while it runs. The same Lead attempt's
  // question returns with its item identity; a new Lead attempt has a new identity.
  // Answered tool questions persist as Response timeline text with choices in detail.
  question_options: arr(QuestionOption),
  // With `question`: how many rounds the roles went back and forth on one point
  // before the Lead stopped them to ask. Null for every other question.
  question_loop_rounds: optional(nullable(int)),
  // Set while `question` is a team proposal: Auto's whole team while
  // awaiting_team, otherwise roles to add to this task's team alone. Approve
  // with the approve_team action; any reply rejects it with a reason.
  team_proposal: optional(TeamProposal),
  // The task's pinned team copy; a new id or revision means the team changed.
  crew: obj({ id: int, revision: int }),
  // The team the task's next calls run under. After a switch made while the
  // task ran it differs from crew until the Lead's next turn. With
  // model_change, the latest model changed for this task only, it tells when
  // the Team tab reads the roles' models again.
  team: nullable(obj({ id: int, revision: int })),
  model_change: int,
  // Auto's Lead has no approved team yet, so its work is choosing one.
  awaiting_team: bool,
  // Optional one-line team_finish suggestion, exposed only after completion
  // with no execution, pending message, limit or cleanup. Empty input yields nil.
  // Accepting fills the composer; sending still requires a user action.
  next_instruction: nullable(str),
  // Nil while the task waits for the reset; waiting_limit carries it then.
  limit_question: nullable(LimitQuestion),
  // The limit a waiting task waits on, naming its model and window.
  waiting_limit: nullable(LimitQuestion),
  // Other tasks stopped by the same cause as this task's limit.
  same_cause_limits: arr(SameCauseLimit),
  waiting_until: nullable(int),
  pending_messages: int,
  // The role call whose direct conversation stopped the Lead's work. The task
  // waits for the user until a message to the Lead carries the conversation.
  paused_for: nullable(int),
  // Direct conversations with role calls the Lead has not received, oldest
  // first. The next message to the Lead carries them.
  direct_exchanges: arr(obj({ call: int, messages: int })),
  // The last `git push` a role ran in the task's app-managed worktree, saved
  // when the Lead's turn ends, so it outlasts the worktree. Nil before the
  // first push and in a current-folder task. It misses Git called by path and
  // `gh`. The role can write this record, so it is display evidence only.
  push: nullable(PushResult),
  // Merge into main brought the task branch into its local starting branch;
  // nil once the next message continues on a new branch.
  local_merge: nullable(LocalMerge),
});
export type ControlSnapshot = Infer<typeof ControlSnapshot>;

// What the last Trash cleanup could not remove, or null when it removed everything due.
// error is the maintenance pass's last failure. task_copies is the last
// measurement of the task copies folder (failed means the scan was incomplete,
// total_bytes is null until a successful measurement)
// and of the copies Clean up removes: finished or archived tasks untouched
// for 7 days, with nothing running, nothing waiting on the user and no
// uncommitted change or unique local file (idle, idle_bytes). Removal checks
// again. cli_bytes counts managed copies by provider.
export const StorageStatus = obj({
  error: nullable(str),
  task_copies: optional(obj({ measuring: bool, failed: optional(bool), total_bytes: nullable(int), idle: arr(int), idle_bytes: int, cli_bytes: optional(arr(obj({ provider: str, bytes: int }))) })),
});
export type StorageStatus = Infer<typeof StorageStatus>;

// ---- Home ------------------------------------------------------------------

// Listing does not reconstruct workers. A saved lease after restart needs recovery;
// a saved limit is a question until explicitly answered. Unknown history gives nil
// status. stop_confirmation and recovery remain actionable exceptions. done with
// pull_request_open records an observed PR, not CI success or verified completion.
//
// TaskStatus.label names what the worker's last status says happened, so the
// page titles it without reading detail, which is only the underlying error:
// worker_exited: the task worker stopped unexpectedly, so the run's processes
// may still need checking. No detail.
// retry_failed: waiting out a lost connection failed; detail is that error.
// stop_check_failed: checking that the run's processes stopped failed; detail
// is that error.
// message_not_started: a message was saved, but starting its run failed;
// detail is that error.
export const TaskStatusLabel = lit("worker_exited", "retry_failed", "stop_check_failed", "message_not_started");
export type TaskStatusLabel = Infer<typeof TaskStatusLabel>;
export const TaskStatus = obj({
  // Present exactly for tasks counted by the Dock badge, including errors that need a decision.
  attention: optional(lit("turn", "error")),
  kind: lit("running", "stopping", "response_needed", "waiting", "stopped", "done"),
  reason: optional(lit(
    "approval", "question", "role_paused", "limit", "stop_confirmation", "recovery", "reset", "workspace_changed", "queued",
    "closed", "signed_out", "interrupted", "error", "completed", "pull_request_open",
  )),
  // What the worker's last status says happened; detail is then only the
  // underlying error. Set only while this runtime's worker wrote it.
  label: optional(TaskStatusLabel),
  detail: optional(str),
  resets_ms: optional(int),
});
export type TaskStatus = Infer<typeof TaskStatus>;

// A pull request a task opened, for its sidebar row, as Bremen last saw it in the
// task's own command output. The state is that observation's, not necessarily the
// current one; title and the diff size are nil when the output did not carry them.
// base: the branch the PR goes into. merged_ms: GitHub's merge time (`mergedAt`)
// of a merged PR, from an output that carried it or else Bremen's one `gh` lookup;
// nil until either has it, and for good when the lookup failed.
export const TaskPullRequest = obj({
  number: int,
  url: str,
  state: optional(lit("open", "draft", "merged", "closed")),
  base: optional(str),
  merged_ms: optional(int),
  title: optional(str),
  additions: optional(int),
  deletions: optional(int),
});
export type TaskPullRequest = Infer<typeof TaskPullRequest>;

export const TaskRow = obj({
  project: str,
  workspace: str,
  status: nullable(TaskStatus),
  // Last stored activity at the latest Home snapshot. Home refreshes on task,
  // account and crew state changes; text chunks update the task view alone.
  last_activity_ms: nullable(int),
  id: int,
  request: str,
  // Lead's name for the task; nil until its first decision names it.
  title: nullable(str),
  prepared: bool,
  state: str,
  // Oldest first, one per PR URL.
  pull_requests: arr(TaskPullRequest),
  // The role when one role works alone; nil when the Lead and a team work.
  alone: nullable(RoleIdentity),
  // The task runs in a folder Bremen made for it instead of the user's.
  no_folder: bool,
});
export type TaskRow = Infer<typeof TaskRow>;

// Who works on a new task: Auto (Lead proposes a team), a saved team, or one
// saved role alone. Independent of where it works.
export const Who = oneOf(
  obj({ kind: lit("auto") }),
  obj({ kind: lit("team"), id: int }),
  obj({ kind: lit("role"), id: int }),
);
export type Who = Infer<typeof Who>;

export const TeamRow = obj({ reference: ExecutionReference, config: json });
export type TeamRow = Infer<typeof TeamRow>;

// Keyed by the exact saved project folder path, never a task's worktree path.
// A missing entry means display_name = nil and hidden = false. Use the folder
// name when display_name is nil; renaming trims whitespace and clears empty names.
// hidden omits only the sidebar group. Tasks, history and response_needed remain
// intact. Successfully creating a task reveals its project and keeps its name.
// who: who worked on the last task started in the folder; New task picks it
// again when the folder is chosen.
export const ProjectPreferences = obj({ display_name: optional(str), hidden: bool, who: optional(Who) });

// All non-trashed tasks, independent of Home's 50-row page and project visibility.
// Reuses the core's global status scan. request is at most 180 characters.
// Global alert and menu bar observations. Waiting is a null baseline; stopped tasks
// remain actionable for Resume. Post a failure alert only for stopped + error.
// Compare successive snapshots; first observation/restoration establishes a baseline.
// Intermediate states between Home reads are not retained as events.
// What stopped a task on a usage limit: tasks with the same provider, account
// and window share one alert. window_label says the window as people do, "5-hour".
export const LimitCause = obj({
  provider: str,
  account: str,
  window: nullable(str),
  window_label: nullable(str),
  resets_ms: int,
});
export type LimitCause = Infer<typeof LimitCause>;
// Home sends one row per task. Omitted fields have the same meaning as null.
export const TaskNotificationState = obj({
  id: int,
  request: str,
  title: optional(str),
  status: optional(TaskStatus),
  // Set while the task waits on a usage limit.
  limit: optional(LimitCause),
});
export type TaskNotificationState = Infer<typeof TaskNotificationState>;

// Local app preferences, separate from macOS authorization and Focus settings.
// off skips delivery; silent posts without sound; sound requests the default OS sound.
// Defaults and saved preferences are read by the screen; no Native mutation is exposed.
// Defaults: response-needed and completion have sound; error is silent.
// Disabling alerts does not change task state, permissions or the Dock badge.
// Re-enabling a category uses that Home as its baseline; no catch-up alerts.
const Delivery = lit("off", "silent", "sound");
export const NotificationPreferences = obj({ response_needed: Delivery, completed: Delivery, failed: Delivery });
export type NotificationPreferences = Infer<typeof NotificationPreferences>;

// One bundled table for all subscriptions. This is local setup guidance, not
// live login/quota evidence or permission to switch an executing task.
export const RoleRecommendations = obj({
  version: str,
  roles: arr(obj({
    role: str,
    name: str,
    // Exact UI prose; no source/date suffix. Nil for Computer Use.
    reason: optional(str),
    candidates: arr(obj({
      provider: str,
      name: str,
      // Default existing-login account, otherwise first registered connected account.
      account: optional(str),
      // Save the recommended model and effort together.
      model: optional(ModelIdentity),
      effort: optional(Effort),
      speed: Speed,
      available: bool,
      // message is a single-line English explanation, including the CLI version when known.
      unavailable: optional(obj({ code: str, message: str })),
    })),
    // Zero-based index of the first available candidate, nil when none is usable.
    selected: optional(int),
  })),
});

// Saved display observations, including unsupported scopes. Sparse updates retain
// other windows and their timestamps. Missing values stay nil. Admission uses
// separate conservative quota evidence; these display values do not authorize calls.
// Rust projects known Codex slots to policy window IDs; the UI does not infer
// identity from duration alone because unsupported scopes can share a duration.
export const UsageAccount = obj({ provider: str, account: str });
export type UsageAccount = Infer<typeof UsageAccount>;
export const UsageReadFailure = obj({ provider: str, account: str, reason: str });

export const ProviderUsage = obj({
  provider: str,
  account: str,
  // Exact CLI metadata, never derived from account names; nil means unknown.
  plan: optional(str),
  windows: arr(obj({
    product: str,
    window: str,
    duration_minutes: optional(int),
    used_percent: optional(num),
    resets_ms: optional(int),
    observed_ms: int,
    // The model family the window limits (Claude's Fable weekly allowance);
    // nil when every model of the account shares it.
    scope: optional(str),
  })),
});
export type ProviderUsage = Infer<typeof ProviderUsage>;

export const PolicyReply = obj({
  // Keys are CLI provider IDs from connections, then verified account IDs.
  // Missing providers/accounts mean false. An opt-in never permits API-key
  // billing or bypasses quota/spending checks, including Continue to 100%.
  revision: str,
  models: arr(obj({
    model: json,
    // max_percent 100 means no earlier Bremen cap; subscription exhaustion and API blocks still apply.
    limits: arr(obj({ window: str, max_percent: num })),
  })),
  // Rust supplies durations; the screen must not interpret window IDs. Unknown
  // durations stay nil. Ceilings are grouped by provider/account/product/window.
  windows: arr(obj({
    provider: str,
    account: optional(str),
    product: optional(str),
    window: str,
    duration_minutes: nullable(int),
    percent: num,
  })),
});
export type PolicyReply = Infer<typeof PolicyReply>;

export const HomeReply = obj({
  // UTF-8 byte limit for the new task request, shared with follow-up messages.
  message_limit_bytes: int,
  // Desktop preference copied when a task is created. Missing saved preferences
  // default to true in the host. This currently controls Claude extensions only.
  task_execution: obj({ inherit_cli_extensions: bool }),
  // nil selects Auto or no folder, respectively.
  new_task_defaults: optional(obj({ who: Who, project: optional(str) })),
  recommendations: optional(RoleRecommendations),
  connections: optional(arr(ProviderConnectionInfo)),
  // Each provider's latest check, at most one per provider. A new or queued
  // check replaces only its own provider's entry, so another provider's
  // failure stays. Removing the account drops its entry.
  connection_checks: optional(arr(CLIConnectionProgress)),
  sign_in: optional(SignInProgress),
  // Each subscription's default account, by usage provider (openai,
  // anthropic). Saved roles and teams not fixed to an account run on it.
  default_accounts: optional(record(str)),
  // Counts all non-trashed tasks across projects and pages, not just this tasks array.
  response_needed: int,
  // Live provider work across every task page. Use this for the sleep assertion
  // and quit confirmation; notification_tasks also updates titles and statuses on older pages.
  active_tasks: optional(int),
  notification_tasks: arr(TaskNotificationState),
  notifications: NotificationPreferences,
  // Bremen moves its CLI copies to newer releases that pass its check.
  cli_auto_update: optional(bool),
  usage: arr(ProviderUsage),
  // Accounts whose usage the core is reading now.
  usage_refreshing: optional(arr(UsageAccount)),
  // Last background read failure; cleared by a successful read, without replacing usage values.
  usage_failures: optional(arr(UsageReadFailure)),
  // Each task's latest Open PR, by task.
  pull_request_jobs: optional(arr(PullRequestJob)),
  // Newest first, whoever works and wherever.
  tasks: arr(TaskRow),
  // The role calls at work in each running team task of this page, by task
  // id, oldest first; a task with none is absent. Under the sidebar's row.
  working_roles: optional(record(arr(RunningRoleData))),
  // Cursor past the page's last task; the page has older entries only when set.
  next_before: nullable(int),
  teams: arr(TeamRow),
  clients: arr(ClientConfiguration),
  catalog: arr(json),
  projects: arr(str),
  // Separate from the unchanged recent-path menu above; includes overrides for
  // projects outside that menu and every task page. Requests return a fresh Home.
  project_preferences: record(ProjectPreferences),
  // Paths from projects and project_preferences whose folder was gone at the
  // last background check: deleted, moved, replaced by a file, or on an
  // unplugged volume. A folder not checked yet, or one macOS refused or still
  // asks about, is not listed. Each Home read starts a check without waiting
  // for it, and a change notice follows when the list changes. A path the
  // remove_project request took out of projects stays here while it still has
  // preferences, because its tasks keep it.
  folder_missing: arr(str),
  policy: PolicyReply,
  storage: StorageStatus,
});
export type HomeReply = Infer<typeof HomeReply>;

// removed=false is a read-only preview. Echo uses in confirmed_uses only after
// user confirmation; [] explicitly confirms removal without affected settings.
// Changed references are rejected: request a fresh preview and show it again.
// removed=true means model values are empty (no fallback), caps/snapshots are
// cleared, and the managed profile is gone. Default CLI logins are only unlinked.
// Provider credit permission and all task/attempt history remain unchanged.
// Running use or unconfirmed cleanup returns a failure, never a preview.
// On success, uses describes what was cleared; its revisions are now historical.
// Home refreshes connections/usage/teams. Reload Roles or Crews for their new refs.
export const AccountRemovalReply = obj({ removed: bool, uses: arr(AccountUse), home: HomeReply });

// Trash sorts by deletion time, then task ID, both descending.
export const TrashCursor = obj({ deleted_ms: int, task_id: int });
export type TrashCursor = Infer<typeof TrashCursor>;

export const TrashReply = obj({
  // Worktrees that permanent deletion left in place since the app started.
  // These are the paths at deletion time, not a fresh scan of the folders.
  kept_worktrees: optional(arr(str)),
  // The last visible sort key stays valid after restoring that task.
  next_before: nullable(TrashCursor),
  tasks: arr(obj({
    task: obj({ id: int, request: str }),
    // Same saved lead title used in the sidebar; the request is the fallback.
    title: optional(str),
    // The folder the user picked, as on a Home row.
    project: str,
    no_folder: bool,
    deleted_ms: int,
    expires_ms: int,
    // Deleted, or expired: the next maintenance pass removes it.
    purging: bool,
  })),
});
export type TrashReply = Infer<typeof TrashReply>;

const Cost = obj({ currency: str, micros: int, basis: lit("Reported", "Estimated") });
export type Cost = Infer<typeof Cost>;
const Meter = obj({
  meter: str,
  model: str,
  input_tokens: nullable(int),
  output_tokens: nullable(int),
  cached_input_tokens: nullable(int),
  cache_creation_input_tokens: nullable(int),
  reasoning_output_tokens: nullable(int),
  cost: nullable(Cost),
  is_final: bool,
  // The latest request's prompt and the model's window; not cumulative.
  context_tokens: optional(int),
  context_window: optional(int),
});
export type Meter = Infer<typeof Meter>;
// Actual request usage is separate from the requested speed. Missing reports
// remain unknown. Fast estimates are per observed request, not extra charges
// to add to the cumulative meter costs.
const SpeedObservation = obj({
  source_id: str,
  model: optional(str),
  billing: optional(str),
  applied: optional(Speed),
  reason: optional(str),
  estimated_cost: optional(Cost),
});
export type SpeedObservation = Infer<typeof SpeedObservation>;
const AttemptStop = obj({
  // Missing scope preserves the historical requirement for external writers.
  // owned_processes confirms platform termination and Bremen process cleanup;
  // it does not confirm remote services or application side effects stopped.
  scope: optional(str),
  provider_finished: bool,
  owned_processes_stopped: bool,
  external_writers_stopped: bool,
  detail: str,
});
export type AttemptStop = Infer<typeof AttemptStop>;

// Task usage is the store.report snapshot, independent of timeline pagination or
// task outcome. Detailed provider subtotals stay separate; totals combines their
// reported input/output counts for the composer. Null means unreported;
// a subtotal with incomplete=true contains only the values observed so far.
export const TaskUsageReport = obj({
  // Composer footer; cache/reasoning token subsets are already included.
  totals: optional(obj({
    // Union of CLI attempt intervals: idle gaps and overlapping roles are excluded.
    active_ms: int,
    // While running, advance active_ms from measured_ms locally. A cached
    // report is not resent on every clock tick and quota waits have no live attempt.
    measured_ms: int,
    running: bool,
    total_tokens: optional(int),
    tokens_incomplete: bool,
  })),
  // Names captured with the task's initial model selection. They survive rename
  // and removal. Older tasks have no saved names; never fill them from Home.
  account_labels: optional(arr(AccountLabel)),
  attempts: arr(obj({
    speed_observations: optional(arr(SpeedObservation)),
    attempt: obj({
      // Name at admission, including later account/model switches. Nil means the
      // historical name was not recorded, not that the current name should be used.
      account_label: optional(str),
      id: int,
      // The Lead call waiting on this role call; nil for the Lead's own calls.
      parent_attempt: optional(int),
      assignment: obj({
        team: optional(obj({ function: optional(str) })),
        role: str,
        model: ModelIdentity,
        billing: lit("Subscription", "Api"),
        selection: nullable(obj({ effort: Effort, preferences: optional(obj({ speed: optional(Speed) })) })),
        // Only a writing call has workspace snapshots to read its files from.
        writes_workspace: bool,
      }),
      started_ms: int,
      ended_ms: nullable(int),
      outcome: nullable(lit("Succeeded", "Failed", "Fallback", "Cancelled")),
      stop: nullable(AttemptStop),
    }),
    usage: arr(Meter),
    submitted_turns: nullable(int),
  })),
  tokens: arr(obj({
    provider: str,
    tokens: obj({ input_tokens: nullable(int), output_tokens: nullable(int), incomplete: bool }),
  })),
  // Outer calls Bremen sent, counted from saved inputs. Lead is the configured
  // orchestrator role; a repair answers a rejected proposal; resumed calls
  // continued an earlier attempt's conversation. Incomplete means an attempt
  // sent turns, or may have, without saved inputs, so the counts are a subtotal.
  // Absent from reports made before calls were counted.
  calls: optional(obj({ lead: int, worker: int, resumed: int, incomplete: bool })),
});
export type TaskUsageReport = Infer<typeof TaskUsageReport>;

// A problem a Review call found that blocks accepting the work. The Review's
// own judgment opens it and a later Review's marks it fixed; other notes stay
// in the report. fix covers the writing calls between those two reviews.
// Counts are for the problem's file, or every file when it names none, and
// are nil without both call snapshots or when the calls left that file alone.
// patch is one unified hunk nearest the line, at most ten changed lines.
// terminal_overlap: a terminal was open, so the change may include the user's.
export const BlockingProblem = obj({
  id: int,
  opened_by: int,
  text: str,
  path: optional(str),
  line: optional(int),
  fixed_in: optional(int),
  fix: optional(obj({
    roles: arr(str),
    added: optional(int),
    removed: optional(int),
    patch: optional(str),
    terminal_overlap: bool,
  })),
});
export type BlockingProblem = Infer<typeof BlockingProblem>;

// The result card's test and review rows, from what happened, not a model's
// words. tests: one per test runner a role ran (label such as "cargo test"),
// its latest run; passed when that command exited 0; count of passed tests
// when the runner's summary line was in the output. review: the latest
// finished Review call with the blocking problems still open and fixed.
// run: the model id and effort the row's call ran on, which may differ from
// the team's setting; effort is null for calls recorded before it was kept.
export const CallRun = obj({ model: str, effort: nullable(Effort) });
export type CallRun = Infer<typeof CallRun>;
export const ResultChecks = obj({
  latest_edit_ms: optional(nullable(int)), // Diff observation used to choose each runner’s result.
  // True if the task recorded any finished command, including failed commands.
  has_finished_commands: optional(bool),
  // Latest standalone gh pr create command, independent of the push.
  pr_create_failed: optional(bool),
  tests: arr(obj({
    // Open this exact command and its recorded output via reference.
    tool_id: optional(int),
    label: str,
    project_check: optional(bool), // Exit status of a project check, not evidence of a test run.
    passed: nullable(bool), // null when a chain has no per-test outcome
    started_ms: optional(nullable(int)),
    // An observed file edit or restore followed this runner's last test.
    outdated: optional(bool),
    count: nullable(int),
    attempt_id: int,
    role: nullable(RoleIdentity),
    run: optional(CallRun),
  })),
  review: nullable(obj({
    attempt_id: int,
    role: nullable(RoleIdentity),
    run: optional(CallRun),
    open: int,
    fixed: int,
  })),
});
export type ResultChecks = Infer<typeof ResultChecks>;

// What Since you left and a notification say about a task: the roles that ran
// calls, first call first, its result checks and the role and exit code of its
// latest failed call.
export const TaskRecap = obj({
  task_id: int,
  roles: arr(RoleIdentity),
  // The role when one role works alone; null when a team (Lead) works.
  alone: nullable(RoleIdentity),
  // The latest PR the task opened.
  pull_request: nullable(int),
  checks: ResultChecks,
  failed: nullable(RoleIdentity),
  // That call's own exit code (128 plus the signal that ended it); null when it
  // exited cleanly, Bremen stopped it, or the record predates exit codes.
  failed_exit: optional(nullable(int)),
});
export type TaskRecap = Infer<typeof TaskRecap>;

export const TaskViewReply = obj({
  // Null while the task works.
  result_checks: optional(nullable(ResultChecks)),
  workspace_restore: optional(WorkspaceRestoreStatus),
  // Every problem of the task, read on each poll; no diff runs on this read.
  blocking_problems: arr(BlockingProblem),
  // Null only when the poll's report_revision still matches. The client keeps
  // its displayed report; opening a task always receives the complete report.
  report: nullable(TaskUsageReport),
  report_revision: optional(int),
  workspace: WorkspaceLocation,
  control: ControlSnapshot,
  thread: ThreadBatch,
  storage: StorageStatus,
});
export type TaskViewReply = Infer<typeof TaskViewReply>;

export const ActionReply = obj({ control: ControlSnapshot });

// Where a new worktree started. source: refreshed (latest remote), local_only
// (no remote), or local_fallback (the fetch failed; fetch_error says why, and
// Lead is told the start may be behind the remote).
// uncommitted is legacy source metadata, not a 0.1 warning or import choice.
export const GitStart = obj({
  base_branch: str,
  base_reference: str,
  commit: str,
  source: str,
  fetch_error: nullable(str),
  uncommitted: int,
});
export const CreatedTaskReply = obj({
  task_id: int,
  view: TaskViewReply,
  home: HomeReply,
  run_error: nullable(str),
  // Set for a new worktree; nil for a plain folder or a current-folder fallback.
  git_start: optional(GitStart),
});
export type CreatedTaskReply = Infer<typeof CreatedTaskReply>;

// One background task creation. state: preparing or creating while files are
// prepared, stopping after cancel, then ready, cancelled or failed. A change
// notification is a reason to poll, not a result. progress.task_id may name a
// saved task that cannot be opened until ready. preparing, creating and stopping
// are active.
// progress.stage, sent while active and on failure: prepare (branch, fetch and
// worktree registration), checkout (writing the files), then start_lead (files
// ready; the host starts the Lead). A plain-folder or chat creation stays in
// prepare. phase is the older name for the same step. progress.percent is set
// only in checkout, once Git reports it, and only rises; a checkout that ends
// within Git's progress delay of about two seconds never gets one.
// On failed, progress.stage names the step that failed; error is the full
// text. git_failure is set when a Git command failed: disk_full when the
// system reported a full disk or the workspace's volume was nearly out of
// space, otherwise other. git_error holds Git's own message, without Bremen's
// words, when Git printed one; with disk_full only its first lines.
// A Lead that fails to start after its task was saved arrives as ready with
// result.run_error.
export const TaskCreation = obj({
  operation_id: str,
  state: str,
  progress: optional(obj({
    phase: lit("preparing", "checking_out", "ready"),
    stage: lit("prepare", "checkout", "start_lead"),
    percent: nullable(int),
    task_id: optional(int),
  })),
  result: optional(CreatedTaskReply),
  error: optional(str),
  git_error: optional(str),
  git_failure: optional(lit("disk_full", "other")),
  // A task still available to open after failure or cancellation of a retry.
  retained_task_id: optional(int),
});
export type TaskCreation = Infer<typeof TaskCreation>;

// The host acknowledges a finished shutdown; anything else is a failure.
export const ShutdownReply = obj({ stopped: isTrue });
export const DetachReply = obj({ detached: bool });
export const CloseViewReply = obj({ closed: bool });

// Live execution ownership across every page, project and detached view.
// A pending approval still owns a running worker. Creation and connection work
// can also be interrupted by shutdown, even before a task is ready to display.
// Confirmation is needed when any of the three is set.
// running_tasks includes terminals with foreground children, background jobs or
// stopped jobs. An empty shell prompt does not ask for quit confirmation. Shell
// builtins and exec of the same executable cannot be distinguished from idle.
export const ShutdownStatus = obj({ running_tasks: int, creating_task: bool, connecting: bool });
export type ShutdownStatus = Infer<typeof ShutdownStatus>;

// Why `open` failed, beside the failure's text (NativeFailure.detail.startup).
// The store and settings record no app version, only these numbers.
// - damaged_store: SQLite can't read the task database at `path`; `files`
//   names which of tasks.sqlite, tasks.sqlite-wal, tasks.sqlite-shm and tasks.sqlite-journal exist.
// - newer_store: a newer build saved the database with a higher schema.
// - newer_settings: a newer build saved settings.json at `path`. Equal
//   versions mean that build added settings without raising the version;
//   a null saved_version means the file has none.
// After damaged_store or newer_store, `start_empty` may move the store aside.
export const StartupFailure = oneOf(
  obj({ kind: lit("damaged_store"), path: str, files: arr(str) }),
  obj({ kind: lit("newer_store"), path: str, saved_schema: int, supported_schema: int }),
  obj({ kind: lit("newer_settings"), path: str, saved_version: nullable(int), supported_version: int }),
  obj({ kind: lit("other") }),
);
export type StartupFailure = Infer<typeof StartupFailure>;

// `start_empty` moved the task database, its SQLite files and the folders its
// tasks own (attachments, Git hook state, Antigravity conversations) into
// `moved_to`, a new folder beside them, under their own names. Moving them
// back restores the store. Send `open` next.
export const StartEmptyReply = obj({ moved_to: str });
export type StartEmptyReply = Infer<typeof StartEmptyReply>;

// Lead-authored snapshots, supplied only by team_plan. Prose is never parsed.
export const TaskPlanData = obj({
  goal: str,
  items: arr(obj({
    id: str,
    text: str,
    done: bool,
    // Lead-authored plan state; actual stop targets come from running_roles.
    running: optional(bool),
    role: optional(RoleIdentity),
  })),
  // Older plans store a bare decision string.
  decisions: arr(oneOf(str, obj({ text: str, source_role: optional(RoleIdentity) }))),
  // The Lead's notes on what this version changed from the one before.
  changes: optional(arr(obj({ kind: lit("added", "changed", "removed"), text: str }))),
  // Counted from 1; it goes up when the goal or the steps change, not with
  // their progress alone. 0 and no time for a plan saved before versions.
  version: optional(int),
  saved_ms: optional(nullable(int)),
});
export type TaskPlanData = Infer<typeof TaskPlanData>;

// Echo the complete process identity when stopping a server; the start time
// prevents a reused PID from authorizing termination of another process.
export const ServerReference = obj({
  // Exactly one owner is present. Echo both fields unchanged.
  attempt_id: optional(int),
  terminal_id: optional(str),
  process: obj({ pid: int, started_seconds: int, started_microseconds: int }),
});
export type ServerReference = Infer<typeof ServerReference>;
// Live TCP listeners inside owned CLI groups and terminal job-control sessions.
// owner=terminal displays Terminal; role is absent. Detached/remote processes
// are outside ownership. StopServer terminates this process, including its other
// listeners, and verifies its exit. Never send a PID assembled by the screen.
export const TaskServersReply = obj({
  servers: arr(obj({
    reference: ServerReference,
    role: optional(RoleIdentity),
    owner: lit("role", "terminal"),
    endpoints: arr(obj({ address: str, port: int })),
  })),
});
export type TaskServersReply = Infer<typeof TaskServersReply>;

// Archived tasks as Home rows, newest first; Archive reads the folder, status,
// PRs and last activity from them.
// `archived_ms` maps a task ID to when it was archived; tasks archived before
// Bremen recorded the time have no entry.
export const ArchiveReply = obj({ tasks: arr(TaskRow), archived_ms: record(int) });
export type ArchiveReply = Infer<typeof ArchiveReply>;

// Import files into app storage before sending these paths to the Lead. For a
// pasted image, save a temporary local image and pass its path to ImportAttachment.
// task_id owns a saved file. An initial file keeps the source draft_id so
// cancelling a new task can return it to that draft. Only the core decides
// whether removing a chip can also delete its saved copy.
export const AttachmentRecord = obj({
  id: str,
  task_id: optional(int),
  draft_id: optional(str),
  name: str,
  path: str,
  bytes: int,
  sha256: str,
});
export type AttachmentRecord = Infer<typeof AttachmentRecord>;
export const AttachmentInputReply = obj({ text: str });

// A Chat has one model and no team tools. Revision is the stored workflow
// revision; model changes require an idle, cleaned-up chat. A promotion keeps
// task_id and all message/timeline IDs, creates a Git worktree, and returns the
// ordinary CreatedTaskReply. Continue with its new view.control.session.
export const ChatSettingsReply = obj({ task_id: int, revision: int, model: ModelIdentity, effort: Effort });
export type ChatSettingsReply = Infer<typeof ChatSettingsReply>;

export const WorkspaceRetryInfoData = obj({
  // nil means the checkout is already usable or needs a different recovery.
  retry: optional(obj({ token: str, preserved_path: optional(str), checkout_commit: str })),
});
export type WorkspaceRetryInfoData = Infer<typeof WorkspaceRetryInfoData>;

export type { JSONValue };

// The shell's core-changed event: what the page reads again. A hint only; the
// replies it leads to carry the data.
export interface CoreChange {
  // Bits of Scope in app/model.ts. Task: open task views. Home: the sidebar's
  // tasks, accounts, usage and teams. Storage: the storage status. Terminal:
  // an open terminal's output or state.
  readonly scopes: number;
  // With the task or terminal bit, the affected task IDs. Null covers every task.
  readonly tasks: readonly number[] | null;
}

// Missing on the proposed default. Return the affected list and choices
// unchanged so the host can detect stale confirmations before switching.
export const MissingModelChoice = obj({
  // An offered model can still reject a saved effort or speed.
  product: str, model: str, model_offered: bool, affected: arr(str), alternatives: arr(str), replacement: nullable(str),
});
export type MissingModelChoice = Infer<typeof MissingModelChoice>;
