import Foundation

// The work-record API has its own contract in host/work_api.rs and fixtures;
// the legacy task/team types below do not decode those records yet.
// start_job accepts task_id/request_id/role_id/purpose and returns the new job
// without waiting for completion. Its start receipt is durable acceptance only;
// dispatch_error records a known failure before the worker took ownership.
// Retrying the same request returns that job without launching it again.
// resume_job and interrupt_job use the job's existing conversation. Approval,
// uncertain-message retry and cleanup recovery use the conversation API.
// execution reports the actual run; questions and reports are separate records.
// A non-null answer closes a question; its required decision_id is created in
// the same transaction. Retrying the same text keeps that original decision ID.
// Reports retain their author and pinned source/artifact versions.
// job.role is a copied team preset. Promoting a conversation preserves its ID,
// messages and settings, so that preset may differ from conversation.settings.
// Start validates the selected model against that role in the current task team;
// it never silently replaces a promoted conversation's settings.
// task.revision detects task edits; team_revision identifies an applied team copy.
// Changing the task team preserves existing jobs and conversation settings.
// task_list.revision detects concurrent edits; items have editor-owned IDs,
// text, job_ids within the task, and explicit done flags, not inferred progress.
// read_task.decisions and list_decisions contain active decision histories:
// root_id is stable; current_id selects the current entry in entries. Canceled
// histories have no current_id and require include_inactive or a history read.
// list_waiting returns all open questions and live approvals still needing a
// user response. Stable item IDs and optional task/job/conversation scope IDs
// let the UI exclude requests already visible. Approval receipts stay live-only.
// Source references pin an immutable revision.

// Wire values are encoded and decoded on the Rust queue as well as read by UI.
// Protocol inference also keeps property-wrapper storage nonisolated; marking
// wrapped structs nonisolated directly is rejected by Swift's storage checks.
nonisolated protocol NativeValue: Sendable {}

// A nullable wire field is still required to be present. Synthesized Optional
// decoding would also accept a missing key, hiding an incompatible core reply.
@propertyWrapper
struct RequiredNullable<Value: Codable & Equatable & Sendable>: Codable, Equatable, NativeValue {
  var wrappedValue: Value?
  init(wrappedValue: Value?) { self.wrappedValue = wrappedValue }
  init(from decoder: Decoder) throws {
    let value = try decoder.singleValueContainer()
    wrappedValue = try value.decodeNil() ? nil : value.decode(Value.self)
  }
  func encode(to encoder: Encoder) throws {
    var value = encoder.singleValueContainer()
    if let wrappedValue { try value.encode(wrappedValue) } else { try value.encodeNil() }
  }
}

struct ExecutionReference: Codable, Equatable, NativeValue {
  let id: Int64
  let revision: Int64
}

struct ModelIdentity: Codable, Equatable, Hashable, NativeValue {
  let provider: String
  let account: String
  let product: String
  let model: String
}

struct RoleReference: Codable, Equatable, NativeValue {
  let id: Int64
  let revision: Int64
}

enum RoleSymbol: String, Codable, CaseIterable, NativeValue {
  case compass, code, sparkles, pen, brush, eye, flask, book, bug, layers, nodes, cursor
  case magnifyingGlass = "magnifying_glass"
  case shieldCheck = "shield_check"
}

enum CallPurpose: String, Codable, NativeValue {
  case work, review
  case readOnly = "read_only"
  case followUp = "follow_up"
}

struct RoleFunction: Codable, Equatable, NativeValue {
  var id: String
  var name: String
  var instructions: String
  var calls_model: Bool
}

struct RoleDefinition: Codable, Equatable, NativeValue {
  // Internal tool requirement, preserved through edits, not a user permission.
  // Missing on historical roles means false.
  var requires_computer_use: Bool? = nil
  var fresh_session: Bool? = nil
  var speed: Speed = .standard
  var model: ModelIdentity?
  var effort: Effort? = nil
  var name: String
  var instructions: String
  var symbol: RoleSymbol = .sparkles
  var functions: [RoleFunction] = []
}

struct RoleRevision: Decodable, Equatable, NativeValue, Identifiable {
  // Core's tool blocker, shared with execution admission (currently Computer Use).
  // Nil means no known tool blocker, not that model/account/effort/limits are ready.
  // Read-only display data; never a setting or permission. Historical replies may omit it.
  var tool_unavailability: String? = nil
  let reference: RoleReference
  let definition: RoleDefinition
  var id: Int64 { reference.id }
}

struct ModelCapability: Codable, Equatable, NativeValue {
  let model: ModelIdentity
  let effort: EffortSupport
  // CLI-advertised default; absent when the CLI or older settings omit it.
  var default_effort: Effort? = nil
  // Reported by the provider, but display-only: never offer as executable choices.
  let unavailable_efforts: [UnavailableEffort]
  var speeds: [Speed] = []
  var unavailable_speeds: [UnavailableSpeed] = []
  // User-chosen connection name, for display only. Identity always includes account.
  var account_label: String? = nil
}

// Only advertised and verified speeds are selectable; Antigravity has no picker.
enum Speed: String, Codable, CaseIterable, NativeValue {
  case standard, fast, ultrafast
  var label: String { rawValue == "ultrafast" ? "Ultrafast" : rawValue.capitalized }
}
struct UnavailableSpeed: Codable, Equatable, NativeValue {
  let value: Speed
  let reason: String
  var provider_reason: String? = nil
  var message: String {
    switch reason {
    case "additional_billing": return "Extra credits and API billing aren't allowed."
    case "credits_not_allowed": return "Turn on extra credits for this Claude account first."
    case "credits_disabled": return "Usage credits are off for this Anthropic account."
    case "provider_disabled": return "The provider doesn't allow this speed for the account."
    default: return "Availability or billing path unknown"
    }
  }
}

struct UnavailableEffort: Codable, Equatable, NativeValue {
  let value: String
  let reason: EffortUnavailableReason
}

enum EffortUnavailableReason: String, Codable, NativeValue {
  case uncontrolledDelegation = "uncontrolled_delegation"

  var message: String {
    switch self {
    case .uncontrolledDelegation:
      return "Unavailable because \(Product.name) can't control subagent delegation."
    }
  }
}

// New selections must contain Lead; selecting a specialist alone is rejected.
// References are optimistic revisions, so stale selections must be reloaded.
enum CrewSelection: Encodable, NativeValue {
  case role(RoleReference)
  case team(ExecutionReference)
  case adHoc(roles: [RoleReference])
  private enum Key: String, CodingKey { case kind, role, team, roles }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .role(let role):
      try fields.encode("role", forKey: .kind)
      try fields.encode(role, forKey: .role)
    case .team(let team):
      try fields.encode("team", forKey: .kind)
      try fields.encode(team, forKey: .team)
    case .adHoc(let roles):
      try fields.encode("ad_hoc", forKey: .kind)
      try fields.encode(roles, forKey: .roles)
    }
  }
}

// One pickable team: a single role or a saved team. Screens call it a team;
// "crew" is the code and wire name.
enum Crew: Decodable, NativeValue, Identifiable {
  case role(RoleRevision)
  case team(ExecutionSnapshot)
  enum ID: Hashable { case role(Int64), team(Int64) }
  private enum Key: String, CodingKey { case kind, value }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    switch try fields.decode(String.self, forKey: .kind) {
    case "role": self = .role(try fields.decode(RoleRevision.self, forKey: .value))
    case "team": self = .team(try fields.decode(ExecutionSnapshot.self, forKey: .value))
    default:
      throw DecodingError.dataCorruptedError(
        forKey: .kind, in: fields, debugDescription: "Unknown crew kind")
    }
  }
  var id: ID {
    switch self {
    case .role(let role): return .role(role.id)
    case .team(let team): return .team(team.id)
    }
  }
  var name: String {
    switch self {
    case .role(let role): return role.definition.name
    case .team(let team): return team.config.name
    }
  }
  var selection: CrewSelection {
    switch self {
    case .role(let role): return .role(role.reference)
    case .team(let team): return .team(team.reference)
    }
  }
}

struct CrewsReply: Decodable, NativeValue {
  let crews: [Crew]
  let models: [ModelCapability]
  // The current saved default is included after crew deletion so one response
  // updates both the list and the default, without reloading Home.
  let default_team: ExecutionReference
}

struct RolesReply: Decodable, NativeValue {
  let roles: [RoleRevision]
  let models: [ModelCapability]
}

// A crew stores role membership only. Edit or duplicate the role to change settings.
struct RoleBinding: Encodable, NativeValue {
  let role: RoleReference
  var required = false
}
extension RoleBinding {
  init?(_ member: ExecutionSnapshot.Configuration.Member) {
    guard let role = member.definition else { return nil }
    self.init(role: role, required: member.required)
  }
}

enum Effort: Codable, Equatable, Hashable, NativeValue {
  case level(String)
  case modelDefined
  private enum Key: String, CodingKey { case kind, value }
  init(from decoder: Decoder) throws {
    if let legacy = try? decoder.singleValueContainer().decode(String.self) {
      self = .level(legacy)
      return
    }
    let fields = try decoder.container(keyedBy: Key.self)
    switch try fields.decode(String.self, forKey: .kind) {
    case "level": self = .level(try fields.decode(String.self, forKey: .value))
    case "model_defined": self = .modelDefined
    default: throw DecodingError.dataCorruptedError(forKey: .kind, in: fields, debugDescription: "Unknown effort")
    }
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .level(let value):
      try fields.encode("level", forKey: .kind)
      try fields.encode(value, forKey: .value)
    case .modelDefined: try fields.encode("model_defined", forKey: .kind)
    }
  }
}

