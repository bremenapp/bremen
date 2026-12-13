// The Native contract: host replies and the screen data inside them. Each
// schema is the single definition of its wire shape (see schema.ts); the
// comments say what the data means for screens. Display facts are observations;
// they never authorize execution or replace the revisioned actions in
// ControlSnapshot.
import {
  arr, bool, cases, int, isTrue, json, lazy, lit, nullable, num, obj, oneOf, optional, record, str,
  type Infer, type JSONValue, type Schema,
} from "./schema";

export const ExecutionReference = obj({ id: int, revision: int });
export type ExecutionReference = Infer<typeof ExecutionReference>;

export const ModelIdentity = obj({ provider: str, account: str, product: str, model: str });
export type ModelIdentity = Infer<typeof ModelIdentity>;

export const RoleReference = obj({ id: int, revision: int });
export type RoleReference = Infer<typeof RoleReference>;

export const RoleSymbol = lit(
  "compass", "code", "sparkles", "pen", "brush", "eye", "flask", "book", "bug", "layers", "nodes", "cursor",
  "magnifying_glass", "shield_check", "rocket",
);
export type RoleSymbol = Infer<typeof RoleSymbol>;

export const RoleFunction = obj({ id: str, name: str, instructions: str, calls_model: bool });
export type RoleFunction = Infer<typeof RoleFunction>;

// Only advertised and verified speeds are selectable.
export const Speed = lit("standard", "fast", "ultrafast");
export type Speed = Infer<typeof Speed>;

// A level the model advertises, or the model's own choice. Older records store
// a bare level string.
export const Effort = oneOf(
  str,
  obj({ kind: lit("level"), value: str }),
  obj({ kind: lit("model_defined") }),
);
export type Effort = Infer<typeof Effort>;

export const EffortSupport = oneOf(
  obj({ kind: lit("levels"), values: arr(str) }),
  obj({ kind: lit("model_defined") }),
);
export type EffortSupport = Infer<typeof EffortSupport>;

export const EffortPreference = oneOf(obj({ mode: lit("auto") }), obj({ mode: lit("fixed"), value: Effort }));
export type EffortPreference = Infer<typeof EffortPreference>;

export const ModelPreference = oneOf(obj({ mode: lit("auto") }), obj({ mode: lit("fixed"), value: ModelIdentity }));
export type ModelPreference = Infer<typeof ModelPreference>;

// Edits must preserve hidden execution attributes and function metadata.
export const RoleDefinition = obj({
  // Internal tool requirement, preserved through edits, not a user permission.
  // Missing on historical roles means false.
  requires_computer_use: optional(bool),
  fresh_session: optional(bool),
  speed: Speed,
  model: optional(ModelIdentity),
  effort: optional(Effort),
  name: str,
  // One line on what the role does, which the user can change; a default role
  // starts with Bremen's text. Missing or null when the role has none.
  description: optional(str),
  instructions: str,
  symbol: RoleSymbol,
  functions: arr(RoleFunction),
});
export type RoleDefinition = Infer<typeof RoleDefinition>;

// `built_in` is the default name of a role seeded as a default role, kept
// when the user renames it; null for a role the user made. `default` is what
// Bremen wrote for that default role, which Teams compares the role with and
// Reset to default brings back; null for a role the user made.
export const RoleRevision = obj({
  reference: RoleReference,
  definition: RoleDefinition,
  built_in: optional(str),
  default: optional(obj({ name: str, description: nullable(str), instructions: str })),
});
export type RoleRevision = Infer<typeof RoleRevision>;

// A saved team's own values for one role. `added` instructions follow the
// shared role's; `instructions`, saved before `added` existed, replace them
// until the user switches them to `added`. At most one of the two is set. The
// model and its effort change together as `run`. The host drops values equal
// to the shared role's and blank added instructions.
export const RoleOverride = obj({
  instructions: optional(str),
  added: optional(str),
  run: optional(obj({ model: ModelIdentity, effort: Effort })),
});
export type RoleOverride = Infer<typeof RoleOverride>;

export const ModelCapability = obj({
  model: ModelIdentity,
  effort: EffortSupport,
  // CLI-advertised default; absent when the CLI or older settings omit it.
  default_effort: optional(Effort),
  // Excluded efforts/speeds stay in core admission; only selectable values cross Native.
  speeds: arr(Speed),
  // User-chosen connection name, for display only. Identity always includes account.
  account_label: optional(str),
});
export type ModelCapability = Infer<typeof ModelCapability>;

const Preferences = obj({ model: ModelPreference, effort: EffortPreference });

