import Foundation

nonisolated struct NativeFailure: LocalizedError, Sendable {
  let message: String
  var invalidResponse = false
  var staleQuestion = false
  // Connection evidence can survive a rejected synchronous request.
  var modelCatalog: CLIModelCatalog? = nil
  // "pending" while macOS asks the user about a folder, "denied" once refused.
  var folderAccess: String? = nil
  var cliRecovery: CLIRecovery? = nil
  var errorDescription: String? { message }
}

nonisolated struct NativeResponse<Reply: Decodable & Sendable>: Decodable {
  let value: Reply
  private enum Key: String, CodingKey { case ok, data, error, stale_question, model_catalog, folder_access, cli_recovery }
  init(from decoder: Decoder) throws {
    let fields = try decoder.container(keyedBy: Key.self)
    if try fields.decode(Bool.self, forKey: .ok) {
      value = try fields.decode(Reply.self, forKey: .data)
    } else {
      let message = try fields.decode(String.self, forKey: .error)
      guard !message.isEmpty else {
        throw DecodingError.dataCorruptedError(
          forKey: .error, in: fields, debugDescription: "Empty error")
      }
      throw NativeFailure(
        message: message,
        staleQuestion: try fields.decodeIfPresent(Bool.self, forKey: .stale_question) ?? false,
        modelCatalog: try fields.decodeIfPresent(CLIModelCatalog.self, forKey: .model_catalog),
        folderAccess: try fields.decodeIfPresent(String.self, forKey: .folder_access),
        cliRecovery: try fields.decodeIfPresent(CLIRecovery.self, forKey: .cli_recovery))
    }
  }
  static func decode(_ data: Data) throws -> Reply {
    do { return try JSONDecoder().decode(Self.self, from: data).value } catch is DecodingError {
      throw NativeFailure(message: "The app received an invalid response. Reconnect the task view.", invalidResponse: true)
    }
  }
}

// Each operation fixes its response type. Callers cannot pair a request with
// an unrelated decoder or build action permissions from arbitrary JSON keys.
nonisolated protocol NativeRequest: Encodable, Sendable {
  associatedtype Reply: Decodable & Sendable
  static var operation: String { get }
}
nonisolated struct RequestEnvelope<Request: NativeRequest>: Encodable {
  let request: Request
  private enum Key: String, CodingKey { case op }
  func encode(to encoder: Encoder) throws {
    try request.encode(to: encoder)
    var fields = encoder.container(keyedBy: Key.self)
    try fields.encode(Request.operation, forKey: .op)
  }
}