enum EffortSupport: Codable, Equatable, NativeValue {
  case levels([String])
  case modelDefined
  private enum Key: String, CodingKey { case kind, values }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    switch try fields.decode(String.self, forKey: .kind) {
    case "levels": self = .levels(try fields.decode([String].self, forKey: .values))
    case "model_defined": self = .modelDefined
    default: throw DecodingError.dataCorruptedError(forKey: .kind, in: fields, debugDescription: "Unknown effort support")
    }
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .levels(let values):
      try fields.encode("levels", forKey: .kind)
      try fields.encode(values, forKey: .values)
    case .modelDefined: try fields.encode("model_defined", forKey: .kind)
    }
  }
  var choices: [Effort] {
    switch self {
    case .levels(let values): return values.map(Effort.level)
    case .modelDefined: return [.modelDefined]
    }
  }
  func supports(_ effort: Effort) -> Bool { choices.contains(effort) }
}

enum EffortPreference: Codable, Equatable, NativeValue {
  case auto
  case fixed(Effort)
  private enum Key: String, CodingKey { case mode, value }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    switch try fields.decode(String.self, forKey: .mode) {
    case "auto": self = .auto
    case "fixed": self = .fixed(try fields.decode(Effort.self, forKey: .value))
    default: throw DecodingError.dataCorruptedError(forKey: .mode, in: fields, debugDescription: "Unknown effort preference")
    }
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .auto: try fields.encode("auto", forKey: .mode)
    case .fixed(let effort):
      try fields.encode("fixed", forKey: .mode)
      try fields.encode(effort, forKey: .value)
    }
  }
  var effort: Effort? {
    if case .fixed(let effort) = self { return effort }
    return nil
  }
}

enum ModelPreference: Codable, Equatable, NativeValue {
  case auto
  case fixed(ModelIdentity)
  private enum Key: String, CodingKey { case mode, value }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    switch try fields.decode(String.self, forKey: .mode) {
    case "auto": self = .auto
    case "fixed": self = .fixed(try fields.decode(ModelIdentity.self, forKey: .value))
    default:
      throw DecodingError.dataCorruptedError(
        forKey: .mode, in: fields, debugDescription: "Unknown model preference")
    }
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .auto: try fields.encode("auto", forKey: .mode)
    case .fixed(let model):
      try fields.encode("fixed", forKey: .mode)
      try fields.encode(model, forKey: .value)
    }
  }
  var model: ModelIdentity? {
    if case .fixed(let model) = self { return model }
    return nil
  }
}

// Shared by a single role, a saved team and an ad-hoc role composition.
struct ExecutionSnapshot: Decodable, NativeValue, Identifiable {
  enum Composition: String, Decodable, Sendable {
    case savedTeam = "saved_team"
    case adHoc = "ad_hoc"
  }
  struct Configuration: Decodable, Sendable {
    struct Preferences: Decodable, Sendable {
      let model: ModelPreference
      let effort: EffortPreference
    }
    struct Member: Decodable, Sendable, Identifiable {
      struct Execution: Decodable, Sendable {
        let model: ModelPreference?
        let effort: EffortPreference?
        // The role speed pinned when the task started; older snapshots may omit it.
        let speed: Speed?
      }
      let id: String
      let definition: RoleReference?
      let name: String
      let instructions: String
      // Same core tool blocker as RoleRevision.tool_unavailability. Display the
      // reason verbatim; do not infer it from requires_computer_use. Recomputed
      // on read even for pinned historical tasks; nil only means no tool blocker,
      // not that model/account/effort/limits or runtime approval are ready.
      let tool_unavailability: String?
      let requires_computer_use: Bool?
      let symbol: RoleSymbol
      let required: Bool
      // A model/effort mismatch blocks new tasks until the user selects a supported value.
      let effort_requires_selection: Bool
      // Present only in a task snapshot; a saved crew uses its role definition.
      let execution: Execution?
    }
    let name: String
    let instructions: String
    // Historical snapshots may be unbound or use a different lead. Current saved crews use Lead.
    let orchestrator: String?
    let preferences: Preferences?
    let roles: [Member]
    let composition: Composition
    // Explicit limit-answer changes for this task; the original configuration stays pinned.
    let runtime_models: [String: Preferences]?
    func model(for member: Member) -> ModelIdentity? {
      (runtime_models?[member.id]?.model ?? member.execution?.model ?? preferences?.model)?.model
    }
    func effort(for member: Member) -> Effort? {
      guard !member.effort_requires_selection else { return nil }
      return (runtime_models?[member.id]?.effort ?? member.execution?.effort ?? preferences?.effort)?.effort
    }
  }
  let reference: ExecutionReference
  let config: Configuration
  var id: Int64 { reference.id }
}

// can_continue permits continueTo100 only for a Bremen cap
// with a known, unexpired reset. A provider limit cannot be bypassed.
// Continue-to-100 applies only to this task/model/window/reset. Credit checks
// use this model's provider/account permission; the UI must not infer it from a sibling account.
// waiting describes an explicit wait in the current app session; restart does not resume it.
// Displayed usage below the limit does not clear this question or a provider rejection.
// Retrying checks execution eligibility again; waiting remains an explicit option.
struct LimitQuestion: Codable, Equatable, NativeValue {
  var window: String? = nil
  var can_continue: Bool = false
  let role: String
  let model: ModelIdentity
  var effort: Effort? = nil
  let resets_ms: Int64
  let reason: String
  let models: [ModelCapability]
  let waiting: Bool
}

enum LimitChoice: Encodable, NativeValue {
  // retry tries the same model again now; admission reads usage fresh.
  case wait, stop, continueTo100, retry
  case switchModel(ModelIdentity, effort: Effort? = nil)
  private enum Key: String, CodingKey { case choice, model, effort }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .continueTo100: try fields.encode("continue_to_100", forKey: .choice)
    case .wait: try fields.encode("wait", forKey: .choice)
    case .stop: try fields.encode("stop", forKey: .choice)
    case .retry: try fields.encode("retry", forKey: .choice)
    case .switchModel(let model, let effort):
      try fields.encode("switch", forKey: .choice)
      try fields.encode(model, forKey: .model)
      try fields.encodeIfPresent(effort, forKey: .effort)
    }
  }
}

enum ProcessOwner: Codable, Equatable, NativeValue {
  case attempt(Int64)
  case command(Int64)
  private enum Key: String, CodingKey { case attempt_id, command_id }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    guard fields.contains(.attempt_id) != fields.contains(.command_id) else {
      throw DecodingError.dataCorrupted(
        .init(codingPath: decoder.codingPath, debugDescription: "Expected one process owner"))
    }
    self =
      try fields.contains(.attempt_id)
      ? .attempt(fields.decode(Int64.self, forKey: .attempt_id))
      : .command(fields.decode(Int64.self, forKey: .command_id))
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .attempt(let id): try fields.encode(id, forKey: .attempt_id)
    case .command(let id): try fields.encode(id, forKey: .command_id)
    }
  }
}

// pending.kind == "codex_user_input" preserves the official questions in
// detail.params. Send {answers:{questionID:{answers:[text]}}} using the same
// respondElicitation envelope. No selection or timer supplies an answer.
// For pending.kind == "mcp_elicitation", detail.params preserves serverName,
// message and mode. Form modes carry requestedSchema (properties/required);
// URL mode carries url/elicitationId. Render provider text as untrusted content.
// Submit respondElicitation with the current session, revision and prompt id.
// Accept sends only entered fields; do not fill defaults as implicit consent.
// Decline/cancel omit content. Cancel dismisses the request, not the task.
// Invalid fields keep the prompt pending; stale/replayed responses are rejected.
// Form answers stay in memory and are not persisted in task history.
enum ElicitationDecision: String, Codable, NativeValue {
  case accept, decline, cancel
}

struct ApprovalPrompt: Codable, Equatable, NativeValue {
  let id: UInt64
  let kind: String
  let detail: JSON
  // Platform choices are not preselected. Echo response through respondNative.
  // Codex item/permissions/requestApproval carries requested paths in
  // detail.params.permissions and an optional reason; it needs no command
  // preview. Choices carry turn/session grants or decline through this contract.
  // A permission decline has empty permissions, without a decision string.
  // Question kinds use respondElicitation instead: codex_user_input answers by
  // question ID, claude_user_input by the exact question text. Both retain params.
  var choices: [NativeApprovalChoice] {
    detail["choices"].items.map { NativeApprovalChoice(label: $0["label"].text, response: $0["response"]) }
  }

  // Observed command facts only. Missing facts are explicit; omitted or clipped
  // targets require consulting the saved tool history. None authorizes cleanup.
  var cleanupDescription: String { Self.cleanupDescription(detail) }
  static func cleanupReferences(_ detail: JSON) -> [TimelineReference] {
    detail["targets"].items.compactMap { target in
      if target["tool_id"].int > 0 { return TimelineReference(kind: .tool, id: target["tool_id"].int) }
      if target["command_id"].int > 0 { return TimelineReference(kind: .command, id: target["command_id"].int) }
      return nil
    }
  }
  static func cleanupDescription(_ detail: JSON) -> String {
    let targets = detail["targets"].items
    guard !targets.isEmpty else { return "Command: unknown\nDirectory: unknown" }
    var lines = targets.map { target in
      let command = target["command"].text
      let directory = target["working_directory"].text
      var text = "Command: \(command.isEmpty ? "unknown" : command)\nDirectory: \(directory.isEmpty ? "unknown" : directory)"
      if target["tool_id"].int > 0 { text += "\nTool record #\(target["tool_id"].int)" }
      if target["truncated"].flag { text += "\nTruncated. Open the raw record for the full command." }
      return text
    }
    if detail["targets_omitted"].flag {
      lines.append("More commands aren't shown. See the task history.")
    }
    return lines.joined(separator: "\n\n")
  }
}

// Provider-observed steps only. Codex resets the list each turn; Claude and Antigravity
// currently return nil. Stopped/inactive attempts, restart without a live worker,
// and recovery also return nil; reattaching to a live worker retains its list.
struct NativePlan: Codable, Equatable, NativeValue {
  struct Step: Codable, Equatable, Sendable {
    enum Status: String, Codable, Sendable {
      case pending, completed
      case inProgress = "in_progress"
    }
    let step: String
    let status: Status
  }
  let attempt_id: Int64
  let role: String
  let turn_id: String
  let steps: [Step]
}