// Shared by a single role, a saved team and an ad-hoc role composition.
export const ExecutionSnapshot = obj({
  reference: ExecutionReference,
  config: obj({
    name: str,
    instructions: str,
    // Historical snapshots may be unbound or use a different lead. Current saved crews use Lead.
    orchestrator: optional(str),
    preferences: optional(Preferences),
    roles: arr(obj({
      id: str,
      definition: optional(RoleReference),
      name: str,
      instructions: str,
      symbol: RoleSymbol,
      required: bool,
      // A model/effort mismatch blocks new tasks until the user selects a supported value.
      effort_requires_selection: bool,
      // The team's own values; `instructions` already includes them. Absent
      // when the role runs with its shared values.
      custom: optional(RoleOverride),
      // Present only in a task snapshot; a saved crew uses its role definition.
      execution: optional(obj({
        model: optional(ModelPreference),
        effort: optional(EffortPreference),
        // The role speed pinned when the task started; older snapshots may omit it.
        speed: optional(Speed),
      })),
    })),
    // auto: started by Auto; the Lead alone until the user approves its team.
    composition: lit("saved_team", "ad_hoc", "auto"),
    // Explicit limit-answer changes for this task; the original configuration stays pinned.
    runtime_models: optional(record(Preferences)),
  }),
  // A task snapshot only: the saved team this task's team was saved as, while
  // the task's team has not changed since.
  saved_as: optional(nullable(obj({ team_id: int, name: str }))),
  // When the saved team was first saved, with any of its revisions. Absent for
  // a task's private team and for teams saved before Bremen recorded it.
  saved_ms: optional(int),
  // A task snapshot only, by role id: where the role's model comes from.
  // task: changed in this task or given when its team was approved; team:
  // the saved team's own; role: the role's own.
  model_sources: optional(record(lit("role", "team", "task"))),
});
export type ExecutionSnapshot = Infer<typeof ExecutionSnapshot>;

// One pickable team: a single role or a saved team. Screens call it a team;
// "crew" is the code and wire name.
export const Crew = oneOf(
  obj({ kind: lit("role"), value: RoleRevision }),
  obj({ kind: lit("team"), value: ExecutionSnapshot }),
);
export type Crew = Infer<typeof Crew>;

export const CrewsReply = obj({
  crews: arr(Crew),
  models: arr(ModelCapability),
});
export type CrewsReply = Infer<typeof CrewsReply>;

// What saved roles and teams have done, counted by the core from saved calls
// with no model call. Calls from deleted tasks stay as numbers. A call whose
// pinned team no longer names its role counts nowhere.
export const CallTotals = obj({
  calls: int,
  failed: int,
  // Start to end of every finished call, summed; running calls add nothing.
  active_ms: int,
  // The reported sum; null when no call reported. incomplete means some call
  // did not report, so the sum is a lower bound and is never filled with 0.
  tokens: optional(int),
  tokens_incomplete: bool,
});
export type CallTotals = Infer<typeof CallTotals>;

export const RecordBook = obj({
  roles: arr(obj({
    role_id: int,
    tasks: int,
    // Per provider and model, in the order the role first used them.
    models: arr(obj({ model: ModelIdentity, totals: CallTotals })),
    // Start of every call, oldest first: the role's call count and calendar.
    starts: arr(int),
  })),
  // Saved teams count only tasks that ran with them, not Auto or single roles.
  teams: arr(obj({
    team_id: int,
    tasks: int,
    // Start of each member's calls in this team, oldest first.
    members: arr(obj({ role_id: int, starts: arr(int) })),
  })),
});
export type RecordBook = Infer<typeof RecordBook>;

// The AGENTS.md and CLAUDE.md at the root of the folder a saved team last ran
// in, which the CLIs read themselves; null for a team that never ran in a folder.
export const RepoFiles = nullable(obj({ folder: str, files: arr(str) }));
export type RepoFiles = Infer<typeof RepoFiles>;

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
// measurement of the task copies folder (total_bytes, null until one ends)
// and of the copies Clean up removes: finished or archived tasks untouched
// for 7 days, with nothing running, nothing waiting on the user and no
// uncommitted change (idle, idle_bytes).
export const StorageStatus = obj({
  error: nullable(str),
  task_copies: optional(obj({ measuring: bool, total_bytes: nullable(int), idle: arr(int), idle_bytes: int })),
});
export type StorageStatus = Infer<typeof StorageStatus>;

// ---- Thread display items ------------------------------------------------
// Rust owns the display values; screens only read them.

export const TimelineReference = obj({ kind: lit("message", "tool", "verification"), id: int });
export type TimelineReference = Infer<typeof TimelineReference>;

export const CommandRecord = obj({
  id: str,
  command: optional(str),
  directory: optional(str),
  reference: optional(TimelineReference),
  running: bool,
  failed: bool,
  // The call ended before the command reported a result, as when Bremen stops
  // a background command while cleaning up the call. Not a failure, and not
  // counted as one; absent in records saved before it.
  unobserved: optional(bool),
});
export type CommandRecord = Infer<typeof CommandRecord>;

const Tone = lit("plain", "failed", "declined");
const Phrase = obj({ verb: str, count: int, noun: str, tone: Tone });
export type Phrase = Infer<typeof Phrase>;

// What a stretch of tools did. Files are counted once each, by path; a read or
// edit with no reported path counts as its own file.
export const ToolTally = obj({
  records: arr(CommandRecord),
  read: arr(str),
  searches: int,
  modified: arr(str),
  commands: int,
  // Steps in the in-app browser; absent in tallies saved before it.
  browses: optional(int),
  failed: int,
  declined: int,
});
export type ToolTally = Infer<typeof ToolTally>;

export const ThreadRole = obj({ id: str, name: optional(str), symbol: optional(RoleSymbol) });
export const ThreadActivityLine = obj({
  id: str, verb: str, text: str, mono: bool, failed: bool,
  additions: optional(int), deletions: optional(int),
});
// A stretch of work as one line: its phrases, its latest three commands, and
// the words for it finished (thought) and running (now).
export const ThreadWorkSummary = obj({ phrases: arr(Phrase), commands: arr(CommandRecord), thought: str, now: str });
export type ThreadWorkSummary = Infer<typeof ThreadWorkSummary>;

