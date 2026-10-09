import Foundation

// A nullable wire field is still required to be present. Synthesized Optional
// decoding would also accept a missing key, hiding an incompatible core reply.
@propertyWrapper
struct RequiredNullable<Value: Codable & Equatable & Sendable>: Codable, Equatable, Sendable {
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

struct ExecutionReference: Codable, Equatable, Sendable {
  let id: Int64
  let revision: Int64
}

struct ModelIdentity: Codable, Equatable, Hashable, Sendable {
  let provider: String
  let account: String
  let product: String
  let model: String
}

struct RoleReference: Codable, Equatable, Sendable {
  let id: Int64
  let revision: Int64
}

enum RoleSymbol: String, Codable, CaseIterable, Sendable {
  case compass, code, sparkles, pen, eye, flask, book, bug
  case magnifyingGlass = "magnifying_glass"
  case shieldCheck = "shield_check"
}

enum PermissionContract: String, Codable, Sendable {
  case legacyRoles = "legacy_roles"
  case perCall = "per_call"
}
enum CallPurpose: String, Codable, Sendable {
  case work, review
  case readOnly = "read_only"
  case followUp = "follow_up"
}

enum RoleKind: String, Codable, Sendable {
  case work, review
  case readOnly = "read_only"
}

struct RoleFunction: Codable, Equatable, Sendable {
  var id: String
  var name: String
  var instructions: String
  var calls_model: Bool
}

struct RoleDefinition: Codable, Equatable, Sendable {
  var model: ModelIdentity?
  var effort: Effort? = nil
  var name: String
  var instructions: String
  var symbol: RoleSymbol = .sparkles
  var functions: [RoleFunction] = []
}

struct RoleRevision: Decodable, Equatable, Sendable, Identifiable {
  let reference: RoleReference
  let definition: RoleDefinition
  var id: Int64 { reference.id }
}

struct ModelCapability: Codable, Equatable, Sendable {
  let model: ModelIdentity
  let effort: EffortSupport
}

enum CrewSelection: Encodable, Sendable {
  case role(RoleReference)
  case team(ExecutionReference)
  case adHoc(roles: [RoleReference], planner: Int64? = nil)
  private enum Key: String, CodingKey { case kind, role, team, roles, planner }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .role(let role):
      try fields.encode("role", forKey: .kind)
      try fields.encode(role, forKey: .role)
    case .team(let team):
      try fields.encode("team", forKey: .kind)
      try fields.encode(team, forKey: .team)
    case .adHoc(let roles, let planner):
      try fields.encode("ad_hoc", forKey: .kind)
      try fields.encode(roles, forKey: .roles)
      try fields.encodeIfPresent(planner, forKey: .planner)
    }
  }
}