struct QuestionOption: Codable, Equatable, NativeValue {
  let label: String
  let description: String
  let recommended: Bool
  // A workspace-relative file that shows this choice; the host checked it exists.
  var preview: String? = nil
}

// Revisions identify accepted actions. Display evidence cannot authorize execution.
// Store-backed fields share a read transaction; runtime state comes from the live worker.
struct ControlSnapshot: Codable, Equatable, NativeValue {
  let session: String
  let revision: UInt64
  let workflow_revision: Int64
  let running: Bool
  // A live worker is waiting on official account/usage metadata, without model
  // calls. Stop/quit interrupts the wait. No automatic retry after app restart,
  // uncertain input delivery, sign-out or unconfirmed cleanup.
  var retrying_connection: Bool? = nil
  var connection_retry_at_ms: Int64? = nil
  let cancelling: Bool
  let recovering: Bool
  @RequiredNullable var recovery: ProcessOwner?
  // Saved commands or observed surviving processes and paths for the blocked
  // owner. Display facts never count as cleanup evidence.
  @RequiredNullable var recovery_detail: JSON?
  // Saved checkpoint that needs explicit acceptance of external file changes.
  @RequiredNullable var workspace_conflict: Int64? = nil
  @RequiredNullable var pending: ApprovalPrompt?
  @RequiredNullable var status: String?
  // Pending native request (or Lead question) uses the task's pinned role identity.
  var requesting_role: RoleIdentity? = nil
  // Requests behind the displayed request, excluding the displayed one.
  var queued_requests: UInt64? = nil
  var running_commands: [RunningCommandData]? = nil
  // Only the current delegated lease owner is stoppable; never the waiting Lead.
  var running_role: RunningRoleData? = nil
  // Machine account/transport evidence; nil while running or after a normal stop.
  var lead_stop_reason: LeadStopReason? = nil
  let can_run: Bool
  // Enable TaskAction.resume for a user-stopped task; Run does not reset cancellation.
  var can_resume: Bool? = nil
  // Legacy field, always false. User input goes to Lead; ask_role is removed.
  let can_ask_role: Bool
  // Stop also cleans up the saved owner after a crash; send its owner and workflow revision.
  let can_cancel: Bool
  @RequiredNullable var question: String?
  // team_ask choices appear only after provider cleanup and while this question
  // is pending. The recommended choice is first, never selected automatically.
  // Send its exact label as a user message with workflow_revision as reply_to;
  // free-form answers remain available. Empty for prose questions and other states.
  // Direct role questions temporarily hide these choices. The same Lead attempt's
  // question returns with its item identity; a new Lead attempt has a new identity.
  // Answered tool questions persist as Response timeline text with choices in detail.
  var question_options: [QuestionOption] = []
  // Optional one-line team_finish suggestion, exposed only after completion
  // with no execution, pending message, limit or cleanup. Empty input yields nil.
  // Accepting fills the composer; sending still requires a user action.
  @RequiredNullable var next_instruction: String? = nil
  @RequiredNullable var limit_question: LimitQuestion?
  @RequiredNullable var native_plan: NativePlan? = nil
  @RequiredNullable var waiting_until: Int64?
  let pending_messages: UInt64
}

// Last successful allocated-byte measurement of Bremen-owned data, including trash.
// Failure retains the previous bytes and timestamp with an error; before any
// successful measurement they are nil, never an inferred zero.
struct StorageStatus: Codable, Equatable, NativeValue {
  @RequiredNullable var bytes: UInt64?
  @RequiredNullable var measured_ms: UInt64?
  @RequiredNullable var error: String?
}

// Rust materializes these display items in the event transaction. IDs survive
// streaming; ordinal is order within this task, and revision changes with content.
// They are display identity, never execution authority. Pages count whole items.
struct ThreadItem: Codable, NativeValue {
  let id: String
  let ordinal: Int64
  let revision: UInt64
  let value: TrunkItem
  let summary_text: String?
  var render = ThreadRender()
}
// open returns the last requested items (40 in the app). earlier returns items
// before an exclusive ordinal. changes returns upserts and deleted IDs after an
// exclusive revision. Only open/changes advance the client's head revision.
// has_earlier is present on pages and null on deltas; total counts live items.
struct ThreadBatch: Codable, NativeValue {
  let items: [ThreadItem]
  let deleted: [String]
  let total: Int
  let head_revision: UInt64
  @RequiredNullable var has_earlier: Bool?
  let queued: [MessageDelivery]
  let changes_revision: UInt64
}
struct TimelineReference: Codable, Equatable, NativeValue {
  enum Kind: String, Codable, Sendable { case message, tool, command, verification }
  let kind: Kind
  let id: Int64
}

struct TaskRow: Decodable, Equatable, NativeValue, Identifiable {
  let project: String
  let workspace: String
  @RequiredNullable var status: TaskStatus?
  // Last stored activity at the latest Home snapshot. Home refreshes on task,
  // account and crew state changes; text chunks update the task view alone.
  @RequiredNullable var last_activity_ms: Int64?
  let id: Int64
  let request: String
  // Lead's name for the task; nil until its first decision names it.
  @RequiredNullable var title: String?
  let prepared: Bool
  let state: String
  // Oldest first, one per PR URL.
  let pull_requests: [TaskPullRequest]
  // Latest team_title value, else the request's first line as a muted provisional title.
  var name: String { title ?? request.taskTitle }
}
// A pull request a task opened, for its sidebar row, as Bremen last saw it in the
// task's own command output. The state is that observation's, not necessarily the
// current one; title and the diff size are nil when the output did not carry them.
struct TaskPullRequest: Decodable, Equatable, NativeValue {
  enum State: String, Decodable, Sendable { case open, merged, closed }
  let number: Int
  let url: String
  let state: State?
  var title: String? = nil
  var additions: UInt64? = nil
  var deletions: UInt64? = nil
}
struct TeamRow: Decodable, Equatable, NativeValue, Identifiable {
  let reference: ExecutionReference
  let config: JSON
  var id: Int64 { reference.id }
}
struct ClientConfiguration: Codable, Equatable, NativeValue {
  let provider: String
  let executable: String
  var account: String? = nil
  // Display-only email from the last verified official CLI account handshake.
  // Existing usage reads also refresh this value for saved connections.
  // Claude publishes it after verified initialization, before the usage reply;
  // a later usage failure or timeout does not clear the email.
  // nil means unreported or not refreshed; account remains the opaque execution
  // identity. Show label/email separately and never use email as an approval key.
  var account_email: String? = nil
  var profile: String? = nil
  // Rename changes this display name and catalog.account_label. Execution
  // identity, model choices, permissions, limits and saved history stay intact.
  var label: String? = nil
  // Connection metadata persisted per account and returned by HomeReply.
  // These are historical results, not a live CLI probe or execution permission.
  // A failed required check clears compatibility; cancellation retains it.
  // Version and catalog retain the last successful result; older hosts omit them.
  // A successful credit-permission metadata refresh updates them with its catalog;
  // disabling credits retains the last result without probing the CLI.
  // Never infer verification from a version alone. Model recommendation reasons
  // may use this account's version, e.g. "Not offered by your Codex CLI 0.153.4";
  // when absent, omit the version. CLI change detection/rechecking belongs to core.
  var cli_version: String? = nil
  var compatibility: CLICompatibility? = nil
  var model_catalog: CLIModelCatalog? = nil
  // A profile without an account is a durable registration awaiting login.
  // It is never an executable model choice. No credential is included here.
}

struct AccountLabel: Codable, Equatable, NativeValue {
  let provider: String
  let account: String
  let product: String
  let label: String
}

// Current saved settings affected by account removal. Names are for the dialog;
// Role revisions and model identities form the confirmation receipt.
// Account removal lists role settings only. Crews use these definitions; pinned
// task snapshots retain their historical models and never appear in this list.
enum AccountUse: Codable, Equatable, NativeValue {
  case roleModel(role: RoleReference, name: String, model: ModelIdentity)
  private enum Key: String, CodingKey {
    case kind, role, name, model
  }
  private enum Kind: String, Codable {
    case roleModel = "role_model"
  }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    let model = try fields.decode(ModelIdentity.self, forKey: .model)
    switch try fields.decode(Kind.self, forKey: .kind) {
    case .roleModel:
      self = .roleModel(role: try fields.decode(RoleReference.self, forKey: .role),
                        name: try fields.decode(String.self, forKey: .name), model: model)
    }
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .roleModel(let role, let name, let model):
      let kind: Kind = .roleModel
      try fields.encode(kind, forKey: .kind)
      try fields.encode(role, forKey: .role)
      try fields.encode(name, forKey: .name)
      try fields.encode(model, forKey: .model)
    }
  }
}

// removed=false is a read-only preview. Echo uses in confirmed_uses only after
// user confirmation; [] explicitly confirms removal without affected settings.
// Changed references are rejected: request a fresh preview and show it again.
// removed=true means model values are empty (no fallback), caps/snapshots are
// cleared, and the managed profile is gone. Default CLI logins are only unlinked.
// Provider credit permission and all task/attempt history remain unchanged.
// Running use or unconfirmed cleanup returns NativeFailure, never a preview.
// On success, uses describes what was cleared; its revisions are now historical.
// Home refreshes connections/usage/teams. Reload Roles or Crews for their new refs.
struct AccountRemovalReply: Decodable, NativeValue {
  let removed: Bool
  let uses: [AccountUse]
  let home: HomeReply
}