export const FileTouch = obj({
  path: str,
  // Nil when the provider reports no verified line counts for this file.
  additions: optional(int),
  deletions: optional(int),
});
export type FileTouch = Infer<typeof FileTouch>;

export interface ThreadRender {
  readonly replies?: Readonly<Record<string, ThreadRender>> | null;
  readonly role?: Infer<typeof ThreadRole> | null;
  readonly activity: readonly Infer<typeof ThreadActivityLine>[];
  readonly work: Readonly<Record<string, ThreadWorkSummary>>;
  readonly files: readonly FileTouch[];
  readonly streaming: boolean;
}
export const ThreadRender: Schema<ThreadRender> = obj({
  replies: optional(record(lazy(() => ThreadRender))),
  role: optional(ThreadRole),
  activity: arr(ThreadActivityLine),
  work: record(ThreadWorkSummary),
  files: arr(FileTouch),
  streaming: bool,
});

// The model that wrote a piece of Lead prose, named only when a conversation
// model may have written the user-facing text.
export const ProseAuthor = obj({ model: str, provider: str });
export type ProseAuthor = Infer<typeof ProseAuthor>;

// Screen facts are observations. Completion is the lead's accepted finish tool
// followed by its final response.
export const AttemptEndReason = lit(
  "completed", "continuing", "checks_failed_return", "awaiting_response", "cancelled", "error",
);
export type AttemptEndReason = Infer<typeof AttemptEndReason>;

// answered and skipped belong to questions; the others to either kind.
export const APPROVAL_OUTCOMES = ["allowed", "declined", "cancelled", "withdrawn", "answered", "skipped"] as const;
export type ApprovalOutcome = (typeof APPROVAL_OUTCOMES)[number];
export type TrunkBlock =
  | { readonly prose: { readonly id: string; readonly text: string; readonly streaming: boolean; readonly interrupted: boolean; readonly author?: ProseAuthor | null } }
  // Seconds stay nil when the provider gave no observed start and end.
  | { readonly thinking: { readonly id: string; readonly seconds?: number | null; readonly text: string; readonly streaming: boolean } }
  | { readonly tools: { readonly id: string; readonly tally: ToolTally } }
  | { readonly modelChange: { readonly id: string; readonly text: string } }
  // Bremen's own step between turns, such as an accepted decision.
  | { readonly status: { readonly id: string; readonly text: string } }
  // The answer sent to an approval request in the turn, or to one question of a
  // request. verb is the chosen option in past tense ("Allowed for this
  // session"), or the outcome when the option gave no words or the app sent
  // another decision; asked is the command, file or access it asked for, or the
  // question or form message, on one line. question: a question or form. reply:
  // the answer sent to a question, on one line, "hidden" for a secret; forms
  // keep none. withdrawn: the provider withdrew the request or its turn ended
  // before an answer.
  | { readonly approval: { readonly id: string; readonly outcome: ApprovalOutcome; readonly verb: string; readonly asked: string; readonly question: boolean; readonly reply: string | null } }
  // Command output, folded by default.
  | { readonly output: { readonly id: string; readonly text: string; readonly streaming: boolean } }
  | { readonly error: { readonly id: string; readonly text: string } }
  | { readonly files: { readonly id: string; readonly files: readonly FileTouch[] } }
  // Where the Lead handed work to a role; the branch row draws the call.
  | { readonly roleCall: { readonly id: string } }
  // A stretch of thinking, commands and output with no prose between, as one line.
  | { readonly work: { readonly id: string; readonly steps: readonly TrunkBlock[] } };
export const TrunkBlock: Schema<TrunkBlock> = cases({
  prose: obj({ id: str, text: str, streaming: bool, interrupted: bool, author: optional(ProseAuthor) }),
  thinking: obj({ id: str, seconds: optional(int), text: str, streaming: bool }),
  tools: obj({ id: str, tally: ToolTally }),
  modelChange: obj({ id: str, text: str }),
  status: obj({ id: str, text: str }),
  approval: obj({ id: str, outcome: lit(...APPROVAL_OUTCOMES), verb: str, asked: str, question: bool, reply: nullable(str) }),
  output: obj({ id: str, text: str, streaming: bool }),
  error: obj({ id: str, text: str }),
  files: obj({ id: str, files: arr(FileTouch) }),
  roleCall: obj({ id: str }),
  work: obj({ id: str, steps: arr(lazy(() => TrunkBlock)) }),
});