nonisolated enum NativeRequests {
  struct CheckShutdown: NativeRequest {
    static let operation = "shutdown_status"
    typealias Reply = ShutdownStatus
  }
  struct Open: NativeRequest {
    static let operation = "open"
    typealias Reply = HomeReply
    let directory: String
  }
  struct Home: NativeRequest {
    static let operation = "home"
    typealias Reply = HomeReply
    var before: Int64? = nil
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct SearchTasks: NativeRequest {
    static let operation = "search_tasks"
    typealias Reply = TaskSearchReply
    let query: String
    var before: Int64? = nil
  }
  struct SetNotifications: NativeRequest {
    static let operation = "set_notifications"
    typealias Reply = HomeReply
    let notifications: NotificationPreferences
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct RenameProject: NativeRequest {
    static let operation = "rename_project"
    typealias Reply = HomeReply
    let project: String
    let name: String?
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct SetProjectHidden: NativeRequest {
    static let operation = "set_project_hidden"
    typealias Reply = HomeReply
    let project: String
    let hidden: Bool
  }
  struct Storage: NativeRequest {
    static let operation = "storage"
    typealias Reply = StorageStatus
  }
  struct OpenTask: NativeRequest {
    static let operation = "open_task"
    typealias Reply = TaskViewReply
    let task_id: Int64
  }
  struct PrepareTask: NativeRequest {
    static let operation = "prepare_task"
    typealias Reply = TaskViewReply
    let task_id: Int64
  }
  struct Poll: NativeRequest {
    static let operation = "poll"
    typealias Reply = TaskViewReply
    let task_id: Int64
    let session: String
    let since_revision: UInt64?
    var report_revision: Int64? = nil
  }
  struct State: NativeRequest {
    static let operation = "poll"
    typealias Reply = StateReply
    let task_id: Int64
    let session: String
    let state_only = true
    var report_revision: Int64? = nil
  }
  struct ThreadOpen: NativeRequest {
    static let operation = "thread_open"
    typealias Reply = ThreadBatch
    let task_id: Int64
    var count = 40
  }
  struct ThreadChanges: NativeRequest {
    static let operation = "thread_changes"
    typealias Reply = ThreadBatch
    let task_id: Int64
    let since_revision: UInt64
  }
  struct ThreadEarlier: NativeRequest {
    static let operation = "thread_earlier"
    typealias Reply = ThreadBatch
    let task_id: Int64
    let before_ordinal: Int64
    var count = 40
  }
  struct Action: NativeRequest {
    static let operation = "action"
    typealias Reply = ActionReply
    let task_id: Int64
    let action: TaskAction
  }
  struct Connect: NativeRequest {
    static let operation = "connect"
    typealias Reply = ConnectionReply
    let client: ClientConfiguration
    let workspace: String?
    let max_percent: Double
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct CheckCLIVersions: NativeRequest {
    static let operation = "check_cli_versions"
    typealias Reply = HomeReply
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct PrepareCLIUpdate: NativeRequest {
    static let operation = "prepare_cli_update"
    typealias Reply = CLIUpdatePlan
    let provider: String
    var account: String? = nil
    var profile: String? = nil
    var executable: String? = nil
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct ConfirmCLIUpdate: NativeRequest {
    static let operation = "confirm_cli_update"
    typealias Reply = HomeReply
    let confirmation: String
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct CancelCLIUpdate: NativeRequest {
    static let operation = "cancel_cli_update"
    typealias Reply = HomeReply
  }
  struct BeginConnection: NativeRequest {
    static let operation = "begin_connection"
    typealias Reply = HomeReply
    let provider: String
    var account: String? = nil
    var executable: String? = nil
    var workspace: String? = nil
    let max_percent: Double
    var limits: [String: Double] = [:]
  }
  struct BeginAccountLogin: NativeRequest {
    static let operation = "begin_account_login"
    typealias Reply = HomeReply
    let provider: String
    let label: String
    var executable: String? = nil
    var profile: String? = nil
  }
  struct RenameAccount: NativeRequest {
    static let operation = "rename_account"
    typealias Reply = HomeReply
    let provider: String
    // Use account for a connected login, or profile for a pending registration.
    var account: String? = nil
    var profile: String? = nil
    let label: String
  }
  struct RemoveAccount: NativeRequest {
    static let operation = "remove_account"
    typealias Reply = AccountRemovalReply
    let provider: String
    var account: String? = nil
    var profile: String? = nil
    // nil only previews. After confirmation, echo uses unchanged, including [].
    var confirmed_uses: [AccountUse]? = nil
  }
  struct CancelConnection: NativeRequest {
    static let operation = "cancel_connection"
    typealias Reply = HomeReply
  }
  struct ConnectionStatus: NativeRequest {
    static let operation = "connection_status"
    typealias Reply = HomeReply
  }
  struct VerifyCLIConnection: NativeRequest {
    static let operation = "verify_cli_connection"
    typealias Reply = HomeReply
    let provider: String
    var account: String? = nil
  }
  // Reads one account's usage again in the background; Home lists it as
  // refreshing until the read ends. Provider is the usage provider (openai, anthropic, google).
  struct RefreshUsage: NativeRequest {
    static let operation = "refresh_usage"
    typealias Reply = HomeReply
    let provider: String
    let account: String
  }
  // Account is ClientConfiguration.account, the verified identity, never its label.
  struct SetAccountCredits: NativeRequest {
    static let operation = "set_account_credits"
    typealias Reply = HomeReply
    let provider: String
    let account: String
    let allowed: Bool
  }
  struct SetLimits: NativeRequest {
    static let operation = "set_limits"
    typealias Reply = HomeReply
    let provider: String
    var account: String? = nil
    let limits: [String: Double]
  }
  struct ProjectInfo: NativeRequest {
    static let operation = "project_info"
    typealias Reply = ProjectInfoReply
    let project: String
  }
  struct Crews: NativeRequest {
    static let operation = "crews"
    typealias Reply = CrewsReply
  }
  // Legacy composition API; 0.1 screens use NewTask below. An empty base means
  // the repository's default branch at creation time.
  struct CreateCrewTask: NativeRequest {
    static let operation = "create_crew_task"
    typealias Reply = TaskCreation
    // No project uses a managed folder; only a single-role selection is a Chat.
    let project: String?
    let base: String
    let crew: CrewSelection
    let request: String
  }
  struct PollTaskCreation: NativeRequest {
    static let operation = "poll_task_creation"
    typealias Reply = TaskCreation
    let operation_id: String
  }
  struct CancelTaskCreation: NativeRequest {
    static let operation = "cancel_task_creation"
    typealias Reply = TaskCreation
    let operation_id: String
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct ContinueWithoutWorktree: NativeRequest {
    // Legacy compatibility only; do not expose this fallback in 0.1.
    static let operation = "continue_without_worktree"
    typealias Reply = TaskCreation
    let operation_id: String
  }
  struct Roles: NativeRequest {
    static let operation = "roles"
    typealias Reply = RolesReply
  }
  struct Teams: NativeRequest {
    static let operation = "teams"
    typealias Reply = [ExecutionSnapshot]
  }
  struct CreateRole: NativeRequest {
    static let operation = "create_role"
    typealias Reply = RoleRevision
    let definition: RoleDefinition
  }
  struct UpdateRole: NativeRequest {
    static let operation = "update_role"
    typealias Reply = RoleRevision
    let expected: RoleReference
    let definition: RoleDefinition
  }
  struct DeleteRole: NativeRequest {
    static let operation = "delete_role"
    typealias Reply = CrewsReply
    let expected: RoleReference
  }
  struct DeleteTeam: NativeRequest {
    static let operation = "delete_team"
    typealias Reply = CrewsReply
    let expected: ExecutionReference
    var replacement_default: Int64? = nil
  }
  struct UpdateRoleTeam: NativeRequest {
    static let operation = "update_role_team"
    typealias Reply = ExecutionSnapshot
    let expected: ExecutionReference
    let bindings: [RoleBinding]
  }
  struct CreateRoleTeam: NativeRequest {
    static let operation = "create_role_team"
    typealias Reply = ExecutionSnapshot
    let name: String
    let bindings: [RoleBinding]
  }
  // Applies model and effort to the named role definitions. No crew reference.
  // Capture role definitions before applying; restore with UpdateRole using the
  // returned role revisions. Speed and instructions stay unchanged.
  struct ApplyRoleRecommendations: NativeRequest {
    static let operation = "apply_role_recommendations"
    typealias Reply = RolesReply
    let roles: [Int64]
  }
  // Adds a default role the user lacks, by its recommendation-table key, with
  // that row's recommended model and effort. It joins no crew.
  // Legacy screen call site only; the host no longer accepts this operation.
  struct AddRecommendedRole: NativeRequest {
    static let operation = "add_recommended_role"
    typealias Reply = RoleRevision
    let role: String
  }
  struct TaskExecution: NativeRequest {
    static let operation = "task_execution"
    typealias Reply = ExecutionSnapshot
    let task_id: Int64
    let session: String
  }
  struct CopyTeam: NativeRequest {
    static let operation = "copy_team"
    typealias Reply = HomeReply
    let source: ExecutionReference
    let name: String
  }
  struct DefaultTeam: NativeRequest {
    static let operation = "default_team"
    typealias Reply = HomeReply
    let id: Int64
  }
  struct Trash: NativeRequest {
    static let operation = "trash"
    typealias Reply = TrashReply
    var before: Int64? = nil
  }
  struct TrashTask: NativeRequest {
    static let operation = "trash_task"
    typealias Reply = HomeReply
    let task_id: Int64
  }
  struct RestoreTask: NativeRequest {
    static let operation = "restore_task"
    typealias Reply = HomeReply
    let task_id: Int64
  }
  // Deletes a trashed task now, or every one with no task_id.
  struct DeleteTrashed: NativeRequest {
    static let operation = "delete_trashed"
    typealias Reply = TrashReply
    var task_id: Int64? = nil
  }
  struct Reference: NativeRequest {
    static let operation = "reference"
    typealias Reply = String
    let task_id: Int64
    let session: String
    let reference: TimelineReference
  }
  struct Diff: NativeRequest {
    static let operation = "diff"
    typealias Reply = WorkspaceChanges
    let task_id: Int64
    let session: String
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct Files: NativeRequest {
    static let operation = "workspace_tree"
    typealias Reply = WorkspaceTree
    let task_id: Int64
    let session: String
  }
  // Legacy screen call site only; the host no longer accepts this operation.
  struct ReadFile: NativeRequest {
    static let operation = "workspace_file"
    typealias Reply = WorkspaceFileContent
    let task_id: Int64
    let session: String
    let path: [UInt8]
  }
  struct Detach: NativeRequest {
    static let operation = "detach"
    typealias Reply = DetachReply
  }
  struct Shutdown: NativeRequest {
    static let operation = "shutdown"
    typealias Reply = ShutdownReply
  }
}

nonisolated enum TaskAction: Encodable, Sendable {
  // Use the running delegated attempt ID. The Lead resumes after role cleanup.
  case stopRole(session: String, revision: UInt64, attempt: Int64)
  // Legacy call site only; ask_role is no longer accepted by the host.
  case askRole(session: String, revision: UInt64, workflow: Int64, attempt: Int64, text: String)
  case run(session: String, revision: UInt64, workflow: Int64)
  // Resume is an explicit cancellation reset; Run alone keeps a stopped task stopped.
  case resume(session: String, revision: UInt64, workflow: Int64)
  case cancel(session: String, revision: UInt64, workflow: Int64? = nil, owner: ProcessOwner? = nil)
  case answerLimit(session: String, revision: UInt64, workflow: Int64, choice: LimitChoice)
  case recover(session: String, revision: UInt64, workflow: Int64, owner: ProcessOwner)
  case reconcileWorkspace(session: String, revision: UInt64, workflow: Int64, checkpoint: Int64)
  // Echo a NativeApprovalChoice.response; this never accepts an inferred grant.
  // instructions is accepted only with a platform decline choice, saved as a
  // user message, then delivered after the native decline. Session grants must
  // be offered by the platform in ApprovalPrompt.choices.
  case respondNative(session: String, revision: UInt64, request: UInt64, response: JSON, instructions: String? = nil)
  case respondElicitation(session: String, revision: UInt64, request: UInt64, decision: ElicitationDecision, content: JSON?)
  case respond(session: String, revision: UInt64, request: UInt64, accept: Bool)
  case editPendingMessage(session: String, id: Int64, expectedText: String, text: String)
  case deletePendingMessage(session: String, id: Int64, expectedText: String)
  case message(session: String, id: String, text: String, reply: Int64?)
  private enum Key: String, CodingKey {
    case action, session, revision, workflow_revision, owner, request_id, accept, message_id, text, checkpoint,
      reply_to, choice, expected_text, decision, content, attempt_id, response, instructions
  }
  func encode(to encoder: Encoder) throws {
    var fields = encoder.container(keyedBy: Key.self)
    switch self {
    case .stopRole(let session, let revision, let attempt):
      try fields.encode("stop_role", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(attempt, forKey: .attempt_id)
    case .resume(let session, let revision, let workflow):
      try fields.encode("resume", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(workflow, forKey: .workflow_revision)
    case .askRole(let session, let revision, let workflow, let attempt, let text):
      try fields.encode("ask_role", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(workflow, forKey: .workflow_revision)
      try fields.encode(attempt, forKey: .attempt_id)
      try fields.encode(text, forKey: .text)
    case .run(let session, let revision, let workflow):
      try fields.encode("run", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(workflow, forKey: .workflow_revision)
    case .answerLimit(let session, let revision, let workflow, let choice):
      try fields.encode("answer_limit", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(workflow, forKey: .workflow_revision)
      try fields.encode(choice, forKey: .choice)
    case .reconcileWorkspace(let session, let revision, let workflow, let checkpoint):
      try fields.encode("reconcile_workspace", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(workflow, forKey: .workflow_revision)
      try fields.encode(checkpoint, forKey: .checkpoint)
    case .cancel(let session, let revision, let workflow, let owner):
      try fields.encode("cancel", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encodeIfPresent(workflow, forKey: .workflow_revision)
      try fields.encodeIfPresent(owner, forKey: .owner)
    case .recover(let session, let revision, let workflow, let owner):
      try fields.encode("recover", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(workflow, forKey: .workflow_revision)
      try fields.encode(owner, forKey: .owner)
    case .respondNative(let session, let revision, let request, let response, let instructions):
      try fields.encode("respond_native", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(request, forKey: .request_id)
      try fields.encode(response, forKey: .response)
      try fields.encodeIfPresent(instructions, forKey: .instructions)
    case .respondElicitation(let session, let revision, let request, let decision, let content):
      try fields.encode("respond_elicitation", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(request, forKey: .request_id)
      try fields.encode(decision, forKey: .decision)
      try fields.encodeIfPresent(content, forKey: .content)
    case .respond(let session, let revision, let request, let accept):
      try fields.encode("respond", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(revision, forKey: .revision)
      try fields.encode(request, forKey: .request_id)
      try fields.encode(accept, forKey: .accept)
    case .editPendingMessage(let session, let id, let expectedText, let text):
      try fields.encode("edit_pending_message", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(id, forKey: .message_id)
      try fields.encode(expectedText, forKey: .expected_text)
      try fields.encode(text, forKey: .text)
    case .deletePendingMessage(let session, let id, let expectedText):
      try fields.encode("delete_pending_message", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(id, forKey: .message_id)
      try fields.encode(expectedText, forKey: .expected_text)
    case .message(let session, let id, let text, let reply):
      try fields.encode("message", forKey: .action)
      try fields.encode(session, forKey: .session)
      try fields.encode(id, forKey: .message_id)
      try fields.encode(text, forKey: .text)
      try fields.encodeIfPresent(reply, forKey: .reply_to)
    }
  }
}


extension NativeRequests {
  struct CurrentFolderChanges: NativeRequest {
    static let operation = "current_folder_changes"
    typealias Reply = CurrentFolderChangesReply
    let task_id: Int64
    let session: String
  }
}

extension NativeRequests {
  struct TaskPlan: NativeRequest {
    static let operation = "task_plan"
    typealias Reply = TaskPlanData
    let task_id: Int64
  }
  struct RenameTask: NativeRequest {
    static let operation = "rename_task"
    typealias Reply = HomeReply
    let task_id: Int64
    let title: String
  }
  struct ArchiveTask: NativeRequest {
    static let operation = "archive_task"
    typealias Reply = HomeReply
    let task_id: Int64
    let archived: Bool
  }
  struct Archive: NativeRequest {
    static let operation = "archive"
    typealias Reply = ArchiveReply
  }
}

extension NativeRequests {
  struct ImportAttachment: NativeRequest {
    static let operation = "import_attachment"
    typealias Reply = AttachmentRecord
    let source: String
    var task_id: Int64? = nil
    var draft_id: String? = nil
  }
  struct Attachments: NativeRequest {
    static let operation = "attachments"
    typealias Reply = AttachmentsReply
    let task_id: Int64
  }
  struct ClaimAttachments: NativeRequest {
    static let operation = "claim_attachments"
    typealias Reply = AttachmentsReply
    let task_id: Int64
    let ids: [String]
  }
  struct DiscardDraftAttachment: NativeRequest {
    static let operation = "discard_draft_attachment"
    typealias Reply = JSON
    let id: String
    let draft_id: String
  }
  // Append text to the user's message only after selecting the attachment IDs.
  // Native sends stable saved paths; callers need not format or parse paths.
  struct AttachmentInput: NativeRequest {
    static let operation = "attachment_input"
    typealias Reply = AttachmentInputReply
    let task_id: Int64?
    let ids: [String]
  }
}

extension NativeRequests {
  // team_id nil means Let Lead choose. With no project this creates a Chat;
  // an explicit team without a project creates a folderless task. attachments
  // are draft record IDs from ImportAttachment; the host claims them before run.
  struct NewTask: NativeRequest {
    static let operation = "new_task"
    typealias Reply = TaskCreation
    let project: String?
    var base = ""
    let team_id: Int64?
    let request: String
    var attachments: [String] = []
  }
  struct ChatSettings: NativeRequest {
    static let operation = "chat_settings"
    typealias Reply = ChatSettingsReply
    let task_id: Int64
  }
  struct SetChatModel: NativeRequest {
    static let operation = "set_chat_model"
    typealias Reply = ChatSettingsReply
    let task_id: Int64
    let session: String
    let revision: Int64
    let model: ModelIdentity
    // Omit for the verified CLI/documented default; no extra Chat effort setting is needed.
    var effort: Effort? = nil
  }
  struct PromoteChat: NativeRequest {
    static let operation = "promote_chat"
    typealias Reply = CreatedTaskReply
    let task_id: Int64
    let session: String
    let revision: Int64
    let project: String
    var base = ""
  }
}

extension NativeRequests {
  // Restores a built-in role's instructions, symbol and connected recommended
  // model. No available candidate leaves the model unset. Existing tasks keep
  // their pinned role revisions. Custom roles have no built-in default.
  struct ResetRole: NativeRequest {
    static let operation = "reset_role"
    typealias Reply = RoleRevision
    let expected: RoleReference
  }
  struct TaskServers: NativeRequest {
    static let operation = "task_servers"
    typealias Reply = TaskServersReply
    let task_id: Int64
    let session: String
  }
  struct StopServer: NativeRequest {
    static let operation = "stop_server"
    typealias Reply = TaskServersReply
    let task_id: Int64
    let session: String
    let reference: ServerReference
  }
}