// Adapter behavior for each source (user_instructions, project_instructions,
// skills, plugins, mcp, hooks). inherited allows the CLI's own loader; it does
// not prove that a particular file was read. isolated always includes a reason.
struct CLIInheritance: Decodable, NativeValue {
  enum State: String, Decodable, Sendable { case inherited, isolated }
  let item: String
  let state: State
  let reason: String?
}
// Home's connections is the ordered provider list used by Home and Settings.
// provider is the CLI/request/settings key; usage_provider joins model and quota IDs.
// model_menu_order preserves the model picker order, separately from Settings.
// display_name and credits_tooltip are host-owned English labels. brand_key selects
// a Theme palette; unknown brands use a neutral color. multiple_accounts controls
// Add account only; the host still validates registration. None of these fields
// grants execution, credits or quota permission.
struct ProviderConnectionInfo: Decodable, NativeValue, Identifiable {
  var id: String { provider }
  let provider: String
  let usage_provider: String
  let display_name: String
  let brand_key: String
  let model_menu_order: Int
  let multiple_accounts: Bool
  let credits_tooltip: String
  let executable: String?
  let inheritance: [CLIInheritance]
}
// BeginConnection returns Home immediately. Read ConnectionStatus or Home on
// native change notifications until connected/failed/cancelled. No stage calls a model.
// stages retains transitions that a fast CLI completed between refreshes.
// failed_stage and error explain the failure; existing account bindings stay intact.
// cancelled means the user cancelled: display "Cancelled by you", not a failure.
// Its failed_stage and error are nil, including errors from cancellation cleanup.
// This outcome does not confirm process termination; the host still blocks new
// sign-ins/execution while login cleanup is unconfirmed and retries it on shutdown.
// Reconnection targets an account and preserves its caps/model permissions.
// signing_in runs the official CLI login for a separately registered profile.
// Cancellation leaves that registration available for retry; it grants no model access.
// compatibility is present only for a successful connection after every required
// model-free check passes; a tested version never skips these checks.
// tested_version: display "Tested version"; capabilities_verified: display
// "Untested version; required capabilities verified" next to cli_version.
// tested_versions is an explicit list, not a promise about intervening releases.
// unverified names optional capabilities the connection could not confirm (for
// example Codex desktop visibility or Claude hook isolation during checks);
// the account connected and the feature stays off or unconfirmed.
// "Codex desktop visibility" is always unconfirmed: accepting/echoing source
// metadata cannot prove another app's sidebar filters. "Codex source metadata"
// means the CLI cannot accept that optional hint. Neither blocks resumption.
// "Antigravity terminal sandbox" means the user's settings enable the CLI's own
// terminal sandbox. It cannot run inside Bremen's sandbox, so Bremen's private
// profile turns it off; the user's settings file is unchanged.
// Required checks (billing, approval, termination, account, models) never appear here:
// their failure is a connection error instead.
// A failure includes the installed version when readable and a one-sentence
// English error naming the unverified capability and tested versions.
// Older hosts omit compatibility; do not infer verification from cli_version.
// Swift presentation is owned by the UI implementation, not this wire contract.
struct CLICompatibility: Codable, Equatable, NativeValue {
  enum Status: String, Codable, Sendable {
    case testedVersion = "tested_version"
    case capabilitiesVerified = "capabilities_verified"
  }
  let status: Status
  let tested_versions: [String]
  let unverified: [String]
}
// Model catalogs come from the installed CLI and its account, not the provider's
// app. missing_model_reason = cli_version_and_account explains that boundary;
// it does not prove that an absent model is unavailable on every CLI version.
// source is codex_model_list, claude_initialize, or antigravity_models.
// observed=false means connection checks stopped before reading model rows.
// excluded contains per-model decisions: invalid_metadata, unresolved_alias,
// disabled_by_cli, hidden_by_cli, unsupported_provider, no_supported_effort,
// conflicting_metadata, or not_enabled_by_policy (reconnection preserves existing
// model permissions). A nil model means the row had no safe model token.
// Exclusions describe rejected rows; another valid row may have the same ID.
// Selection uses the returned catalog. These diagnostics grant no permissions.
// Failure responses may carry this evidence without successful compatibility.
// Older hosts omit model_catalog; do not infer a complete catalog in that case.
struct CLIModelCatalog: Codable, Equatable, NativeValue {
  struct Exclusion: Codable, Equatable, Sendable {
    let model: String?
    let reason: String
  }
  let source: String
  let observed: Bool
  let missing_model_reason: String
  let excluded: [Exclusion]
}
// Installation recovery is separate from the last successful account evidence.
// command is one of the three official self-update commands; executable is the
// launcher to confirm, including symlinks. A missing executable only offers the
// official installation link and a copyable manual command; Bremen never runs it.
struct CLIRecovery: Decodable, NativeValue {
  let provider: String
  let account: String?
  let profile: String?
  let executable: String?
  let command: String
  let installation_url: String
  let manual_install_command: String
}

// A launch/day metadata snapshot. It does not grant execution permission or
// claim a newer release exists online: update_available means older than a
// version in tested_versions. required_error only comes from a required check.
// HomeReply.cli_updates_blocked is refreshed from runtime ownership without a CLI.
struct CLIHealth: Decodable, NativeValue {
  enum Status: String, Decodable, Sendable {
    case tested, missing
    case updateAvailable = "update_available"
    case requiredCheckFailed = "required_check_failed"
    case unverifiedVersion = "unverified_version"
    case versionUnavailable = "version_unavailable"
  }
  let recovery: CLIRecovery
  let cli_version: String?
  let tested_versions: [String]
  let status: Status
  let required_error: String?
  let checked_at: UInt64
}

// Echo only confirmation after showing command and executable. The core checks
// ownership and the launcher's identity again; this token authorizes no other
// arguments, shell commands, installer, or package-manager fallback.
struct CLIUpdatePlan: Decodable, NativeValue {
  let confirmation: String
  let recovery: CLIRecovery
  let blocked_reason: String?
}

// Output is a bounded in-memory tail of stdout/stderr, never a diagnostics log.
// Exit code/signal describe the updater, not the subsequent connection check.
// Reconnection evidence is returned in HomeReply.connection at the same row.
struct CLIUpdateProgress: Decodable, NativeValue {
  enum Stage: String, Decodable, Sendable { case updating, reconnecting, connected, failed, cancelled }
  let recovery: CLIRecovery
  let stage: Stage
  let output: String
  let output_truncated: Bool
  let exit_code: Int?
  let termination_signal: Int?
  let error: String?
  var running: Bool { stage == .updating || stage == .reconnecting }
}

struct CLIConnectionProgress: Decodable, NativeValue {
  // Only terminal connection states are idle; shared by status displays.
  var running: Bool { ![.connected, .failed, .cancelled].contains(stage) }
  enum Stage: String, Decodable, Sendable {
    case findingExecutable = "finding_executable"
    case checkingLogin = "checking_login"
    case signingIn = "signing_in"
    case loadingModels = "loading_models"
    case connected, failed, cancelled
  }
  let provider: String
  var account: String? = nil
  var profile: String? = nil
  var label: String? = nil
  let stage: Stage
  let stages: [Stage]
  let failed_stage: Stage?
  let executable: String?
  let cli_version: String?
  var compatibility: CLICompatibility? = nil
  var model_catalog: CLIModelCatalog? = nil
  var cli_recovery: CLIRecovery? = nil
  let error: String?
  let inheritance: [CLIInheritance]
}
// Keyed by the exact saved project folder path, never a task's worktree path.
// A missing entry means display_name = nil and hidden = false. Use the folder
// name when display_name is nil; renaming trims whitespace and clears empty names.
// hidden omits only the sidebar group. Tasks, history and response_needed remain
// intact. Successfully creating a task reveals its project and keeps its name.
struct ProjectPreferences: Decodable, NativeValue {
  let display_name: String?
  let hidden: Bool
}
// All non-trashed tasks, independent of Home's 50-row page and project visibility.
// Reuses the core's global status scan. request is at most 180 characters.
// Global island/alert observations. Running is a null baseline; stopped tasks
// remain actionable for Resume. Post a failure alert only for stopped + error.
// Compare successive snapshots; first observation/restoration establishes a baseline.
// Intermediate states between Home reads are not retained as events.
struct TaskNotificationState: Decodable, NativeValue {
  let id: Int64
  let request: String
  @RequiredNullable var title: String?
  @RequiredNullable var status: TaskStatus?
  var requesting_role: RoleIdentity? = nil
}

// Local app preferences, separate from macOS authorization and Focus settings.
// off skips delivery; silent posts without sound; sound requests the default OS sound.
// SetNotifications replaces all three values atomically, returning a fresh Home.
// Defaults: response-needed has sound; completion/error are silent.
// Disabling alerts does not change task state, permissions or the Dock badge.
// Re-enabling a category uses that Home as its baseline; no catch-up alerts.
struct NotificationPreferences: Codable, Equatable, NativeValue {
  enum Delivery: String, Codable, Sendable { case off, silent, sound }
  var response_needed: Delivery
  var completed: Delivery
  var failed: Delivery

  var enabled: Bool { response_needed != .off || completed != .off || failed != .off }
}

// One bundled table for all subscriptions. This is local setup guidance, not
// live login/quota evidence or permission to switch an executing task.
struct RoleRecommendations: Decodable, NativeValue {
  let version: String
  let roles: [RoleRecommendation]
}
struct RoleRecommendation: Decodable, NativeValue {
  let role: String
  let name: String
  // Exact UI prose; no source/date suffix. Nil for Computer Use.
  let reason: String?
  let candidates: [RoleRecommendationCandidate]
  // Zero-based index of the first available candidate, nil when none is usable.
  let selected: Int?
}
struct RoleRecommendationCandidate: Decodable, NativeValue {
  let provider: String
  let model_id: String
  let name: String
  // Default existing-login account, otherwise first registered connected account.
  let account: String?
  let cli_version: String?
  let requested_effort: Effort
  // Save these actual values. Antigravity encodes its effort in the concrete model ID,
  // so effort is model_defined even when requested_effort is medium or high.
  let model: ModelIdentity?
  let effort: Effort?
  // True only when the requested level was unsupported and a default replaced it.
  let used_default_effort: Bool
  let speed: Speed
  let available: Bool
  let unavailable: RecommendationUnavailable?
}
struct RecommendationUnavailable: Decodable, NativeValue {
  let code: String
  // Single-line English explanation, including the CLI version when known.
  let message: String
}