export interface RoleReply {
  readonly id: number;
  readonly question: string;
  readonly attempts: readonly TrunkBranch[];
}
export interface TrunkBranch {
  // The role call's id; the Lead cites the call as `#call-<attemptID>` (app/callLinks.ts).
  readonly attemptID: number;
  readonly replies?: readonly RoleReply[] | null;
  readonly title: string;
  readonly role: string;
  readonly symbol: RoleSymbol;
  readonly model: string;
  readonly provider: string;
  // The effort the execution was admitted with; nil in items stored before it was recorded.
  readonly effort?: Effort | null;
  readonly state: "now" | "done";
  readonly startedMs?: number | null;
  readonly endedMs?: number | null;
  readonly endReason?: AttemptEndReason | null;
  // A failed call's own exit code (128 plus the signal that ended it); null when
  // it exited cleanly, Bremen stopped it, or the record predates exit codes.
  readonly exitCode?: number | null;
  readonly summary?: string | null;
  // Earlier attempts of the same role on the same assigned scope.
  readonly redo: number;
  readonly blocks: readonly TrunkBlock[];
  // What the running attempt is doing now, from its latest running tool.
  readonly liveLabel?: string | null;
  // See TrunkLead.lastOutputMs.
  readonly lastOutputMs?: number | null;
}
const RoleReplySchema: Schema<RoleReply> = obj({ id: int, question: str, attempts: arr(lazy(() => TrunkBranch)) });
export const TrunkBranch: Schema<TrunkBranch> = obj({
  attemptID: int,
  replies: optional(arr(RoleReplySchema)),
  title: str,
  role: str,
  symbol: RoleSymbol,
  model: str,
  provider: str,
  effort: optional(Effort),
  state: lit("now", "done"),
  startedMs: optional(int),
  endedMs: optional(int),
  endReason: optional(AttemptEndReason),
  exitCode: optional(int),
  summary: optional(str),
  redo: int,
  blocks: arr(TrunkBlock),
  liveLabel: optional(str),
  lastOutputMs: optional(int),
});

export const TrunkLead = obj({
  attemptID: int,
  // The model this Lead attempt ran on.
  model: str,
  provider: str,
  // The effort the execution was admitted with; nil in items stored before it was recorded.
  effort: optional(Effort),
  kind: lit("plan", "check", "final", "conversation"),
  startedMs: optional(int),
  endedMs: optional(int),
  segmentID: str,
  blocks: arr(TrunkBlock),
  live: bool,
  // What the running Lead is doing now, from its latest running tool.
  liveLabel: optional(str),
  // Unix milliseconds of the call's latest output in this item: new thinking,
  // commentary, answer or output text, its plan, a tool or subagent step, a
  // role call, or an approval request or answer. Bremen's own notes,
  // keep-alives and retries do not count. Text is saved in chunks, so it can
  // trail the provider by up to about a second. A command running in a tool
  // adds nothing until it ends, so check liveLabel too. Nil before the first
  // output (count from startedMs) and in items saved before it was recorded.
  // A Lead turn split by role calls has an item per stretch; the attempt's
  // latest output is the largest value among its items.
  lastOutputMs: optional(int),
});
export type TrunkLead = Infer<typeof TrunkLead>;

export const TrunkItem = cases({
  gap: obj({ id: str, text: str }),
  user: obj({ id: str, text: str, delivery: optional(str) }),
  lead: obj({ _0: TrunkLead }),
  branch: obj({ _0: TrunkBranch }),
  notice: obj({ id: str, text: str }),
  // A failure outside any attempt, drawn as a red node on the trunk. title
  // names it in a few words ("Signed out", "Interrupted by restart"); detail
  // explains it and what to do, nil when the entry holds no explanation (a
  // pause right after the failure that already says why). text is detail,
  // or the entry's label without one, as before titles. Items saved before
  // titles have neither field.
  problem: obj({ id: str, text: str, title: optional(str), detail: optional(str) }),
  question: obj({ id: str, text: str, author: optional(ProseAuthor) }),
});
export type TrunkItem = Infer<typeof TrunkItem>;

// Rust materializes these display items in the event transaction. IDs survive
// streaming; ordinal is order within this task, and revision changes with content.
// The open question sorts last at Number.MAX_SAFE_INTEGER in pages and find results.
// They are display identity, never execution authority. Pages count whole items.
export const ThreadItem = obj({
  id: str,
  ordinal: int,
  revision: int,
  value: TrunkItem,
  summary_text: optional(str),
  render: ThreadRender,
});
export type ThreadItem = Infer<typeof ThreadItem>;

// Delivery is separate from workflow acceptance: pending before submission,
// delivered after provider start succeeds, handled for a direct core answer, or
// cancelled only when known not to have been sent. Stopping preserves delivery
// evidence. In-flight/uncertain and historical receipts have nil state. A start
// proven not sent restores only its newly pending receipts; first delivery is retained.
// The reply carries queued follow-ups independently of its display-item page.
// Delivered messages appear through item revisions; queue rows never project prose.
export const MessageDelivery = obj({
  // Authoritative current text for a follow-up; nil in historical snapshots.
  // An edit receipt refreshes the original message. Deleted messages have empty text.
  text: optional(str),
  // Undelivered messages can request edits; admitted execution may temporarily
  // refuse them. The store rechecks atomically and expected_text rejects stale edits.
  editable: optional(bool),
  // A deletion tombstone. Suppress the original message; do not treat it as new input.
  deleted: optional(bool),
  message_id: int,
  state: optional(lit("pending", "delivered", "handled", "cancelled")),
  delivered_ms: optional(int),
  attempt_id: optional(int),
  // The role call the user wrote to directly; nil is the Lead.
  to_attempt: optional(int),
  // Queued for the Lead's next wake (its turn ends, or its roles report);
  // send_queued_now sends it at once instead.
  held: optional(bool),
});
export type MessageDelivery = Infer<typeof MessageDelivery>;

// open returns the last requested items (40 in the app). earlier returns items
// before an exclusive ordinal, later items after one, and around about half
// before an ordinal and the rest from it. changes returns upserts and deleted
// IDs after an exclusive revision. Only open/changes advance the client's head
// revision. has_earlier is present on pages and null on deltas; has_later is
// present only on later and around pages; total counts live items.
export const ThreadBatch = obj({
  items: arr(ThreadItem),
  deleted: arr(str),
  total: int,
  head_revision: int,
  has_earlier: nullable(bool),
  has_later: optional(bool),
  queued: arr(MessageDelivery),
  changes_revision: int,
});
export type ThreadBatch = Infer<typeof ThreadBatch>;