enum Crew: Decodable, Sendable, Identifiable {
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

struct CrewsReply: Decodable, Sendable {
  let crews: [Crew]
  let models: [ModelCapability]
}

struct RolesReply: Decodable, Sendable {
  let roles: [RoleRevision]
  let models: [ModelCapability]
}

struct RoleBinding: Encodable, Sendable {
  let role: RoleReference
  var model: ModelIdentity? = nil
  var effort: Effort? = nil
  var required = false
}

enum Effort: Codable, Equatable, Hashable, Sendable {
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

enum EffortSupport: Codable, Equatable, Sendable {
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

enum EffortPreference: Codable, Equatable, Sendable {
  case sitta
  case fixed(Effort)
  private enum Key: String, CodingKey { case mode, value }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    switch try fields.decode(String.self, forKey: .mode) {
    case "sitta": self = .sitta
    case "fixed": self = .fixed(try fields.decode(Effort.self, forKey: .value))
    default: throw DecodingError.dataCorruptedError(forKey: .mode, in: fields, debugDescription: "Unknown effort preference")
    }
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .sitta: try fields.encode("sitta", forKey: .mode)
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

enum ModelPreference: Codable, Equatable, Sendable {
  case sitta
  case fixed(ModelIdentity)
  private enum Key: String, CodingKey { case mode, value }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    switch try fields.decode(String.self, forKey: .mode) {
    case "sitta": self = .sitta
    case "fixed": self = .fixed(try fields.decode(ModelIdentity.self, forKey: .value))
    default:
      throw DecodingError.dataCorruptedError(
        forKey: .mode, in: fields, debugDescription: "Unknown model preference")
    }
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .sitta: try fields.encode("sitta", forKey: .mode)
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
struct ExecutionSnapshot: Decodable, Sendable, Identifiable {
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
      }
      let id: String
      let definition: RoleReference?
      let name: String
      let instructions: String
      // Only historical execution snapshots carry a fixed role kind.
      let kind: RoleKind?
      let symbol: RoleSymbol
      let required: Bool
      let inherits_role_model: Bool
      let inherits_role_effort: Bool
      let effort_requires_selection: Bool
      let execution: Execution
    }
    let name: String
    let instructions: String
    let permission_contract: PermissionContract
    let orchestrator: String?
    let preferences: Preferences
    let roles: [Member]
    let composition: Composition
    let runtime_models: [String: Preferences]?
    func model(for member: Member) -> ModelIdentity? {
      (runtime_models?[member.id]?.model ?? member.execution.model ?? preferences.model).model
    }
    func effort(for member: Member) -> Effort? {
      guard !member.effort_requires_selection else { return nil }
      return (runtime_models?[member.id]?.effort ?? member.execution.effort ?? preferences.effort).effort
    }
  }
  let reference: ExecutionReference
  let config: Configuration
  var id: Int64 { reference.id }
}

struct LimitQuestion: Codable, Equatable, Sendable {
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

enum LimitChoice: Encodable, Sendable {
  case wait, stop, continueTo100
  case switchModel(ModelIdentity, effort: Effort? = nil)
  private enum Key: String, CodingKey { case choice, model, effort }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .continueTo100: try fields.encode("continue_to_100", forKey: .choice)
    case .wait: try fields.encode("wait", forKey: .choice)
    case .stop: try fields.encode("stop", forKey: .choice)
    case .switchModel(let model, let effort):
      try fields.encode("switch", forKey: .choice)
      try fields.encode(model, forKey: .model)
      try fields.encodeIfPresent(effort, forKey: .effort)
    }
  }
}

enum ProcessOwner: Codable, Equatable, Sendable {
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

struct ApprovalPrompt: Codable, Equatable, Sendable {
  let id: UInt64
  let kind: String
  let detail: JSON
}

struct NativePlan: Codable, Equatable, Sendable {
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

struct TaskPlanState: Codable, Equatable, Sendable {
  struct Plan: Codable, Equatable, Sendable {
    struct Responsibility: Codable, Equatable, Sendable {
      let role: String
      let scope: String
      let acceptance: String
      let requires_review: Bool
    }
    struct OmittedRole: Codable, Equatable, Sendable {
      let role: String
      let reason: String
    }
    let responsibilities: [Responsibility]
    let omitted: [OmittedRole]
    let reason: String
  }
  struct Evidence: Codable, Equatable, Sendable {
    struct Assessment: Codable, Equatable, Sendable {
      let summary: String
      let evidence: String
      let limitations: [String]
    }
    let role: String
    let attempt_id: Int64
    let workspace_revision: String
    let last_command: Int64?
    let last_tool: Int64?
    let assessment: Assessment
    let purpose: CallPurpose?
  }
  let team: ExecutionReference
  let revision: Int64
  let plan: Plan
  let evidence: [Evidence]
}

struct ControlSnapshot: Codable, Equatable, Sendable {
  let session: String
  let revision: UInt64
  let workflow_revision: Int64
  let running: Bool
  let cancelling: Bool
  let recovering: Bool
  @RequiredNullable var recovery: ProcessOwner?
  @RequiredNullable var pending: ApprovalPrompt?
  @RequiredNullable var status: String?
  let can_run: Bool
  let can_cancel: Bool
  @RequiredNullable var question: String?
  @RequiredNullable var limit_question: LimitQuestion?
  @RequiredNullable var task_plan: TaskPlanState? = nil
  @RequiredNullable var native_plan: NativePlan? = nil
  @RequiredNullable var waiting_until: Int64?
  let pending_messages: UInt64
  // Publication and approval detail are displayed evidence, not action inputs.
  @RequiredNullable var publication: JSON?
}

struct StorageStatus: Codable, Equatable, Sendable {
  @RequiredNullable var bytes: UInt64?
  @RequiredNullable var measured_ms: UInt64?
  @RequiredNullable var error: String?
}

struct TimelineCursor: Codable, Equatable, Sendable {
  let journal: String
  let task_id: Int64
  let seq: Int64
}
struct TimelineSource: Codable, Equatable, Sendable {
  let attempt_id: Int64
  let role: String
  let provider: String
  let model: String
}
struct TimelineReference: Codable, Equatable, Sendable {
  enum Kind: String, Codable, Sendable { case message, tool, command, verification, publication }
  let kind: Kind
  let id: Int64
}
struct TimelineStream: Codable, Equatable, Sendable {
  let started_ms: Int64?
  let ended_ms: Int64?
  enum Operation: String, Codable, Sendable { case start, append, replace, end }
  enum Status: String, Codable, Sendable { case streaming, complete, interrupted }
  let turn_id: String
  let item_id: String
  let part: UInt32
  let operation: Operation
  let status: Status
}
struct TimelineEntry: Codable, Equatable, Sendable {
  let payload: TimelinePayload?
  let seq: Int64
  let at_ms: Int64
  @RequiredNullable var source: TimelineSource?
  let kind: String
  let text: String
  let detail: String
  @RequiredNullable var reference: TimelineReference?
  let truncated: Bool
  // Rust deliberately omits stream for non-stream entries.
  let stream: TimelineStream?
}
struct TimelineTask: Codable, Equatable, Sendable {
  let initial_delivery: MessageReceipt?
  let id: Int64
  let request: String
  let request_truncated: Bool
  let state: String
}
struct TimelinePage: Codable, Equatable, Sendable {
  let chapters: [AttemptChapter]
  let checks: [TimelineCheck]
  let messages: [MessageDelivery]
  let cursor: TimelineCursor
  let entries: [TimelineEntry]
  let has_more: Bool
  @RequiredNullable var omitted_through: Int64?
  let prior_history_unavailable: Bool
  let capture_unfinished: Bool
  let task: TimelineTask
}

struct TaskRow: Decodable, Equatable, Sendable, Identifiable {
  let project: String
  let workspace: String
  @RequiredNullable var status: TaskStatus?
  @RequiredNullable var last_activity_ms: Int64?
  let id: Int64
  let request: String
  let prepared: Bool
  let state: String
}
struct TeamRow: Decodable, Equatable, Sendable, Identifiable {
  let reference: ExecutionReference
  let config: JSON
  var id: Int64 { reference.id }
}
struct ClientConfiguration: Codable, Equatable, Sendable {
  let provider: String
  let executable: String
}
struct HomeReply: Decodable, Sendable {
  let response_needed: UInt64
  let usage: [ProviderUsage]
  let tasks: [TaskRow]
  let teams: [TeamRow]
  let default_team: ExecutionReference
  let clients: [ClientConfiguration]
  let catalog: [JSON]
  let projects: [String]
  let project_modes: [String: String]
  let policy: PolicyReply
  let storage: StorageStatus
}
struct PolicyReply: Decodable, Sendable {
  struct Limit: Decodable, Sendable {
    let window: String
    let max_percent: Double
  }
  struct Model: Decodable, Sendable {
    let model: JSON
    let limits: [Limit]
  }
  let revision: String
  let models: [Model]
  /// Each provider's reported windows with their saved ceilings. Models of one
  /// account share windows; the first saved value per window is shown.
  var windows: [(provider: String, window: String, percent: Double)] {
    var seen = Set<String>()
    var result: [(provider: String, window: String, percent: Double)] = []
    for entry in models {
      let provider = entry.model["provider"].text
      for limit in entry.limits where seen.insert(provider + "\u{0}" + limit.window).inserted {
        result.append((provider, limit.window, limit.max_percent))
      }
    }
    return result
  }
}
struct GitBranchRow: Codable, Equatable, Sendable, Identifiable {
  let name: String
  let commit: String
  let current: Bool
  let `default`: Bool
  var id: String { name }
}
struct GitSourceSummary: Codable, Equatable, Sendable {
  let branches: [GitBranchRow]
  let truncated: Bool
  let uncommitted: Int
}
struct ProjectInfoReply: Decodable, Sendable {
  @RequiredNullable var git: GitSourceSummary?
}
struct TrashReply: Decodable, Sendable {
  struct Row: Decodable, Sendable, Identifiable {
    struct Task: Decodable, Sendable {
      let id: Int64
      let request: String
    }
    let task: Task
    let deleted_ms: Int64
    let expires_ms: Int64
    let purging: Bool
    var id: Int64 { task.id }
  }
  let tasks: [Row]
}
struct TaskViewReply: Decodable, Sendable {
  let workspace: WorkspaceLocation
  let control: ControlSnapshot
  let timeline: TimelinePage
  let storage: StorageStatus
}
struct StateReply: Decodable, Sendable {
  let control: ControlSnapshot
  let storage: StorageStatus
}
struct ActionReply: Decodable, Sendable { let control: ControlSnapshot }
struct CreatedTaskReply: Decodable, Sendable {
  let task_id: Int64
  let view: TaskViewReply
  let home: HomeReply
  @RequiredNullable var run_error: String?
}
struct ConnectionReply: Decodable, Sendable { let home: HomeReply }
struct ShutdownReply: Decodable, Sendable {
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
struct DetachReply: Decodable, Sendable { let detached: Bool }


struct WorkspaceFile: Decodable, Sendable {
  enum Kind: String, Decodable, Sendable { case file, directory, symlink }
  let kind: Kind
  let mode: UInt32
  let size: UInt64
  let hash: String
  let text_available: Bool
}
struct PreexistingGitChange: Decodable, Sendable {
  let path: [UInt8]
  let display_path: String
  let index_status: String
  let worktree_status: String
}
struct WorkspaceBaseline: Decodable, Sendable {
  let captured_ms: Int64
  let git: Bool
  let preexisting_git_changes: [PreexistingGitChange]
}
struct WorkspaceFileChange: Decodable, Sendable {
  let path: [UInt8]
  let display_path: String
  let before: WorkspaceFile?
  let after: WorkspaceFile?
  let before_text: String?
  let after_text: String?
  let text_omitted: Bool
}
struct CurrentFolderChangesReply: Decodable, Sendable {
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
struct AssignedWork: Codable, Equatable, Sendable {
  let plan_revision: Int64
  let responsibility: TaskPlanState.Plan.Responsibility
}
enum AttemptEndReason: String, Codable, Sendable {
  case completed, continuing, checksFailedReturn = "checks_failed_return"
  case awaitingResponse = "awaiting_response", cancelled, error
}
struct RoleHandoff: Codable, Equatable, Sendable {
  let from: String
  let to: String
  let reason: String
}
struct ToolMetadata: Codable, Equatable, Sendable {
  enum Kind: String, Codable, Sendable { case read, modify, search, command, other }
  struct Target: Codable, Equatable, Sendable {
    let path: String
    let additions: UInt64?
    let deletions: UInt64?
  }
  let kind: Kind
  let targets: [Target]
  let working_directory: String?
  let command: String?
}
struct ToolActivity: Codable, Equatable, Sendable {
  enum Status: String, Codable, Sendable {
    case running = "Running", completed = "Completed", failed = "Failed", declined = "Declined"
  }
  let turn_id: String
  let item_id: String
  let status: Status
  let metadata: ToolMetadata
}
enum TimelinePayload: Codable, Equatable, Sendable {
  case assignment(AssignedWork?)
  case transition(AttemptEndReason, TaskPlanState.Evidence.Assessment?, RoleHandoff?, AssignedWork?)
  case messageDelivery([Int64])
  case tool(ToolActivity)
  private enum Key: String, CodingKey {
    case kind, planned_work, end_reason, assessment, handoff, ids, activity
  }
  private enum Kind: String, Codable { case assignment, transition, message_delivery, tool }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    switch try fields.decode(Kind.self, forKey: .kind) {
    case .assignment:
      self = .assignment(try fields.decodeIfPresent(AssignedWork.self, forKey: .planned_work))
    case .transition:
      self = .transition(
        try fields.decode(AttemptEndReason.self, forKey: .end_reason),
        try fields.decodeIfPresent(TaskPlanState.Evidence.Assessment.self, forKey: .assessment),
        try fields.decodeIfPresent(RoleHandoff.self, forKey: .handoff),
        try fields.decodeIfPresent(AssignedWork.self, forKey: .planned_work))
    case .message_delivery:
      self = .messageDelivery(try fields.decode([Int64].self, forKey: .ids))
    case .tool:
      self = .tool(try fields.decode(ToolActivity.self, forKey: .activity))
    }
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .assignment(let work):
      try fields.encode(Kind.assignment, forKey: .kind)
      try fields.encode(work, forKey: .planned_work)
    case .transition(let reason, let assessment, let handoff, let work):
      try fields.encode(Kind.transition, forKey: .kind)
      try fields.encode(reason, forKey: .end_reason)
      try fields.encode(assessment, forKey: .assessment)
      try fields.encode(handoff, forKey: .handoff)
      try fields.encode(work, forKey: .planned_work)
    case .messageDelivery(let ids):
      try fields.encode(Kind.message_delivery, forKey: .kind)
      try fields.encode(ids, forKey: .ids)
    case .tool(let activity):
      try fields.encode(Kind.tool, forKey: .kind)
      try fields.encode(activity, forKey: .activity)
    }
  }
}
struct AttemptChapter: Codable, Equatable, Sendable {
  let attempt_id: Int64
  let source: TimelineSource
  let role_name: String?
  let role_symbol: RoleSymbol?
  let planned_work: AssignedWork?
  let started_ms: Int64
  let ended_ms: Int64?
  let end_reason: AttemptEndReason?
  let assessment: TaskPlanState.Evidence.Assessment?
  let handoff: RoleHandoff?
}
struct TimelineCheck: Codable, Equatable, Sendable {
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
  let counts: Counts?
  let started_ms: Int64
  let ended_ms: Int64?
  let duration_ms: Int64?
  let exit_code: Int32?
  let stdout: Output
  let stderr: Output
}
struct MessageReceipt: Codable, Equatable, Sendable {
  let state: MessageDelivery.State?
  let delivered_ms: Int64?
  let attempt_id: Int64?
}
struct MessageDelivery: Codable, Equatable, Sendable {
  enum State: String, Codable, Sendable { case pending, delivered, handled, cancelled }
  let message_id: Int64
  let state: State?
  let delivered_ms: Int64?
  let attempt_id: Int64?
}
struct TaskStatus: Codable, Equatable, Sendable {
  enum Kind: String, Codable, Sendable {
    case running, stopping, responseNeeded = "response_needed", waiting, stopped, done
  }
  enum Reason: String, Codable, Sendable {
    case approval, question, limit, stopConfirmation = "stop_confirmation", recovery, reset
    case interrupted, error, completed, pullRequestOpen = "pull_request_open"
  }
  let kind: Kind
  let reason: Reason?
  let detail: String?
  let resets_ms: Int64?
  let pull_request_url: String?
}
struct ProviderUsage: Codable, Equatable, Sendable {
  struct Window: Codable, Equatable, Sendable {
    let product: String
    let window: String
    let duration_minutes: Int64?
    let used_percent: Double?
    let resets_ms: Int64?
    let observed_ms: Int64
  }
  let provider: String
  let account: String
  let windows: [Window]
}
struct WorkspaceLocation: Codable, Equatable, Sendable {
  enum Mode: String, Codable, Sendable { case current, gitWorktree = "git_worktree" }
  let mode: Mode
  let project: String
  let path: String
  let branch: String?
  let base_branch: String?
  let baseline_commit: String?
}
struct FileChange: Codable, Equatable, Sendable {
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
}
struct WorkspaceChanges: Codable, Equatable, Sendable {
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