// Tasks whose request matches a search, across every page; chats split as in Home.
struct TaskSearchReply: Decodable, NativeValue {
  let tasks: [TaskRow]
  let chats: [TaskRow]
  @RequiredNullable var next_before: Int64?
}

struct HomeReply: Decodable, NativeValue {
  struct NewTaskDefaults: Decodable, Sendable {
    // nil selects Let Lead choose or no folder, respectively.
    let team_id: Int64?
    let project: String?
  }
  var new_task_defaults: NewTaskDefaults? = nil
  var cli_health: [CLIHealth]? = nil
  var cli_updates_blocked: [String: String]? = nil
  var cli_update: CLIUpdateProgress? = nil
  var recommendations: RoleRecommendations? = nil
  let connections: [ProviderConnectionInfo]?
  let connection: CLIConnectionProgress?
  // Last completed check per provider, retained while another provider connects.
  var connection_results: [CLIConnectionProgress]? = nil
  // Evidence for this synchronous VerifyCLIConnection response. It is not saved
  // account state; asynchronous connections carry evidence in connection instead.
  var model_catalog: CLIModelCatalog? = nil
  // Counts all non-trashed tasks across projects and pages, not just this tasks array.
  let response_needed: UInt64
  // Live provider work across every task page. Use this for the sleep assertion
  // and quit confirmation; notification_tasks contains only alert states.
  var active_tasks: UInt64? = nil
  let notification_tasks: [TaskNotificationState]
  let notifications: NotificationPreferences
  let usage: [ProviderUsage]
  // Accounts whose usage the core is reading now.
  var usage_refreshing: [UsageAccount]? = nil
  // Last background read failure; cleared by a successful read, without replacing usage values.
  var usage_failures: [UsageReadFailure]? = nil
  let tasks: [TaskRow]
  // Standalone one-model chats. Explicit teams without a folder remain tasks.
  let chats: [TaskRow]
  // Cursor for the combined tasks + chats page; nil means the page is empty.
  @RequiredNullable var next_before: Int64?
  let teams: [TeamRow]
  let default_team: ExecutionReference
  let clients: [ClientConfiguration]
  let catalog: [JSON]
  let projects: [String]
  // Separate from the unchanged recent-path menu above; includes overrides for
  // projects outside that menu and every task page. Requests return a fresh Home.
  let project_preferences: [String: ProjectPreferences]
  let policy: PolicyReply
  let storage: StorageStatus
}
struct PolicyReply: Decodable, NativeValue {
  // Keys are CLI provider IDs from connections, then verified account IDs.
  // Missing providers/accounts mean false. An opt-in never permits API-key
  // billing or bypasses quota/spending checks, including Continue to 100%.
  let account_credits: [String: [String: Bool]]?
  func allowsCredits(provider: String, account: String) -> Bool {
    !account.isEmpty && account_credits?[provider]?[account] == true
  }
  struct Limit: Decodable, Sendable {
    let window: String
    // 100 means no earlier Bremen cap; subscription exhaustion and API blocks still apply.
    let max_percent: Double
  }
  struct Model: Decodable, Sendable {
    let model: JSON
    let limits: [Limit]
  }
  let revision: String
  let models: [Model]
  // Rust supplies durations; the screen must not interpret window IDs. Unknown
  // durations stay nil. Ceilings are grouped by provider/account/product/window.
  struct Window: Decodable, Sendable {
    let provider: String
    var account: String? = nil
    var product: String? = nil
    let window: String
    @RequiredNullable var duration_minutes: Int64?
    let percent: Double
  }
  let windows: [Window]
}
// Local and cached remote branches; default prefers origin/HEAD, then the local
// default. current describes the source checkout, not the new task location.
struct GitBranchRow: Codable, Equatable, NativeValue, Identifiable {
  let name: String
  // Unique even when a local and a remote branch share a name; the value sent as base.
  let reference: String
  let commit: String
  let current: Bool
  let `default`: Bool
  var id: String { reference }
}
struct GitSourceSummary: Codable, Equatable, NativeValue {
  let branches: [GitBranchRow]
  let truncated: Bool
  // Legacy source metadata. New worktrees do not copy dirty files; 0.1 screens
  // do not display a warning or offer to import them.
  let uncommitted: Int
}
struct ProjectInfoReply: Decodable, NativeValue {
  @RequiredNullable var git: GitSourceSummary?
}
struct TrashReply: Decodable, NativeValue {
  struct Row: Decodable, Sendable, Identifiable {
    struct Task: Decodable, Sendable {
      let id: Int64
      let request: String
    }
    let task: Task
    // Same saved lead title used in the sidebar; the request is the fallback.
    var title: String? = nil
    let deleted_ms: Int64
    let expires_ms: Int64
    let purging: Bool
    var id: Int64 { task.id }
    // Deleted or expired; the next maintenance pass removes it.
    var removing: Bool { purging || Double(expires_ms) / 1000 <= Date().timeIntervalSince1970 }
  }
  let tasks: [Row]
}
struct TaskViewReply: Decodable, NativeValue {
  // Null only when the poll's report_revision still matches. The client keeps
  // its displayed report; opening a task always receives the complete report.
  @RequiredNullable var report: TaskUsageReport?
  let report_revision: Int64?
  let workspace: WorkspaceLocation
  let control: ControlSnapshot
  let thread: ThreadBatch
  let storage: StorageStatus
}
struct StateReply: Decodable, NativeValue {
  // Null only when the poll's report_revision still matches. The client keeps
  // its displayed report; opening a task always receives the complete report.
  @RequiredNullable var report: TaskUsageReport?
  let report_revision: Int64?
  let control: ControlSnapshot
  let storage: StorageStatus
}
struct ActionReply: Decodable, NativeValue { let control: ControlSnapshot }
struct CreatedTaskReply: Decodable, NativeValue {
  let task_id: Int64
  let view: TaskViewReply
  let home: HomeReply
  @RequiredNullable var run_error: String?
  // Set for a new worktree; nil for a plain folder or a current-folder fallback.
  var git_start: GitStart? = nil
  // The user chose to run this one task in the source folder instead.
  var without_worktree: Bool? = nil
}
// Where a new worktree started. source: refreshed (latest remote), local_only
// (no remote), or local_fallback (the fetch failed; fetch_error says why, and
// Lead is told the start may be behind the remote).
// uncommitted is legacy source metadata, not a 0.1 warning or import choice.
struct GitStart: Decodable, NativeValue, Equatable {
  let base_branch: String
  let base_reference: String
  let commit: String
  let source: String
  @RequiredNullable var fetch_error: String?
  let uncommitted: Int
}
// One background task creation. state: preparing or creating while files are
// prepared, stopping after cancel or a current-folder request, then ready,
// cancelled or failed. A change notification is a reason to poll, not a result.
// progress.task_id may name a saved task that cannot be opened until ready.
struct TaskCreation: Decodable, NativeValue {
  struct Progress: Decodable, Sendable, Equatable {
    enum Phase: String, Decodable, Sendable { case preparing, checking_out, ready }
    let phase: Phase
    let task_id: Int64?
  }
  let operation_id: String
  let state: String
  var progress: Progress? = nil
  var result: CreatedTaskReply? = nil
  var error: String? = nil
  var retained_task_id: Int64? = nil
  var active: Bool { ["preparing", "creating", "stopping"].contains(state) }
}
struct ConnectionReply: Decodable, NativeValue {
  let home: HomeReply
  // Synchronous Connect returns the same verified evidence as BeginConnection.
  let cli_version: String?
  let compatibility: CLICompatibility?
  var model_catalog: CLIModelCatalog? = nil
}
struct ShutdownReply: Decodable, NativeValue {
  let stopped: Bool
  private enum Key: String, CodingKey { case stopped }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    stopped = try fields.decode(Bool.self, forKey: .stopped)
    guard stopped else {
      throw DecodingError.dataCorruptedError(
        forKey: .stopped, in: fields, debugDescription: "Shutdown was not acknowledged")
    }
  }
}
struct DetachReply: Decodable, NativeValue { let detached: Bool }


struct WorkspaceFile: Decodable, NativeValue {
  enum Kind: String, Decodable, Equatable, Sendable { case file, directory, symlink }
  let kind: Kind
  let mode: UInt32
  let size: UInt64
  let hash: String
  let text_available: Bool
}
struct PreexistingGitChange: Decodable, NativeValue {
  let path: [UInt8]
  let display_path: String
  let index_status: String
  let worktree_status: String
}
struct WorkspaceBaseline: Decodable, NativeValue {
  let captured_ms: Int64
  let git: Bool
  let preexisting_git_changes: [PreexistingGitChange]
}
// Raw path bytes preserve non-UTF-8 names; display_path can contain replacements.
// Missing/omitted text does not imply missing metadata or no change.
struct WorkspaceFileChange: Decodable, NativeValue {
  let path: [UInt8]
  let display_path: String
  let before: WorkspaceFile?
  let after: WorkspaceFile?
  let before_text: String?
  let after_text: String?
  let text_omitted: Bool
}
// A nil baseline means no saved starting state for an older task. Preexisting Git
// changes are separate from actual byte/mode changes since task creation. Reads
// require a current view session and confirmed cleanup of overlapping writers.
struct CurrentFolderChangesReply: Decodable, NativeValue {
  let baseline: WorkspaceBaseline?
  let changes: [WorkspaceFileChange]
  private enum Key: String, CodingKey { case baseline, changes }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    baseline = try fields.decode(WorkspaceBaseline?.self, forKey: .baseline)
    changes = try fields.decode([WorkspaceFileChange].self, forKey: .changes)
  }
}