// Find's matches over the task's saved thread, in thread order: each item that
// shows the query, and how many times its shown words (not folded detail) hold it.
export const ThreadMatch = obj({ id: str, ordinal: int, count: int });
export type ThreadMatch = Infer<typeof ThreadMatch>;
export const ThreadMatches = obj({ matches: arr(ThreadMatch) });
// The task's whole saved conversation as Markdown, for copying it.
export const ThreadMarkdown = obj({ markdown: str });
// The thread ordinal of the role call a cited attempt of this task belongs
// to (a direct reply's is the call it answers); null for any other id.
export const ThreadCall = obj({ ordinal: nullable(int) });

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
  state: optional(lit("open", "merged", "closed")),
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

// What a failed connection check asks of the user, read beside its prose.
// The core decides the kind from typed errors, never from text.
// cli_missing: no executable was found, or the chosen path does not run.
// signed_out: the CLI is signed out; command signs it in.
// version_unsupported: the CLI's version explains the failure. found is the
// CLI's version and required the newest version Bremen was tested with. With
// cli_newer the CLI is newer than Bremen supports, so Bremen needs the update
// and command is nil; otherwise command updates the CLI.
// wrong_account: signed in to another account than the connected one, or to
// one Bremen cannot run on (an API key or an unsupported plan); command signs in.
// check_failed: anything else, including a stalled CLI and a used-up plan.
// command is the official terminal command, verified against the locked CLIs.
// cli_text is the error the check ran into, masked like diagnostics (accounts,
// tokens and the home folder) and at most 300 characters; it is Bremen's own
// wording when the CLI gave none, such as a timeout, and never the CLI's stderr.
export const ConnectionFailure = obj({
  kind: lit("cli_missing", "signed_out", "version_unsupported", "wrong_account", "check_failed"),
  found: optional(str),
  required: optional(str),
  cli_newer: optional(bool),
  command: optional(str),
  cli_text: optional(str),
});
export type ConnectionFailure = Infer<typeof ConnectionFailure>;

export const ClientConfiguration = obj({
  provider: str,
  executable: str,
  account: optional(str),
  // Display-only email from the last verified official CLI account handshake.
  // Existing usage reads also refresh this value for saved connections.
  // Claude publishes it after verified initialization, before the usage reply;
  // a later usage failure or timeout does not clear the email.
  // nil means unreported or not refreshed; account remains the opaque execution
  // identity. Show label/email separately and never use email as an approval key.
  account_email: optional(str),
  profile: optional(str),
  // Rename changes this display name and catalog.account_label. Execution
  // identity, model choices, permissions, limits and saved history stay intact.
  // A profile without an account is a durable registration awaiting login.
  // It is never an executable model choice. No credential is included here.
  label: optional(str),
  // Why the latest required connection check failed, including the checks the
  // app runs on its own at launch and before a task. nil after a passing check.
  connection_error: optional(str),
  // The kind of connection_error, set and cleared with it. Not saved, so nil
  // beside an error from an earlier run until the launch check finishes.
  // clients holds every saved account of every provider, so an account's
  // state is: account nil, awaiting login; no connection_error, ok;
  // connection_failure.kind signed_out, signed out; otherwise failed.
  connection_failure: optional(ConnectionFailure),
});
export type ClientConfiguration = Infer<typeof ClientConfiguration>;

export const AccountLabel = obj({ provider: str, account: str, product: str, label: str });
export type AccountLabel = Infer<typeof AccountLabel>;

// Current saved settings affected by account removal. Names are for the dialog;
// Role revisions and model identities form the confirmation receipt.
// Account removal lists role settings only. Crews use these definitions; pinned
// task snapshots retain their historical models and never appear in this list.
export const AccountUse = obj({ kind: lit("role_model"), role: RoleReference, name: str, model: ModelIdentity });
export type AccountUse = Infer<typeof AccountUse>;

// Adapter behavior for each source (user_instructions, project_instructions,
// skills, plugins, mcp, hooks). inherited allows the CLI's own loader; it does
// not prove that a particular file was read. isolated always includes a reason.
// Home reflects the setting for new tasks; existing tasks keep their snapshot.
// User/project instructions and settings hooks stay inherited in either mode.
export const CLIInheritance = obj({ item: str, state: lit("inherited", "isolated"), reason: optional(str) });
export type CLIInheritance = Infer<typeof CLIInheritance>;

// Home's connections is the ordered provider list used by Home and Settings.
// provider is the CLI/request/settings key; usage_provider joins model and quota IDs.
// model_menu_order preserves the model picker order, separately from Settings.
// display_name is the host-owned English label. brand_key selects a palette;
// unknown brands use a neutral color. multiple_accounts describes the provider;
// sign-in stays with the official CLI. None of these fields grants execution,
// credits or quota permission.
// Bremen's own copy of a provider's CLI, which tasks run. version is the copy
// tasks run now (none until the first download finishes). installing is a
// download in progress, its sizes in bytes. ready passed Bremen's check and
// replaces the copy once no task runs this CLI: on its own when automatic
// updates are on, or after Update (requested). unverified failed the check
// and is never used. failure keeps the current copy; retry_at_ms is when
// Bremen tries again on its own, none after Cancel. new_models are the
// models only the ready or unverified release offers; an unverified release
// whose catalog never arrived lists none.
export const CliCopy = obj({
  version: nullable(str),
  installing: nullable(obj({ version: str, received: int, total: nullable(int) })),
  ready: nullable(str),
  unverified: nullable(str),
  failure: nullable(obj({ version: nullable(str), message: str, retry_at_ms: nullable(int) })),
  new_models: arr(obj({ model: ModelIdentity })),
  requested: bool,
});
export type CliCopy = Infer<typeof CliCopy>;

