import Foundation

// Offline check for the core-owned Native contract, independent of screen types.
@main struct CoreContractCheck {
  static func main() throws {
    let data = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
    let fixtures = try JSONDecoder().decode([String: JSON].self, from: data)
    func decode<T: Decodable>(_ type: T.Type, _ key: String) throws -> T {
      try JSONDecoder().decode(type, from: JSONEncoder().encode(fixtures[key]!))
    }
    let taskID = try decode(Int64.self, "task_id")
    let chatID = try decode(Int64.self, "chat_id")
    let pending = try decode(ControlSnapshot.self, "pending")
    precondition(pending.requesting_role?.name.isEmpty == false)
    precondition(pending.queued_requests == 0)
    let prompt = pending.pending!
    precondition(prompt.choices.contains { $0.response["decision"].text == "acceptForSession" })
    let decline = prompt.choices.first { $0.response["decision"].text == "decline" }!
    let home = try decode(HomeReply.self, "home")
    precondition(home.task_execution.inherit_cli_extensions)
    let isolatedHome = try decode(HomeReply.self, "isolated_home")
    precondition(!isolatedHome.task_execution.inherit_cli_extensions)
    let claudeInheritance = isolatedHome.connections!.first { $0.provider == "claude" }!.inheritance
    precondition(claudeInheritance.filter { ["skills", "plugins", "mcp"].contains($0.item) }.allSatisfy { $0.state == .isolated })
    for key in ["cli_update", "cli_health", "cli_updates_blocked", "connection_results"] {
      if case .object(let fields) = fixtures["home"]! { precondition(fields[key] == nil) }
    }
    for row in fixtures["home"]!["catalog"].items {
      if case .object(let fields) = row {
        precondition(fields["unavailable_efforts"] == nil && fields["unavailable_speeds"] == nil)
      }
    }
    let snapshots = try decode(AttemptSnapshotsReply.self, "call_snapshots")
    let callDiff = try decode(AttemptDiffReply.self, "call_diff")
    let restore = try decode(WorkspaceRestoreStatus.self, "workspace_restore")
    precondition(restore.checkpoint.id == snapshots.latest_restore?.id)
    precondition(restore.role == "Lead" && restore.later_calls == 0)
    precondition(restore.action == "Undo" && !restore.execution_started)
    precondition(snapshots.writes_workspace && !snapshots.running)
    precondition(snapshots.start?.workspace_snapshot?.phase == .start)
    precondition(snapshots.end?.workspace_snapshot?.phase == .end)
    precondition(snapshots.start?.workspace_snapshot?.commit == callDiff.start_commit)
    precondition(snapshots.end?.workspace_snapshot?.commit == callDiff.end_commit)
    precondition(snapshots.latest_restore?.workspace_snapshot?.restore?.applied == true)
    precondition(snapshots.latest_restore?.workspace_snapshot?.commit != nil)
    precondition(callDiff.files.contains { $0.display_path == "result.txt" })
    let changes = try decode(WorkspaceChanges.self, "changes")
    precondition(changes.updating == true && changes.files.isEmpty)
    precondition(home.chats.contains { $0.id == chatID })
    precondition(home.notification_tasks.contains { $0.requesting_role?.name == pending.requesting_role?.name })
    let plan = try decode(TaskPlanData.self, "plan")
    precondition(plan.items[0].running == true)
    precondition(plan.items[0].role?.name == pending.requesting_role?.name)
    precondition(plan.decision_details[0].source_role == plan.items[0].role)
    precondition(plan.decisions == ["Preserve the conversation"])
    let running = try decode(ControlSnapshot.self, "running")
    precondition(running.running_commands?.first?.started_ms != nil)
    precondition(running.retrying_connection == false)
    let reconnecting = try decode(ControlSnapshot.self, "reconnecting")
    precondition(reconnecting.retrying_connection == true)
    precondition(reconnecting.connection_retry_at_ms != nil)
    precondition(reconnecting.lead_stop_reason == .disconnected)
    let workspaceRetry = try decode(WorkspaceRetryInfoData.self, "workspace_retry")
    precondition(workspaceRetry.retry?.preserved_path != nil)
    precondition([40, 64].contains(workspaceRetry.retry!.checkout_commit.count))
    let servers = try decode(TaskServersReply.self, "servers")
    precondition(servers.servers.count == 1)
    precondition(servers.servers[0].role?.name == pending.requesting_role?.name)
    precondition(servers.servers[0].endpoints[0].port > 0)
    let settings = try decode(ChatSettingsReply.self, "chat")
    let role = try decode(RoleRevision.self, "role")
    let encodedRole = try JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(role.definition))
    for key in ["requires_computer_use", "fresh_session", "functions"] {
      precondition(encodedRole[key] == fixtures["role"]!["definition"][key])
    }
    let report = try decode(TaskUsageReport.self, "report")
    precondition(report.totals?.running == true)
    var requests: [JSON] = []
    func append<R: NativeRequest>(_ request: R) throws {
      requests.append(try JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(RequestEnvelope(request: request))))
    }
    try append(NativeRequests.Action(task_id: taskID, action: .respondNative(
      session: pending.session, revision: pending.revision, request: prompt.id,
      response: decline.response, instructions: "Explain instead")))
    try append(NativeRequests.Action(task_id: taskID, action: .stopRole(
      session: running.session, revision: running.revision, attempt: running.running_commands![0].attempt_id)))
    try append(NativeRequests.ResetRole(expected: role.reference))
    try append(NativeRequests.SetChatModel(task_id: chatID, session: running.session,
      revision: settings.revision, model: settings.model))
    try append(NativeRequests.PromoteChat(task_id: chatID, session: running.session,
      revision: 1, project: "/tmp/offline-contract"))
    try append(NativeRequests.TaskServers(task_id: taskID, session: running.session))
    try append(NativeRequests.StopServer(task_id: taskID, session: running.session,
      reference: servers.servers[0].reference))
    try append(NativeRequests.WorkspaceRetryInfo(task_id: taskID))
    try append(NativeRequests.RetryWorkspace(task_id: taskID, token: workspaceRetry.retry!.token))
    try append(NativeRequests.SetTaskExtensions(enabled: false))
    try append(NativeRequests.AttemptSnapshots(task_id: taskID, session: running.session, attempt_id: snapshots.attempt_id))
    try append(NativeRequests.AttemptDiff(task_id: taskID, session: running.session, attempt_id: snapshots.attempt_id))
    try append(NativeRequests.Action(task_id: taskID, action: .restoreAttempt(
      session: running.session, revision: running.revision, workflow: running.workflow_revision,
      checkpoint: snapshots.checkpoint_id!, attempt: snapshots.attempt_id)))
    try append(NativeRequests.Action(task_id: taskID, action: .undoWorkspaceRestore(
      session: running.session, revision: running.revision, workflow: running.workflow_revision,
      checkpoint: snapshots.checkpoint_id!, restore: snapshots.latest_restore!.id)))
    let reasons = try decode([LeadStopReason].self, "reasons")
    precondition(reasons == [.signedOut, .disconnected, .other])
    FileHandle.standardOutput.write(try JSONEncoder().encode(requests))
  }
}