// Screen facts are observations. They never authorize execution or replace the
// revisioned actions in ControlSnapshot.
// Completion is the lead's accepted finish tool followed by its final response.
enum AttemptEndReason: String, Codable, NativeValue {
  case completed, continuing, checksFailedReturn = "checks_failed_return"
  case awaitingResponse = "awaiting_response", cancelled, error
}
struct TimelineCheck: Codable, Equatable, NativeValue {
  enum State: String, Codable, Sendable { case running, passed, failed, cancelled }
  struct Command: Codable, Equatable, Sendable {
    let program: String
    let args: [String]
    let directory: String
  }
  struct Counts: Codable, Equatable, Sendable {
    let passed: UInt64
    let failed: UInt64
    let skipped: UInt64
  }
  struct Output: Codable, Equatable, Sendable {
    let text: String
    let truncated: Bool
  }
  let command_id: Int64
  let after_attempt_id: Int64?
  let command: Command
  let working_directory: String
  let state: State
  // Always nil until a structured test-count source exists. Command output is not parsed.
  let counts: Counts?
  let started_ms: Int64
  let ended_ms: Int64?
  let duration_ms: Int64?
  let exit_code: Int32?
  // Each stream is a bounded 4 KiB tail; publication commands are not verification checks.
  let stdout: Output
  let stderr: Output
}
// Delivery is separate from workflow acceptance: pending before submission,
// delivered after provider start succeeds, handled for a direct core answer, or
// cancelled only when known not to have been sent. Stopping preserves delivery
// evidence. In-flight/uncertain and historical receipts have nil state. A start
// proven not sent restores only its newly pending receipts; first delivery is retained.
// The reply carries queued follow-ups independently of its display-item page.
// Delivered messages appear through item revisions; queue rows never project prose.
struct MessageDelivery: Codable, Equatable, NativeValue {
  // Authoritative current text for a follow-up; nil in historical snapshots.
  // An edit receipt refreshes the original message. Deleted messages have empty text.
  var text: String? = nil
  // Undelivered messages can request edits; admitted execution may temporarily
  // refuse them. The store rechecks atomically and expected_text rejects stale edits.
  var editable: Bool = false
  // A deletion tombstone. Suppress the original message; do not treat it as new input.
  var deleted: Bool = false
  enum State: String, Codable, Sendable { case pending, delivered, handled, cancelled }
  let message_id: Int64
  let state: State?
  let delivered_ms: Int64?
  let attempt_id: Int64?
  private enum CodingKeys: String, CodingKey {
    case text, editable, deleted, message_id, state, delivered_ms, attempt_id
  }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: CodingKeys.self)
    text = try fields.decodeIfPresent(String.self, forKey: .text)
    editable = try fields.decodeIfPresent(Bool.self, forKey: .editable) ?? false
    deleted = try fields.decodeIfPresent(Bool.self, forKey: .deleted) ?? false
    message_id = try fields.decode(Int64.self, forKey: .message_id)
    state = try fields.decodeIfPresent(State.self, forKey: .state)
    delivered_ms = try fields.decodeIfPresent(Int64.self, forKey: .delivered_ms)
    attempt_id = try fields.decodeIfPresent(Int64.self, forKey: .attempt_id)
  }
}
// Listing does not reconstruct workers. A saved lease after restart needs recovery;
// a saved limit is a question until explicitly answered. Unknown history gives nil
// status. stop_confirmation and recovery remain actionable exceptions. done with
// pull_request_open records an observed PR, not CI success or verified completion.
struct TaskStatus: Codable, Equatable, NativeValue {
  enum Kind: String, Codable, Sendable {
    case running, stopping, responseNeeded = "response_needed", waiting, stopped, done
  }
  enum Reason: String, Codable, Sendable {
    case approval, question, limit, stopConfirmation = "stop_confirmation", recovery, reset
    case workspaceChanged = "workspace_changed", queued
    case interrupted, error, completed, pullRequestOpen = "pull_request_open"
  }
  let kind: Kind
  let reason: Reason?
  let detail: String?
  let resets_ms: Int64?
}
// Saved display observations, including unsupported scopes. Sparse updates retain
// other windows and their timestamps. Missing values stay nil. Admission uses
// separate conservative quota evidence; these display values do not authorize calls.
// Rust projects known Codex slots to policy window IDs; the UI does not infer
// identity from duration alone because unsupported scopes can share a duration.
struct UsageAccount: Codable, Equatable, Hashable, NativeValue {
  let provider: String
  let account: String
}
struct UsageReadFailure: Codable, Equatable, Sendable {
  let provider: String
  let account: String
  let reason: String
  let failed_ms: Int64
}

// A failed read also waits five minutes before another automatic attempt.
struct UsageReadSchedule {
  private var requested: [UsageAccount: Double] = [:]
  func due(_ account: UsageAccount, observed: Int64?, now: Double) -> Double {
    let last = max(observed.map(Double.init) ?? -.infinity, requested[account] ?? -.infinity)
    return max(now, last + UsageAge.fresh)
  }
  mutating func begin(_ account: UsageAccount, now: Double) { requested[account] = now }
}
// How old a usage reading may be before the active app reads it again.
// Older readings are shown faded with their age; a run always reads fresh.
enum UsageAge {
  // Product decision: 5 minutes.
  static let fresh: Double = 5 * 60 * 1000
  static func stale(_ observed: Int64?) -> Bool {
    observed.map { Date().timeIntervalSince1970 * 1000 - Double($0) > fresh } ?? true
  }
  static func text(_ observed: Int64) -> String {
    if Date().timeIntervalSince1970 * 1000 - Double(observed) < 60_000 { return "Read just now" }
    let formatter = RelativeDateTimeFormatter()
    formatter.locale = Locale(identifier: "en_US")
    return "Read " + formatter.localizedString(for: Date(timeIntervalSince1970: Double(observed) / 1000), relativeTo: Date())
  }
}
struct ProviderUsage: Codable, Equatable, NativeValue {
  struct Window: Codable, Equatable, Sendable {
    let product: String
    let window: String
    let duration_minutes: Int64?
    let used_percent: Double?
    let resets_ms: Int64?
    let observed_ms: Int64
    // The model family the window limits (Claude's Fable weekly allowance);
    // nil when every model of the account shares it.
    var scope: String? = nil
    func applies(to model: String) -> Bool {
      scope.map { model.localizedCaseInsensitiveContains($0) } ?? true
    }
  }
  let provider: String
  let account: String
  // Exact CLI metadata, never derived from account names; nil means unknown.
  var plan: String? = nil
  let windows: [Window]
  var observedMS: Int64? { windows.map(\.observed_ms).max() }
}
struct WorkspaceLocation: Codable, Equatable, NativeValue {
  // A removed checkout retains its branch and diff. Disable Open while retired;
  // an explicit continuation recreates it, never a list or history read.
  var retired: Bool? = nil
  enum Mode: String, Codable, Sendable { case current, gitWorktree = "git_worktree" }
  let mode: Mode
  let project: String
  let path: String
  let branch: String?
  // Older records and commit-only bases have no base branch.
  let base_branch: String?
  let baseline_commit: String?
}
// Both workspace modes share this shape. path preserves raw bytes; display_path
// may replace invalid UTF-8. Binary, large or unavailable text keeps metadata and
// marks patch_omitted. Nil line counts are unknown, not zero.
// last_attempt_id identifies the latest completed file-change observation only
// when its saved content, kind, mode and file identity match the current diff.
// last_role uses that attempt's pinned role ID, name and symbol; missing metadata
// stays nil. Unknown or changed states (including legacy path-only records) have
// nil author fields. Deleted files also have nil authors: absence cannot prove
// who last removed them. modifying_attempt_ids retains all observed modifying
// attempts in first-observed order, even when the current author is unknown.
// The UI must use these fields instead of matching paths against the timeline.
struct FileChange: Codable, Equatable, NativeValue {
  struct Role: Codable, Equatable, Sendable {
    let id: String
    let name: String?
    let symbol: RoleSymbol?
  }
  enum Status: String, Codable, Sendable {
    case added, modified, deleted, typeChanged = "type_changed", modeChanged = "mode_changed"
  }
  let path: [UInt8]
  let display_path: String
  let status: Status
  let additions: UInt64?
  let deletions: UInt64?
  let patch: String?
  let patch_omitted: Bool
  let last_attempt_id: Int64?
  let last_role: Role?
  let modifying_attempt_ids: [Int64]

  private enum CodingKeys: String, CodingKey {
    case path, display_path, status, additions, deletions, patch, patch_omitted
    case last_attempt_id, last_role, modifying_attempt_ids
  }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: CodingKeys.self)
    path = try fields.decode([UInt8].self, forKey: .path)
    display_path = try fields.decode(String.self, forKey: .display_path)
    status = try fields.decode(Status.self, forKey: .status)
    additions = try fields.decodeIfPresent(UInt64.self, forKey: .additions)
    deletions = try fields.decodeIfPresent(UInt64.self, forKey: .deletions)
    patch = try fields.decodeIfPresent(String.self, forKey: .patch)
    patch_omitted = try fields.decode(Bool.self, forKey: .patch_omitted)
    last_attempt_id = try fields.decodeIfPresent(Int64.self, forKey: .last_attempt_id)
    last_role = try fields.decodeIfPresent(Role.self, forKey: .last_role)
    modifying_attempt_ids = try fields.decodeIfPresent([Int64].self, forKey: .modifying_attempt_ids) ?? []
  }
}
// The Files tab: the workspace's files, and one file read for a preview.
struct WorkspaceTree: Decodable, Equatable, NativeValue {
  struct Entry: Decodable, Equatable, Sendable {
    let path: [UInt8]
    let display_path: String
    let kind: WorkspaceFile.Kind
  }
  let entries: [Entry]
  let truncated: Bool
}
struct WorkspaceFileContent: Decodable, Equatable, NativeValue {
  let path: [UInt8]
  let display_path: String
  let absolute_path: String
  let size: UInt64
  let text: String?
  let binary: Bool
}
struct WorkspaceChanges: Codable, Equatable, NativeValue {
  // true is an expected writer/read race or held Git operation lock.
  // It is not an empty comparison or a failure.
  // Keep the last files and retry Diff after activity changes; older replies
  // omit this field. A false value carries a stable display comparison.
  var updating: Bool? = nil
  let location: WorkspaceLocation
  let baseline_available: Bool
  let files: [FileChange]
  // Preserve the current raw-detail viewer until the dedicated panel connects.
  var pretty: String {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
    return (try? encoder.encode(self)).map { String(decoding: $0, as: UTF8.self) } ?? ""
  }
}