// Whether Bremen's copy finds a sign-in on this Mac, read with the CLI's own
// status command before the CLI is connected; no model is called. account and
// plan come from Claude Code's status only. Null until the copy is installed
// and read, and for a connected CLI.
export const CliLogin = obj({ signed_in: bool, account: nullable(str), plan: nullable(str) });
export type CliLogin = Infer<typeof CliLogin>;

export const ProviderConnectionInfo = obj({
  provider: str,
  usage_provider: str,
  display_name: str,
  // The CLI's own name ("Claude Code") and the command that signs it in,
  // for messages that send the user to a terminal. The command runs Bremen's
  // copy by its full path once the copy is installed.
  cli_name: str,
  login_command: str,
  cli: optional(CliCopy),
  cli_login: optional(nullable(CliLogin)),
  brand_key: str,
  model_menu_order: int,
  multiple_accounts: bool,
  executable: optional(str),
  inheritance: arr(CLIInheritance),
});
export type ProviderConnectionInfo = Infer<typeof ProviderConnectionInfo>;

// BeginConnection checks the existing official CLI login and returns Home.
// Read Home on native change notifications until terminal.
// stages retains transitions between refreshes; no stage calls a model.
// error explains a failed connection and failure gives its kind; existing
// account bindings stay intact. CancelConnection drops the provider's queued
// check at once and stops its running one when the CLI's current read returns
// (up to that read's timeout), saving nothing; Home then shows cancelled.
// cancelled records interrupted connection metadata. Reconnection preserves
// saved account caps, labels and model permissions. Validation stays in core.
// Only connected, failed and cancelled are terminal (idle).
const ConnectionStage = lit(
  "finding_executable", "checking_login", "signing_in", "loading_models", "connected", "failed", "cancelled",
);
export const CLIConnectionProgress = obj({
  provider: str,
  account: optional(str),
  profile: optional(str),
  label: optional(str),
  stage: ConnectionStage,
  stages: arr(ConnectionStage),
  executable: optional(str),
  error: optional(str),
  failure: optional(ConnectionFailure),
  inheritance: arr(CLIInheritance),
});
export type CLIConnectionProgress = Infer<typeof CLIConnectionProgress>;