// Task usage is the store.report snapshot, independent of timeline pagination or
// task outcome. Detailed provider subtotals stay separate; totals combines their
// reported input/output counts for the composer. Null means unreported;
// a subtotal with incomplete=true contains only the values observed so far.
struct TaskUsageReport: Codable, Equatable, NativeValue {
  struct Summary: Codable, Equatable, Sendable {
    // Union of CLI attempt intervals: idle gaps and overlapping roles are excluded.
    let active_ms: UInt64
    // While running, advance active_ms from measured_ms locally. A cached
    // report is not resent on every clock tick and quota waits have no live attempt.
    let measured_ms: Int64
    let running: Bool
    let total_tokens: UInt64?
    let tokens_incomplete: Bool
  }
  // Composer footer; cache/reasoning token subsets are already included.
  var totals: Summary? = nil
  // Names captured with the task's initial model selection. They survive rename
  // and removal. Older tasks have no saved names; never fill them from Home.
  var account_labels: [AccountLabel]? = nil
  struct Tokens: Codable, Equatable, Sendable {
    @RequiredNullable var input_tokens: Int64?
    @RequiredNullable var output_tokens: Int64?
    let incomplete: Bool
  }
  struct ProviderTokens: Codable, Equatable, Sendable {
    let provider: String
    let tokens: Tokens
  }
  enum Billing: String, Codable, Sendable {
    case subscription = "Subscription", api = "Api"
    var label: String { self == .subscription ? "Subscription" : "API" }
  }
  struct Cost: Codable, Equatable, Sendable {
    enum Basis: String, Codable, Sendable { case reported = "Reported", estimated = "Estimated" }
    let currency: String
    let micros: Int64
    let basis: Basis
    var label: String {
      let amount = NSDecimalNumber(decimal: Decimal(micros) / 1_000_000).stringValue
      return "\(currency) \(amount) · \(basis == .reported ? "reported" : "estimated")"
    }
    // "$0.54", "≈$0.54" when estimated.
    var short: String {
      let amount = (Double(micros) / 1_000_000).formatted(.number.precision(.fractionLength(2)))
      let sign = currency == "USD" ? "$" : currency + " "
      return (basis == .estimated ? "≈" : "") + sign + amount
    }
  }
  struct Meter: Codable, Equatable, Sendable {
    let meter: String
    let model: String
    @RequiredNullable var input_tokens: Int64?
    @RequiredNullable var output_tokens: Int64?
    @RequiredNullable var cached_input_tokens: Int64?
    @RequiredNullable var cache_creation_input_tokens: Int64?
    @RequiredNullable var reasoning_output_tokens: Int64?
    @RequiredNullable var cost: Cost?
    let is_final: Bool
    // The latest request's prompt and the model's window; not cumulative.
    var context_tokens: Int64? = nil
    var context_window: Int64? = nil
  }
  struct Attempt: Codable, Equatable, Sendable {
    // Name at admission, including later account/model switches. Nil means the
    // historical name was not recorded, not that the current name should be used.
    var account_label: String? = nil
    struct Assignment: Codable, Equatable, Sendable {
      struct Selection: Codable, Equatable, Sendable {
        struct Preferences: Codable, Equatable, Sendable { let speed: Speed? }
        let effort: Effort
        var preferences: Preferences? = nil
      }
      struct Binding: Codable, Equatable, Sendable { let function: String? }
      var team: Binding? = nil
      let role: String
      let model: ModelIdentity
      let billing: Billing
      @RequiredNullable var selection: Selection?
    }
    struct Stop: Codable, Equatable, Sendable {
      // Missing scope preserves the historical requirement for external writers.
      // owned_processes confirms platform termination and Bremen process cleanup;
      // it does not confirm remote services or application side effects stopped.
      var scope: String? = nil
      let provider_finished: Bool
      let owned_processes_stopped: Bool
      let external_writers_stopped: Bool
      let detail: String
      var confirmed: Bool {
        provider_finished && owned_processes_stopped
          && (scope == "owned_processes" || external_writers_stopped)
          && !detail.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
      }
    }
    enum Outcome: String, Codable, Sendable {
      case succeeded = "Succeeded", failed = "Failed", fallback = "Fallback", cancelled = "Cancelled"
    }
    let id: Int64
    let assignment: Assignment
    @RequiredNullable var ended_ms: Int64?
    @RequiredNullable var outcome: Outcome?
    @RequiredNullable var stop: Stop?
    var incomplete: Bool { ended_ms == nil || stop?.confirmed != true }
  }
  // Actual request usage is separate from the requested speed. Missing reports
  // remain unknown. Fast estimates are per observed request, not extra charges
  // to add to the cumulative meter costs below.
  struct SpeedObservation: Codable, Equatable, Sendable {
    let source_id: String
    let model: String?
    let billing: String?
    let applied: Speed?
    let reason: String?
    let estimated_cost: Cost?
  }
  // Bremen's share of one outer turn's input, measured in bytes as sent. The CLI
  // adds its own context on top, so this is neither the provider's input nor tokens.
  struct PromptInput: Codable, Equatable, Sendable {
    let turn: UInt64
    let shape: String
    let total_bytes: UInt64
    // Rules handed to the CLI's session-level instructions when the attempt
    // opened its conversation; absent for records before they were measured.
    var session_bytes: UInt64? = nil
    let pieces: [String: UInt64]
    let resumed: Bool
    let lead: Bool
    let purpose: String?
    let decision_repair: Bool
  }
  struct AttemptUsage: Codable, Equatable, Sendable {
    var speed_observations: [SpeedObservation]? = nil
    let attempt: Attempt
    let usage: [Meter]
    @RequiredNullable var submitted_turns: UInt64?
    // Absent for attempts recorded before inputs were measured.
    var inputs: [PromptInput]? = nil
  }
  // False excludes external MCP/plugin service charges; missing historical
  // metadata does not imply those services were free or subscription-included.
  var external_service_costs_included: Bool? = nil
  let attempts: [AttemptUsage]
  let tokens: [ProviderTokens]
  // Outer calls Bremen sent, counted from saved inputs. Lead is the configured
  // orchestrator role; a repair answers a rejected proposal; resumed calls
  // continued an earlier attempt's conversation. Incomplete means an attempt
  // sent turns, or may have, without saved inputs, so the counts are a subtotal.
  struct Calls: Codable, Equatable, Sendable {
    let lead: UInt64
    let worker: UInt64
    let repairs: UInt64
    let resumed: UInt64
    let incomplete: Bool
    var total: UInt64 { lead + worker }
  }
  // Absent from reports made before calls were counted.
  var calls: Calls? = nil