// The CLI's own sign-in that Bremen runs, at most one at a time: running
// while the CLI waits for the browser, else the last one that ended without
// signing in, with error saying why. account is the saved account signing in
// again, nil for a CLI not connected yet. adding is Add account's sign-in of
// a new account, which belongs to no account line. A finished sign-in goes
// away and that account's connection check starts.
export const SignInProgress = obj({
  provider: str,
  account: optional(str),
  adding: optional(bool),
  running: bool,
  error: optional(str),
});
export type SignInProgress = Infer<typeof SignInProgress>;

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
export const TaskNotificationState = obj({
  id: int,
  request: str,
  title: nullable(str),
  status: nullable(TaskStatus),
  // Set while the task waits on a usage limit.
  limit: nullable(LimitCause),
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

// Open PR for a task where one role works alone, read from its worktree:
// the branch, the starting branch the PR goes into, the remote (nil without
// one), the branch's commit, the commits the remote lacks by subject (newest
// first) and the files Bremen commits first, by path. Git's ignored files are
// not among them.
export const PullRequestPlan = obj({
  branch: str,
  base: str,
  remote: nullable(str),
  head: str,
  commits: arr(str),
  uncommitted: arr(str),
});
export type PullRequestPlan = Infer<typeof PullRequestPlan>;
// Where Open PR stopped. no_remote: nothing pushed. push_rejected: the remote
// refused the branch (it is ahead, or a rule). push_failed: any other push
// failure. gh_missing, gh_signed_out: pushed, but no GitHub CLI or no account
// signed in to it. create_failed: pushed, but gh could not open or read the PR.
export const PullRequestStop = lit("no_remote", "push_rejected", "push_failed", "gh_missing", "gh_signed_out", "create_failed");
export type PullRequestStop = Infer<typeof PullRequestStop>;
// A task's latest Open PR, until the next starts. working while Git and gh
// run; then stop and Git's or gh's last lines, or no stop once the PR shows
// among the task's pull requests. id names the job OpenPullRequest answered.
export const PullRequestJob = obj({
  id: int,
  task_id: int,
  branch: str,
  remote: nullable(str),
  working: bool,
  stop: nullable(PullRequestStop),
  text: nullable(str),
});
export type PullRequestJob = Infer<typeof PullRequestJob>;
export const OpenPullRequestReply = obj({ job: int });
// What Merge into main would bring into the local starting branch. remote: a
// PR's remote; the card asks to merge only without one. commits: the branch's
// commits the starting branch lacks. uncommitted: files Bremen commits first,
// as Open PR lists them. moved_on: the starting branch has commits the branch
// lacks, so Bremen rebases first. pushed: the branch is on a remote, so it is
// not rebased. kept: the user chose Keep the branch at this commit.
export const MergePlan = obj({
  branch: str,
  base: str,
  remote: nullable(str),
  head: str,
  base_head: str,
  commits: int,
  uncommitted: arr(str),
  moved_on: bool,
  pushed: bool,
  kept: bool,
});
export type MergePlan = Infer<typeof MergePlan>;
// Where Merge into main stopped, with both branches and the files as they
// were. moved_on: the starting branch moved on and the branch was pushed.
// conflict: rebasing conflicted in files. local_changes: the starting
// branch's checkout has uncommitted changes to files the merge changes.
// failed: Git refused some other way, its lines in text.
export const MergeStop = lit("moved_on", "conflict", "local_changes", "failed");
export type MergeStop = Infer<typeof MergeStop>;
export const MergeOutcome = obj({
  stop: nullable(MergeStop),
  files: arr(str),
  text: nullable(str),
});
export type MergeOutcome = Infer<typeof MergeOutcome>;

export const HomeReply = obj({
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
  // and quit confirmation; notification_tasks holds running and alert states.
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

// Local and cached remote branches; default prefers origin/HEAD, then the local
// default. current describes the source checkout, not the new task location.
export const GitBranchRow = obj({
  name: str,
  // Unique even when a local and a remote branch share a name; the value sent as base.
  reference: str,
  commit: str,
  current: bool,
  default: bool,
});
export type GitBranchRow = Infer<typeof GitBranchRow>;
// A Git folder's checkout, read from .git/HEAD without running Git: the
// branch, or the commit's first 7 characters when detached; nil when the
// HEAD could not be read. Folders that are not Git have no entry.
export const FolderHead = obj({ path: str, branch: nullable(str) });
export type FolderHead = Infer<typeof FolderHead>;
export const ProjectInfoReply = obj({
  git: nullable(obj({
    branches: arr(GitBranchRow),
    // Legacy source metadata. New worktrees do not copy dirty files; 0.1 screens
    // do not display a warning or offer to import them.
    uncommitted: int,
  })),
  // With no repository: what Set up Git would commit, or the repository the
  // folder already belongs to.
  setup: nullable(oneOf(
    obj({ kind: lit("new"), files: int, bytes: int }),
    obj({ kind: lit("nested"), root: str }),
  )),
});
export type ProjectInfoReply = Infer<typeof ProjectInfoReply>;

// Files and folders for an @ mention: Git's tracked and untracked files that
// still exist, without ignored ones, a folder before what it holds. Paths are
// relative with / and no trailing /. truncated says the list stopped at its cap.
export const WorkspaceFilesReply = obj({
  entries: arr(obj({ path: str, folder: bool })),
  truncated: bool,
});
export type WorkspaceFilesReply = Infer<typeof WorkspaceFilesReply>;

export const TrashReply = obj({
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

// ---- Task view ---------------------------------------------------------------

export const WorkspaceLocation = obj({
  // A removed checkout retains its branch and diff. Disable Open while retired;
  // an explicit continuation recreates it, never a list or history read.
  retired: optional(bool),
  mode: lit("current", "git_worktree"),
  project: str,
  path: str,
  branch: optional(str),
  // Older records and commit-only bases have no base branch.
  base_branch: optional(str),
  baseline_commit: optional(str),
});
export type WorkspaceLocation = Infer<typeof WorkspaceLocation>;

// Both workspace modes share this shape. path preserves raw bytes; display_path
// may replace invalid UTF-8. Binary, large or unavailable text keeps metadata and
// marks patch_omitted. Nil line counts are unknown, not zero.
export const FileChange = obj({
  path: arr(int),
  display_path: str,
  status: lit("added", "modified", "deleted", "type_changed", "mode_changed"),
  additions: optional(int),
  deletions: optional(int),
  patch: optional(str),
  patch_omitted: bool,
});
export type FileChange = Infer<typeof FileChange>;

// Call boundaries exist only for workspace-writing attempts in managed Git
// worktrees. A missing end is not an empty diff. A boundary with a null commit
// and an error cannot be restored; old checkpoints omit workspace_snapshot.
// Restore and undo require an idle task and stop its terminal before backup. They write only paths changed between
// the backup and target snapshots, reset the index to HEAD, and keep snapshot-only
// files untracked. HEAD and branch positions stay put; admission waits for the
// resulting checkpoint. Lead and resumed writing sessions receive a Bremen notice
// on their next input; model conversations retain their existing messages.
export const WorkspaceSnapshot = obj({
  phase: lit("start", "end", "restore", "undo"),
  // For restore/undo this is the backup taken before changing files.
  commit: optional(str),
  error: optional(str),
  restore: optional(obj({
    attempt_id: int,
    target_commit: str,
    undo_of: optional(int),
    // An interrupted restore retains its lease. Undo its backup to recover;
    // if capture never saved a backup, retry the restore.
    pending: bool,
    applied: bool,
  })),
});
export type WorkspaceSnapshot = Infer<typeof WorkspaceSnapshot>;
export const WorkspaceSnapshotCheckpoint = obj({
  id: int,
  task_id: int,
  attempt_id: optional(int),
  created_ms: int,
  // SHA-256 workspace fingerprint; never a Git tree or commit id.
  workspace_revision: str,
  workspace_snapshot: optional(WorkspaceSnapshot),
});
export type WorkspaceSnapshotCheckpoint = Infer<typeof WorkspaceSnapshotCheckpoint>;

export const AttemptSnapshotsReply = obj({
  // True means the snapshots may include terminal/user writes. Show shared
  // workspace changes, without attributing the whole diff to this role.
  terminal_overlap: bool,
  // Show call changes only after a writing attempt ends, with a saved boundary
  // including a failed capture. No boundaries means read-only, unmanaged or older
  // history; it must not appear as an unrecorded change.
  attempt_id: int,
  // Core reads the call's saved end state. Never infer this from missing snapshots
  // or task-wide running: the Lead can keep working after this call ends.
  running: bool,
  writes_workspace: bool,
  // Echo with the current control and workflow revisions for restore/undo.
  checkpoint_id: optional(int),
  start: optional(WorkspaceSnapshotCheckpoint),
  end: optional(WorkspaceSnapshotCheckpoint),
  // Includes incomplete restores so their backup can be used to recover.
  latest_restore: optional(WorkspaceSnapshotCheckpoint),
});
export type AttemptSnapshotsReply = Infer<typeof AttemptSnapshotsReply>;

export const AttemptDiffReply = obj({
  terminal_overlap: bool,
  attempt_id: int,
  start_commit: str,
  end_commit: str,
  files: arr(FileChange),
  // Same limits and binary/omitted patch semantics as the task Git diff.
  patch: arr(int),
  total_bytes: int,
  truncated: bool,
});
export type AttemptDiffReply = Infer<typeof AttemptDiffReply>;

// Task-wide durable footer, present even when its role call is outside the loaded
// history page. later_calls counts saved workspace-writing role attempts after
// the target and before the original rewind; read-only calls and Lead turns do
// not count. It describes later writing calls also rewound, not all later calls.
// execution_started uses admission's input checkpoint, never wall-clock order;
// once true, a successful footer stays hidden even after execution finishes or
// the app reopens. A failed footer and its recovery action persist until recovery.
export const WorkspaceRestoreStatus = obj({
  checkpoint_id: int,
  checkpoint: WorkspaceSnapshotCheckpoint,
  role: str,
  later_calls: int,
  execution_started: bool,
});
export type WorkspaceRestoreStatus = Infer<typeof WorkspaceRestoreStatus>;

export const WorkspaceChanges = obj({
  // true is an expected writer/read race or held Git operation lock.
  // It is not an empty comparison or a failure.
  // Keep the last files and retry Diff after activity changes; older replies
  // omit this field. A false value carries a stable display comparison.
  updating: optional(bool),
  location: WorkspaceLocation,
  baseline_available: bool,
  files: arr(FileChange),
});
export type WorkspaceChanges = Infer<typeof WorkspaceChanges>;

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
  tests: arr(obj({
    label: str,
    passed: bool,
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
//   names which of tasks.sqlite, tasks.sqlite-wal and tasks.sqlite-shm exist.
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
// Draft IDs are caller-generated ASCII tokens; NewTask assigns selected attachments to
// the created task. Existing task imports use task_id directly.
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

// User-only PTY contract. Opening a terminal lazily starts one login shell in
// its task/Chat workspace. Detaching the task or hiding the window keeps it.
// Archive, Trash, Delete, workspace restore/move and app exit stop its session.
// Shell exit is retained until an explicit restart; app restart retains neither
// shell nor output. id changes after restart. A request with an old id or a
// cursor past the output fails with stale_terminal; rejoin with terminal_open.
// Bytes never enter task history, provider input, Lead or role tools.
export const TerminalState = obj({
  id: str,
  running: bool,
  exit_code: optional(int),
  signal: optional(int),
  error: optional(str),
});
export type TerminalState = Infer<typeof TerminalState>;
export const TerminalReadReply = obj({
  state: TerminalState,
  // At most 64 KiB of raw PTY bytes as base64, including escape sequences and
  // split UTF-8. Feed the decoded Uint8Array to xterm.write and request again
  // only after its callback. Keep one read in flight. Read on the terminal
  // change notice while attached; hidden terminals drain into a 512 KiB ring
  // independently. There is no unbounded event backlog.
  offset: int,
  next_offset: int,
  bytes: str,
  // Older bytes were discarded; reset the emulator before applying this chunk.
  // The retained suffix need not begin at an escape sequence/UTF-8 boundary.
  truncated: bool,
});
export type TerminalReadReply = Infer<typeof TerminalReadReply>;
// Partial writes acknowledge only bytes accepted by the PTY. Keep one write in
// flight and retry its unaccepted suffix; never resend an acknowledged prefix.
// Each write accepts at most 64 KiB. onData uses UTF-8; onBinary uses byte values.
export const TerminalWriteReply = obj({ written: int });
export type TerminalWriteReply = Infer<typeof TerminalWriteReply>;

// Explicitly ends the shell/session and releases its buffered output. Hiding
// the terminal pane must not call this. A later open starts a fresh shell.
export const TerminalCloseReply = obj({ closed: isTrue });

// The shell's core-changed event: what the page reads again. A hint only; the
// replies it leads to carry the data.
export interface CoreChange {
  // Bits of Scope in app/model.ts. Task: open task views. Home: the sidebar's
  // tasks, accounts, usage and teams. Storage: the storage status. Terminal:
  // an open terminal's output or state.
  readonly scopes: number;
  // With the task bit, the tasks whose views changed; null for every view, as
  // when rows of teams or accounts changed.
  readonly tasks: readonly number[] | null;
}