  // Calls count saved outer turn requests sent to the assigned model, including
  // continuations in one attempt. Missing/uncertain submission history stays nil.
  // A reported auxiliary model's usage does not establish its internal call count.
  // Stable meters are cumulative snapshots, not call counters. Known call counts
  // remain subtotals when another contributing attempt has no submission evidence.
  struct Row: Identifiable, Sendable {
    struct Key: Hashable, Sendable {
      let role: String
      var function: String? = nil
      let assigned: ModelIdentity
      let reportedModel: String?
      let billing: Billing
      let effort: Effort?
      let speed: Speed?
    }
    let id: Key
    var calls: UInt64?
    var callsIncomplete = false
    private var callsOverflowed = false
    var input: Int64?
    var output: Int64?
    var incomplete = false
    var meters: [Meter] = []
    var speedObservations: [SpeedObservation] = []
    // Observations that read the same make one line with a count, in first-seen
    // order across the row's attempts. Source and reported model are already the
    // row's. A confirmed Fast cost is per request, so each costed one keeps its line.
    struct SpeedLine: Equatable, Sendable {
      let observation: SpeedObservation
      var requests = 1
    }
    var speedLines: [SpeedLine] {
      var lines: [SpeedLine] = []
      for observation in speedObservations {
        if observation.estimated_cost == nil, let index = lines.firstIndex(where: {
          $0.observation.estimated_cost == nil && $0.observation.applied == observation.applied
            && $0.observation.reason == observation.reason && $0.observation.billing == observation.billing
        }) {
          lines[index].requests += 1
        } else {
          lines.append(SpeedLine(observation: observation))
        }
      }
      return lines
    }
    // Bytes Bremen sent across the row's recorded turns; nil until one is recorded.
    var sentBytes: UInt64?
    var sentTurns = 0
    // Recorded turns that answered a rejected proposal.
    var repairs = 0
    init(id: Key) { self.id = id }
    mutating func addCalls(_ count: UInt64?) {
      guard let count else { callsIncomplete = true; return }
      guard !callsOverflowed else { return }
      let sum = (calls ?? 0).addingReportingOverflow(count)
      if sum.overflow {
        calls = nil
        callsIncomplete = true
        callsOverflowed = true
      } else {
        calls = sum.partialValue
      }
    }
    var callsLabel: String {
      guard let calls else { return "Not reported" }
      return "\(calls)\(callsIncomplete ? " + unreported" : "")"
    }
    var roleLabel: String { id.function == "__lead_conversation" ? "Lead conversation" : id.role }
    // Share of input read from the provider's cache.
    var cacheRate: Double? { TaskUsageReport.cacheRate(meters) }
    // Reported or estimated cost; nil when no meter carries one.
    var cost: Cost? { TaskUsageReport.cost(meters) }
    // How full the conversation's context window was at its latest request.
    var context: Double? {
      meters.last { $0.context_tokens != nil && ($0.context_window ?? 0) > 0 }
        .map { Double($0.context_tokens!) / Double($0.context_window!) }
    }
    var modelLabel: String { id.reportedModel ?? "\(id.assigned.model) (model not reported)" }
    var effortLabel: String {
      switch id.effort {
      case .level(let value): return value
      case .modelDefined: return "Model default"
      case nil: return "Not reported"
      }
    }
  }
  static func cacheRate(_ meters: [Meter]) -> Double? {
    let input = meters.compactMap(\.input_tokens).reduce(0, +)
    let cached = meters.compactMap(\.cached_input_tokens).reduce(0, +)
    return input > 0 && meters.contains { $0.cached_input_tokens != nil } ? Double(cached) / Double(input) : nil
  }
  static func cost(_ meters: [Meter]) -> Cost? {
    let costs = meters.compactMap(\.cost)
    guard let first = costs.first, costs.allSatisfy({ $0.currency == first.currency }) else { return nil }
    return Cost(currency: first.currency, micros: costs.map(\.micros).reduce(0, +),
      basis: costs.allSatisfy { $0.basis == .reported } ? .reported : .estimated)
  }
  // One provider's meters across the task's attempts.
  func meters(provider: String) -> [Meter] {
    attempts.filter { $0.attempt.assignment.model.provider == provider }.flatMap(\.usage)
  }
  var rows: [Row] {
    var rows: [Row] = []
    var positions: [Row.Key: Int] = [:]
    for item in attempts {
      let assignment = item.attempt.assignment
      let models: [String?] = item.usage.isEmpty ? [nil] : Set(item.usage.map(\.model)).sorted().map { $0 }
      for model in models {
        let key = Row.Key(role: assignment.role, function: assignment.team?.function, assigned: assignment.model,
                          reportedModel: model, billing: assignment.billing,
                          effort: assignment.selection?.effort,
                          speed: assignment.selection.map { $0.preferences?.speed ?? .standard })
        let index: Int
        if let existing = positions[key] { index = existing } else {
          index = rows.count
          positions[key] = index
          rows.append(Row(id: key))
        }
        let meters = item.usage.filter { $0.model == model }
        rows[index].addCalls(model == nil || model == assignment.model.model ? item.submitted_turns : nil)
        if model == nil || model == assignment.model.model {
          for input in item.inputs ?? [] {
            rows[index].sentBytes = (rows[index].sentBytes ?? 0) + input.total_bytes
            rows[index].sentTurns += 1
            if input.decision_repair { rows[index].repairs += 1 }
          }
        }
        rows[index].incomplete = rows[index].incomplete || item.attempt.incomplete || meters.isEmpty
        for meter in meters {
          // Nonnegative row subtotals are bounded by the core's checked provider totals.
          if let n = meter.input_tokens { rows[index].input = (rows[index].input ?? 0) + n }
          if let n = meter.output_tokens { rows[index].output = (rows[index].output ?? 0) + n }
          rows[index].incomplete = rows[index].incomplete || !meter.is_final
            || meter.input_tokens == nil || meter.output_tokens == nil
        }
        rows[index].meters.append(contentsOf: meters)
        let primaryModel: String? = models.contains(assignment.model.model) ? assignment.model.model : models[0]
        rows[index].speedObservations.append(contentsOf: (item.speed_observations ?? []).filter {
          let reported = $0.model.flatMap { models.contains($0) ? $0 : nil }
          return model == (reported ?? primaryModel)
        })
      }
    }
    return rows
  }
  var summary: String {
    guard !tokens.isEmpty else { return "Usage · not reported" }
    return tokens.map { provider in
      let paths = Set(attempts.filter { $0.attempt.assignment.model.provider == provider.provider }
        .map { $0.attempt.assignment.billing.label }).sorted().joined(separator: "/")
      let total = provider.tokens
      return "\(provider.provider) input \(Self.count(total.input_tokens)) · output \(Self.count(total.output_tokens)) · \(paths)\(total.incomplete ? " · incomplete" : "")"
    }.joined(separator: "  |  ")
  }
  static func count(_ value: Int64?) -> String { value.map(String.init) ?? "Not reported" }
}

// Live execution ownership across every page, project and detached view.
// A pending approval still owns a running worker. Creation and connection work
// can also be interrupted by shutdown, even before a task is ready to display.
struct ShutdownStatus: Decodable, NativeValue {
  let running_tasks: UInt64
  let creating_task: Bool
  let connecting: Bool
  var needsConfirmation: Bool { running_tasks > 0 || creating_task || connecting }
}

extension String {
  // A request's name in lists and alerts: its first line of prose. Markdown
  // headings like "## Goal" label sections, so they name the task only when
  // nothing else is written.
  nonisolated var taskTitle: String {
    let lines = split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    func heading(_ line: String) -> String? {
      let marks = line.prefix { $0 == "#" }
      guard (1...6).contains(marks.count), line.dropFirst(marks.count).first == " " else { return nil }
      return line.dropFirst(marks.count).trimmingCharacters(in: .whitespaces)
    }
    return lines.first { heading($0) == nil } ?? lines.first.map { heading($0) ?? $0 } ?? self
  }
}

// Lead-authored snapshots, supplied only by team_plan. Prose is never parsed.
struct TaskPlanData: Decodable, NativeValue {
  struct Item: Decodable, Sendable, Identifiable {
    let id: String
    let text: String
    let done: Bool
    // Lead-authored plan state; actual stop targets come from running_role.
    let running: Bool?
    let role_id: String?
    let role: RoleIdentity?
  }
  struct Decision: Decodable, Sendable {
    let text: String
    let source_role_id: String?
    let source_role: RoleIdentity?
    init(from decoder: Decoder) throws {
      if let text = try? decoder.singleValueContainer().decode(String.self) {
        self.text = text; source_role_id = nil; source_role = nil
      } else {
        let fields = try decoder.container(keyedBy: Key.self)
        text = try fields.decode(String.self, forKey: .text)
        source_role_id = try fields.decodeIfPresent(String.self, forKey: .source_role_id)
        source_role = try fields.decodeIfPresent(RoleIdentity.self, forKey: .source_role)
      }
    }
    private enum Key: String, CodingKey { case text, source_role_id, source_role }
  }
  let goal: String
  let items: [Item]
  // Use decision_details to display each decision's source. decisions keeps the
  // existing text-only screen call sites buildable during the screen handoff.
  let decision_details: [Decision]
  var decisions: [String] { decision_details.map(\.text) }
  private enum CodingKeys: String, CodingKey {
    case goal, items, decision_details = "decisions"
  }
}

struct RoleIdentity: Codable, Equatable, NativeValue {
  let id: String
  let name: String
  let symbol: RoleSymbol
}
enum LeadStopReason: String, Codable, NativeValue {
  case signedOut = "signed_out", disconnected, other
}
struct RunningCommandData: Codable, Equatable, NativeValue {
  let tool_id: Int64
  // Match CommandRecord.id within the branch for attempt_id.
  let record_id: String
  let attempt_id: Int64
  let role: RoleIdentity?
  let command: String
  let directory: String
  // First observed start in Unix milliseconds; nil for older saved commands.
  let started_ms: Int64?
}
struct RunningRoleData: Codable, Equatable, NativeValue {
  let attempt_id: Int64
  let role: RoleIdentity?
  let started_ms: Int64
}
struct ServerProcessIdentity: Codable, Equatable, NativeValue {
  let pid: Int32
  let started_seconds: UInt64
  let started_microseconds: UInt64
}
struct ServerReference: Codable, Equatable, NativeValue {
  let attempt_id: Int64
  let process: ServerProcessIdentity
}
struct RoleServerData: Decodable, NativeValue {
  struct Endpoint: Decodable, Sendable { let address: String; let port: UInt16 }
  let reference: ServerReference
  let role: RoleIdentity?
  let endpoints: [Endpoint]
}
// Only live TCP listeners inside an owned CLI group. Detached/remote processes
// are outside ownership. StopServer terminates this process, including its other
// listeners, and verifies its exit. Never send a PID assembled by the screen.
struct TaskServersReply: Decodable, NativeValue { let servers: [RoleServerData] }
struct ArchiveReply: Decodable, NativeValue {
  struct Row: Decodable, Sendable, Identifiable {
    let id: Int64
    let request: String
    let title: String?
  }
  let tasks: [Row]
}

struct NativeApprovalChoice: Codable, Equatable, NativeValue {
  let label: String
  let response: JSON
}

// Import files into app storage before sending these paths to the Lead. For a
// pasted image, save a temporary local image and pass its path to ImportAttachment.
// Draft IDs are caller-generated ASCII tokens; ClaimAttachments assigns them to
// the created task. Existing task imports use task_id directly.
struct AttachmentRecord: Decodable, NativeValue, Identifiable {
  let id: String
  let task_id: Int64?
  let draft_id: String?
  let name: String
  let path: String
  let bytes: UInt64
  let sha256: String
  let created_ms: Int64
}
struct AttachmentsReply: Decodable, NativeValue { let attachments: [AttachmentRecord] }
struct AttachmentInputReply: Decodable, NativeValue { let text: String }

// A Chat has one model and no team tools. Revision is the stored workflow
// revision; model changes require an idle, cleaned-up chat. A promotion keeps
// task_id and all message/timeline IDs, creates a Git worktree, and returns the
// ordinary CreatedTaskReply. Continue with its new view.control.session.
struct ChatSettingsReply: Decodable, NativeValue {
  let task_id: Int64
  let revision: Int64
  let model: ModelIdentity
  let effort: Effort
}

struct WorkspaceRetryInfoData: Decodable, NativeValue {
  struct Retry: Decodable, Sendable {
    let token: String
    let preserved_path: String?
    let checkout_commit: String
    let previous_branch: String?
  }
  // nil means the checkout is already usable or needs a different recovery.
  let retry: Retry?
  // Recorded paths preserved by earlier retries, including Git registrations.
  let preserved_paths: [String]
}
