import Foundation

@testable import NativeFixtures
@testable import Sitta

private func changing(_ object: JSON, _ key: String, to value: JSON?) -> JSON {
  guard case .object(var fields) = object else { preconditionFailure("Expected object") }
  fields[key] = value
  return .object(fields)
}
private func responseData(_ value: JSON) throws -> Data {
  try JSONEncoder().encode(JSON.object(["ok": .bool(true), "data": value]))
}
private func rejects<Value: Decodable & Sendable>(_ type: Value.Type, _ value: JSON) throws {
  do {
    _ = try NativeResponse<Value>.decode(responseData(value))
    preconditionFailure("Invalid \(type) reply was accepted")
  } catch let failure as NativeFailure { precondition(failure.invalidResponse) }
}
private func requestJSON<Request: NativeRequest>(_ request: Request) throws -> JSON {
  try JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(RequestEnvelope(request: request)))
}

@main struct NativeProtocolTests {
  static func main() throws {
    let control = fixtureControl("session")
    for key in [
      "session", "revision", "workflow_revision", "running", "cancelling", "recovering",
      "recovery", "recovery_detail", "pending", "status", "can_run", "can_cancel", "question", "pending_messages",
      "limit_question", "waiting_until", "task_plan", "native_plan",
    ] {
      try rejects(ControlSnapshot.self, changing(control, key, to: nil))
    }
    for bad in [JSON.string("false"), .integer(0), .null] {
      try rejects(ControlSnapshot.self, changing(control, "running", to: bad))
    }
    try rejects(ControlSnapshot.self, changing(control, "revision", to: .number(1.5)))
    try rejects(ControlSnapshot.self, changing(control, "revision", to: .integer(-1)))
    try rejects(
      ControlSnapshot.self, changing(control, "pending", to: fixtureJSON(#"{"id":1,"detail":{}}"#)))
    try rejects(
      ControlSnapshot.self,
      changing(control, "recovery", to: fixtureJSON(#"{"attempt_id":1,"command_id":2}"#)))
    try rejects(TaskViewReply.self, changing(view("session"), "timeline", to: nil))
    try rejects(TaskViewReply.self, changing(view("session"), "report", to: nil))
    try rejects(StateReply.self, changing(view("session"), "report", to: nil))
    try rejects(
      TimelinePage.self,
      changing(fixturePage(), "cursor", to: fixtureJSON(#"{"journal":"j","task_id":1}"#)))
    try rejects(
      TimelinePage.self,
      changing(
        fixturePage(), "entries", to: .array([changing(fixtureEntry(1), "seq", to: .string("1"))])))
    try rejects(StorageStatus.self, changing(fixtureStorage(), "bytes", to: .string("10")))
    try rejects(ShutdownReply.self, fixtureJSON(#"{"stopped":false}"#))
    try rejects(ShutdownReply.self, .object([:]))
    let idleShutdown = fixtureShutdownStatus()
    for key in ["running_tasks", "creating_task", "connecting"] {
      try rejects(ShutdownStatus.self, changing(idleShutdown, key, to: nil))
    }
    for invalid in [JSON.integer(-1), .number(1.5), .string("1"), .null] {
      try rejects(ShutdownStatus.self, changing(idleShutdown, "running_tasks", to: invalid))
    }
    try rejects(ShutdownStatus.self, changing(idleShutdown, "creating_task", to: .string("false")))
    try rejects(ShutdownStatus.self, changing(idleShutdown, "connecting", to: .integer(0)))
    precondition(!fixtureDecode(ShutdownStatus.self, idleShutdown).needsConfirmation)
    for active in [fixtureShutdownStatus(running: 51), fixtureShutdownStatus(creating: true), fixtureShutdownStatus(connecting: true)] {
      precondition(fixtureDecode(ShutdownStatus.self, active).needsConfirmation)
    }
    let shutdownRequest = try requestJSON(NativeRequests.CheckShutdown())
    precondition(shutdownRequest["op"].text == "shutdown_status")
    for malformed in [
      #"{}"#, #"{"ok":1,"data":{}}"#, #"{"ok":true}"#, #"{"ok":false}"#,
      #"{"ok":false,"error":""}"#,
    ] {
      do {
        _ = try NativeResponse<ActionReply>.decode(Data(malformed.utf8))
        preconditionFailure("Malformed envelope was accepted")
      } catch let failure as NativeFailure { precondition(failure.invalidResponse) }
    }
    do {
      _ = try NativeResponse<ActionReply>.decode(Data(#"{"ok":false,"error":"Denied"}"#.utf8))
      preconditionFailure("Operation error was accepted")
    } catch let failure as NativeFailure {
      precondition(failure.message == "Denied" && !failure.invalidResponse && !failure.staleQuestion)
      precondition(failure.modelCatalog == nil)
    }
    do {
      _ = try NativeResponse<ActionReply>.decode(
        Data(#"{"ok":false,"error":"Question changed","stale_question":true}"#.utf8))
      preconditionFailure("Rejected question was accepted")
    } catch let failure as NativeFailure {
      precondition(failure.staleQuestion && !failure.invalidResponse)
    }
    // Unknown additive fields do not break the typed contract. Legitimate nulls
    // remain distinct from missing fields; non-stream records omit stream.
    _ = try NativeResponse<ControlSnapshot>.decode(
      responseData(changing(control, "future", to: .bool(true))))
    let page = try NativeResponse<TimelinePage>.decode(
      responseData(fixturePage([fixtureEntry(1)], seq: 1)))
    precondition(page.entries[0].stream == nil && page.entries[0].source == nil)
    let owner = try JSONDecoder().decode(
      ProcessOwner.self, from: Data(#"{"command_id":9007199254740993}"#.utf8))
    precondition(owner == .command(9_007_199_254_740_993))
    let maxRevision = try JSONDecoder().decode(
      ControlSnapshot.self,
      from:
        Data(
          String(data: JSONEncoder().encode(control), encoding: .utf8)!.replacingOccurrences(
            of: "\"revision\":7", with: "\"revision\":18446744073709551615"
          ).utf8))
    precondition(maxRevision.revision == UInt64.max)
    let maximum = try JSONEncoder().encode(
      RequestEnvelope(
        request: NativeRequests.Action(
          task_id: 9_007_199_254_740_993,
          action: .respond(
            session: "session", revision: maxRevision.revision, request: UInt64.max, accept: false))
      ))
    let maximumText = String(decoding: maximum, as: UTF8.self)
    precondition(
      maximumText.contains("18446744073709551615") && maximumText.contains("9007199254740993"))

    // Rust's host test supplies real serialized replies and decodes this test's
    // generated requests. This catches drift in either language's DTOs.
    let fixtures = try JSONDecoder().decode(
      [String: JSON].self, from: Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1])))
    func decode<Value: Decodable & Sendable>(_ type: Value.Type, _ name: String) throws -> Value {
      try NativeResponse<Value>.decode(responseData(fixtures[name]!))
    }
    let accountPreview = try decode(AccountRemovalReply.self, "account_remove_preview")
    let accountRemoved = try decode(AccountRemovalReply.self, "account_removed")
    let accountRenamed = try decode(HomeReply.self, "account_renamed")
    precondition(!accountPreview.removed && accountRemoved.removed)
    precondition(accountPreview.uses == accountRemoved.uses && !accountPreview.uses.isEmpty)
    precondition(accountRenamed.clients.contains { $0.label == "Renamed" })
    precondition(!accountRemoved.home.clients.contains { $0.label == "Renamed" })
    let accountHistory = try decode(TaskUsageReport.self, "account_history")
    precondition(accountHistory.account_labels?.first?.label == "Personal")
    precondition(accountHistory.attempts.first?.attempt.account_label == "Personal")
    for name in ["account_running_error", "account_duplicate_error"] {
      do {
        _ = try NativeResponse<AccountRemovalReply>.decode(JSONEncoder().encode(fixtures[name]!))
        preconditionFailure("Account operation failure was accepted")
      } catch let failure as NativeFailure {
        precondition(!failure.invalidResponse && !failure.message.isEmpty)
      }
    }
    let accountCrew = try decode(ExecutionSnapshot.self, "account_cleared_crew")
    let emptyBindings = accountCrew.config.roles.compactMap(RoleBinding.init)
    precondition(emptyBindings.count == accountCrew.config.roles.count)
    for field in ["removed", "uses", "home"] {
      try rejects(AccountRemovalReply.self, changing(fixtures["account_remove_preview"]!, field, to: nil))
    }
    for use in accountPreview.uses {
      let encoded = try JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(use))
      try rejects(AccountUse.self, changing(encoded, "kind", to: .string("unknown")))
      try rejects(AccountUse.self, changing(encoded, "model", to: nil))
    }
    let usageViews = try decode([TaskViewReply].self, "usage_views")
    precondition(usageViews.first!.report!.rows.isEmpty)
    let report = usageViews.last!.report!
    precondition(report.attempts.count == 5 && report.tokens.count == 3)
    let primary = report.tokens.first { $0.provider == "primary" }!
    precondition(primary.tokens.input_tokens == 200 && primary.tokens.output_tokens == 20)
    precondition(primary.tokens.incomplete)
    let missing = report.tokens.first { $0.provider == "missing" }!
    precondition(missing.tokens.input_tokens == nil && missing.tokens.output_tokens == nil && missing.tokens.incomplete)
    precondition(report.rows.first { $0.id.assigned.provider == "missing" }!.id.billing == .api)
    precondition(report.rows.count == 4)
    let row = report.rows.first { $0.id.assigned.provider == "primary" && $0.id.role == "implementation" }!
    precondition(row.calls == 3 && !row.callsIncomplete && row.input == 200 && row.output == 20 && !row.incomplete)
    precondition(row.id.reportedModel == "actual-model" && row.id.assigned.model == "actual-model")
    precondition(row.id.billing == .subscription && row.id.effort == .modelDefined)
    precondition(row.meters.count == 2 && row.meters[0].cached_input_tokens == 10)
    precondition(row.meters[0].cache_creation_input_tokens == 3 && row.meters[0].reasoning_output_tokens == 2)
    precondition(row.meters[0].cost?.basis == .reported && row.meters[1].cost?.basis == .estimated)
    precondition(row.meters[0].cost?.label == "USD 0.000123 · reported" && row.meters[1].cost?.currency == "KRW")
    let missingRow = report.rows.first { $0.id.role == "review" }!
    precondition(missingRow.calls == nil && missingRow.callsIncomplete && missingRow.input == nil && missingRow.output == nil)
    precondition(missingRow.incomplete && missingRow.id.reportedModel == nil && missingRow.meters.isEmpty)
    let partial = report.rows.first { $0.id.assigned.provider == "fallback" }!
    precondition(partial.calls == nil && partial.callsIncomplete && partial.input == 20 && partial.output == nil && partial.incomplete)
    precondition(partial.meters[0].cost == nil && !partial.meters[0].is_final)
    precondition(report.attempts[0].attempt.outcome == .failed && report.attempts[4].attempt.outcome == .cancelled)
    precondition(report.summary.contains("Not reported") && report.summary.contains("incomplete"))
    let noCall = report.rows.first { $0.id.assigned.provider == "missing" }!
    precondition(noCall.calls == 0 && !noCall.callsIncomplete && noCall.input == nil)
    let reportJSON = fixtures["usage_views"]!.items.last!["report"]
    let attemptJSON = reportJSON["attempts"].items
    let conversationAssignment = changing(attemptJSON[0]["attempt"]["assignment"], "team", to: .object(["function": .string("__lead_conversation")]))
    let conversationAttempt = changing(attemptJSON[0], "attempt", to: changing(attemptJSON[0]["attempt"], "assignment", to: conversationAssignment))
    let conversationReport = try NativeResponse<TaskUsageReport>.decode(responseData(changing(reportJSON, "attempts", to: .array([attemptJSON[0], conversationAttempt]))))
    precondition(conversationReport.rows.count == 2)
    precondition(conversationReport.rows[1].roleLabel == "Lead conversation")
    precondition(conversationReport.rows[0].calls == conversationReport.rows[1].calls)
    let speedSelection = changing(attemptJSON[0]["attempt"]["assignment"]["selection"], "preferences",
      to: fixtureJSON(#"{"speed":"fast"}"#))
    let speedAssignment = changing(attemptJSON[0]["attempt"]["assignment"], "selection", to: speedSelection)
    let speedAttempt = changing(attemptJSON[0], "attempt", to:
      changing(attemptJSON[0]["attempt"], "assignment", to: speedAssignment))
    let speedObserved = changing(speedAttempt, "speed_observations", to: fixtureJSON(#"[{"source_id":"fallback","model":"actual-model","applied":"standard","reason":"credits exhausted","billing":null,"estimated_cost":null}]"#))
    let speedReport = fixtureDecode(TaskUsageReport.self, changing(reportJSON, "attempts", to: .array([speedObserved])))
    precondition(speedReport.rows[0].id.speed == .fast)
    precondition(speedReport.rows[0].speedObservations[0].applied == .standard)
    precondition(speedReport.rows[0].speedObservations[0].reason == "credits exhausted")
    precondition(speedReport.rows[0].speedObservations[0].estimated_cost == nil)
    precondition(row.id.speed == .standard && row.speedObservations.isEmpty)
    // Same-reading observations merge across a row's attempts; a reason or a confirmed Fast cost keeps its own line.
    func observed(_ id: Int64, _ observations: String) -> JSON {
      changing(changing(speedAttempt, "attempt", to: changing(speedAttempt["attempt"], "id", to: .integer(id))),
        "speed_observations", to: fixtureJSON(observations))
    }
    let standard = #"{"source_id":"s","model":"actual-model","applied":"standard","reason":null,"billing":null,"estimated_cost":null}"#
    let unreported = #"{"source_id":"u","model":null,"applied":"standard","reason":null,"billing":null,"estimated_cost":null}"#
    let fast = #"{"source_id":"f","model":"actual-model","applied":"fast","reason":null,"billing":"claude_usage_credits","estimated_cost":{"currency":"USD","micros":120000,"basis":"Estimated"}}"#
    let mergedReport = fixtureDecode(TaskUsageReport.self, changing(reportJSON, "attempts", to: .array([
      observed(1, "[\(standard),\(standard),\(fast)]"),
      observed(2, #"[\#(unreported),\#(fast),{"source_id":"r","model":null,"applied":"standard","reason":"credits exhausted","billing":null,"estimated_cost":null}]"#),
    ])))
    precondition(mergedReport.rows.count == 1 && mergedReport.rows[0].speedObservations.count == 6)
    let lines = mergedReport.rows[0].speedLines
    precondition(lines.map(\.requests) == [3, 1, 1, 1])
    precondition(lines.map(\.observation.applied) == [.standard, .fast, .fast, .standard])
    precondition(lines[1].observation.estimated_cost?.micros == 120000 && lines[3].observation.reason == "credits exhausted")
    try rejects(TaskUsageReport.AttemptUsage.self, changing(attemptJSON[0], "submitted_turns", to: nil))
    // Recorded inputs and repairs add up per row; attempts without records keep the row unmeasured.
    precondition(row.sentBytes == 30 && row.sentTurns == 3 && row.repairs == 1)
    precondition(missingRow.sentBytes == nil && missingRow.repairs == 0)
    precondition(report.calls == .init(lead: 2, worker: 1, repairs: 1, resumed: 1, incomplete: true))
    precondition(report.calls?.total == 3)
    // Reports made before calls were counted still decode.
    precondition(fixtureDecode(TaskUsageReport.self, changing(reportJSON, "calls", to: nil)).calls == nil)
    let measured = changing(attemptJSON[0], "inputs", to: fixtureJSON(#"[{"turn":1,"shape":"full","total_bytes":1200,"pieces":{"rules":700,"execution":40},"resumed":false,"lead":true,"purpose":"work","decision_repair":false},{"turn":2,"shape":"continuation","total_bytes":300,"pieces":{"rules":100},"resumed":false,"lead":true,"purpose":null,"decision_repair":false}]"#))
    let measuredReport = fixtureDecode(TaskUsageReport.self, changing(reportJSON, "attempts", to: .array([measured, attemptJSON[1]])))
    precondition(measuredReport.rows[0].sentBytes == 1510 && measuredReport.rows[0].sentTurns == 3)
    precondition(measuredReport.rows[0].id.role == "implementation" && measuredReport.attempts[0].inputs?[1].purpose == nil)
    let mixed = fixtureDecode(TaskUsageReport.self, changing(reportJSON, "attempts", to: .array([
      attemptJSON[0], changing(attemptJSON[1], "submitted_turns", to: .null)
    ])))
    precondition(mixed.rows[0].calls == 2 && mixed.rows[0].callsLabel == "2 + unreported")
    // A different reported model has usage evidence, but no observed internal
    // call count. Do not attribute the parent's outer requests to that model.
    let assigned = changing(attemptJSON[0]["attempt"]["assignment"], "model", to:
      changing(attemptJSON[0]["attempt"]["assignment"]["model"], "model", to: .string("parent-model")))
    let auxiliary = changing(attemptJSON[0], "attempt", to:
      changing(attemptJSON[0]["attempt"], "assignment", to: assigned))
    let auxiliaryReport = fixtureDecode(TaskUsageReport.self,
      changing(reportJSON, "attempts", to: .array([auxiliary])))
    precondition(auxiliaryReport.rows[0].calls == nil && auxiliaryReport.rows[0].input == 150)
    var overflow = row
    overflow.addCalls(UInt64.max)
    overflow.addCalls(1)
    precondition(overflow.calls == nil && overflow.callsIncomplete)

    precondition(usageViews[1].report!.rows[0].incomplete) // Still executing, even with a final meter.
    precondition(!usageViews[2].report!.rows[0].incomplete) // Failed, but the meter and stop are final.
    for key in ["input_tokens", "output_tokens", "incomplete"] {
      try rejects(TaskUsageReport.Tokens.self, changing(fixtureJSON(#"{"input_tokens":null,"output_tokens":null,"incomplete":true}"#), key, to: nil))
    }
    let chapter = try decode(AttemptChapter.self, "chapter")
    precondition(chapter.attempt_id == 42 && chapter.role_symbol == .eye && chapter.end_reason == .completed)
    precondition(chapter.planned_work?.responsibility.requires_review == true && chapter.handoff?.to == "implementation")
    precondition(chapter.handoff?.note_refs == [7, 8])
    let sharedNotes = try decode([SharedWorkNote].self, "shared_notes")
    precondition(sharedNotes.map(\.id) == [7, 8, 9])
    precondition(sharedNotes[0].attempt_id == 42 && sharedNotes[0].role == "review")
    precondition(sharedNotes[0].note.kind == .fact && sharedNotes[0].note.references == ["api.py:1"])
    precondition(sharedNotes[1].note.kind == .question && sharedNotes[1].note.target == "implementation")
    precondition(sharedNotes[2].note.kind == .concern)
    let oldHandoff = try JSONDecoder().decode(RoleHandoff.self, from: Data(#"{"from":"review","to":"implementation","reason":"Inspect"}"#.utf8))
    precondition(oldHandoff.note_refs == nil)
    let payloads = try decode([TimelinePayload].self, "payloads")
    precondition(payloads.count == 4)
    guard case .transition(.checksFailedReturn, _, let handoff, _) = payloads[1], handoff?.from == "review",
      case .messageDelivery(let ids) = payloads[2], ids == [7], case .tool(let activity) = payloads[3],
      activity.metadata.kind == .read && activity.metadata.targets[0].additions == nil
    else { preconditionFailure("Structured timeline contract changed") }
    let receipt = try decode(MessageDelivery.self, "receipt")
    precondition(receipt.state == .delivered && receipt.attempt_id == 42)
    precondition(receipt.text == "Pending instruction" && !receipt.editable && !receipt.deleted)
    let pendingReceipt = try decode(MessageDelivery.self, "pending_receipt")
    precondition(pendingReceipt.editable && pendingReceipt.text == "Edited instruction" && !pendingReceipt.deleted)
    let deletedReceipt = try decode(MessageDelivery.self, "deleted_receipt")
    precondition(deletedReceipt.deleted && !deletedReceipt.editable && deletedReceipt.text == "")
    let usage = try decode([ProviderUsage].self, "usage")
    precondition(usage[0].plan == nil && usage[0].observedMS == 100)
    // Even historical execution values never become crew overrides on rebinding.
    let members = try JSONDecoder().decode([ExecutionSnapshot.Configuration.Member].self, from: Data(#"""
      [{"id":"impl","definition":{"id":3,"revision":2},"name":"Implementation","instructions":"",
        "conversation":null,"kind":null,"symbol":"code","required":false,"effort_requires_selection":false,
        "execution":{"model":{"mode":"fixed","value":{"provider":"openai","account":"a","product":"codex","model":"gpt-6-mini"}},
        "effort":{"mode":"fixed","value":{"kind":"level","value":"high"}},"speed":"fast"}},
       {"id":"old","definition":null,"name":"Old","instructions":"","conversation":null,"kind":null,
        "symbol":"sparkles","required":true,"effort_requires_selection":false}]
      """#.utf8))
    let binding = RoleBinding(members[0])!
    precondition(binding.role == RoleReference(id: 3, revision: 2) && !binding.required)
    let bindingJSON = try JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(binding))
    precondition(bindingJSON["model"] == .null && bindingJSON["effort"] == .null && bindingJSON["speed"] == .null)
    precondition(RoleBinding(members[1]) == nil)
    let unknownUsage = try JSONDecoder().decode(ProviderUsage.self, from: Data(#"{"provider":"anthropic","account":"Max","plan":null,"windows":[]}"#.utf8))
    precondition(unknownUsage.plan == nil && unknownUsage.observedMS == nil)
    let knownUsage = try JSONDecoder().decode(ProviderUsage.self, from: Data(#"{"provider":"anthropic","account":"fixture","plan":"pro","windows":[]}"#.utf8))
    precondition(knownUsage.plan == "pro")
    precondition(usage[0].windows.count == 1 && usage[0].windows[0].duration_minutes == 10080 && usage[0].windows[0].resets_ms == nil)
    let requested = try decode(TimelinePayload.self, "task_requested_payload")
    precondition(requested == .taskRequested)
    let resumed = try decode(TimelinePayload.self, "task_resumed_payload")
    precondition(resumed == .taskResumed)
    try rejects(TimelinePayload.self, fixtureJSON(#"{"kind":"invented"}"#))
    let changes = try decode(CurrentFolderChangesReply.self, "changes")
    precondition(changes.baseline != nil && !changes.changes.isEmpty)
    try rejects(CurrentFolderChangesReply.self, changing(fixtures["changes"]!, "baseline", to: nil))
    let diff = try decode(WorkspaceChanges.self, "diff")
    precondition(diff.location.mode == .current && diff.files[0].additions == 1)
    precondition(diff.files[0].patch != nil && !diff.files[0].patch_omitted)
    precondition(diff.files[0].last_attempt_id == nil && diff.files[0].last_role == nil)
    precondition(diff.files[0].modifying_attempt_ids.isEmpty)
    let tree = try decode(WorkspaceTree.self, "workspace_tree")
    let listed = tree.entries.first { $0.display_path == "baseline-fixture" }
    precondition(!tree.truncated && listed?.kind == .file)
    try rejects(WorkspaceTree.self, changing(fixtures["workspace_tree"]!, "truncated", to: nil))
    let read = try decode(WorkspaceFileContent.self, "workspace_file")
    precondition(read.path == listed?.path && read.text == "changed after creation" && !read.binary)
    precondition(read.absolute_path.hasSuffix("/baseline-fixture") && read.size == 22)
    let attributed = try decode(WorkspaceChanges.self, "attributed_diff").files[0]
    precondition(attributed.last_attempt_id == 42 && attributed.modifying_attempt_ids == [7, 42])
    precondition(attributed.last_role?.id == "implementation")
    precondition(attributed.last_role?.name == "Implementation" && attributed.last_role?.symbol == .code)
    var oldFile = fixtures["diff"]!["files"].items[0]
    for key in ["last_attempt_id", "last_role", "modifying_attempt_ids"] {
      oldFile = changing(oldFile, key, to: nil)
    }
    let oldChange = fixtureDecode(FileChange.self, oldFile)
    precondition(oldChange.last_attempt_id == nil && oldChange.last_role == nil)
    precondition(oldChange.modifying_attempt_ids.isEmpty)
    let partialRole = changing(fixtures["attributed_diff"]!["files"].items[0], "last_role",
      to: fixtureJSON(#"{"id":"historical","name":null,"symbol":null}"#))
    let historical = fixtureDecode(FileChange.self, partialRole)
    precondition(historical.last_role?.id == "historical" && historical.last_role?.symbol == nil)
    let home = try decode(HomeReply.self, "home")
    precondition(home.chats.isEmpty)
    let prHome = try decode(HomeReply.self, "home_pull_requests")
    let prRow = prHome.tasks.first { !$0.pull_requests.isEmpty }!
    precondition(prRow.pull_requests.map(\.number) == [1, 2])
    precondition(prRow.pull_requests.map(\.state) == [.merged, .open])
    precondition(prRow.pull_requests[0].title == nil && prRow.pull_requests[0].additions == nil)
    precondition(prRow.pull_requests[1].observed_ms == 1893456000001)
    precondition(prRow.pull_requests[1].title == "Follow-up")
    precondition(prRow.pull_requests[1].additions == 12 && prRow.pull_requests[1].deletions == 3)
    let prJSON = fixtures["home_pull_requests"]!["tasks"].items.first { !$0["pull_requests"].items.isEmpty }!
    try rejects(TaskRow.self, changing(prJSON, "pull_requests", to: nil))

    try rejects(HomeReply.self, changing(fixtures["home"]!, "chats", to: nil))
    try rejects(HomeReply.self, changing(fixtures["home"]!, "next_before", to: nil))
    let chatHome = try decode(HomeReply.self, "home_chat")
    precondition(!chatHome.chats.isEmpty && chatHome.tasks.allSatisfy { task in !chatHome.chats.contains { $0.id == task.id } })
    let found = try decode(TaskSearchReply.self, "search_tasks")
    precondition(!found.tasks.isEmpty && !found.chats.isEmpty && found.next_before != nil)
    try rejects(TaskSearchReply.self, changing(fixtures["search_tasks"]!, "next_before", to: nil))
    let notificationHome = try decode(HomeReply.self, "notification_settings")
    precondition(notificationHome.notifications == NotificationPreferences(response_needed: .off, completed: .sound, failed: .silent))
    precondition(!notificationHome.notification_tasks.isEmpty)
    for key in ["notifications", "notification_tasks"] {
      try rejects(HomeReply.self, changing(fixtures["home"]!, key, to: nil))
    }
    try rejects(NotificationPreferences.self, fixtureJSON(#"{"response_needed":"sound","completed":"invalid","failed":"silent"}"#))
    try rejects(NotificationPreferences.self, fixtureJSON(#"{"response_needed":"sound","completed":"silent"}"#))
    try rejects(TaskNotificationState.self, fixtureJSON(#"{"id":1,"request":"Missing status"}"#))
    let renamedProject = try decode(HomeReply.self, "project_renamed")
    let hiddenProject = try decode(HomeReply.self, "project_hidden")
    let clearedProject = try decode(HomeReply.self, "project_name_cleared")
    let project = renamedProject.project_preferences.keys.first!
    precondition(renamedProject.project_preferences[project]?.display_name == "계약 프로젝트")
    precondition(renamedProject.project_preferences[project]?.hidden == false)
    precondition(hiddenProject.project_preferences[project]?.display_name == "계약 프로젝트")
    precondition(hiddenProject.project_preferences[project]?.hidden == true)
    precondition(clearedProject.project_preferences[project]?.display_name == nil)
    precondition(clearedProject.project_preferences[project]?.hidden == true)
    precondition(renamedProject.projects == hiddenProject.projects)
    precondition(renamedProject.tasks.map(\.id) == hiddenProject.tasks.map(\.id))
    precondition(renamedProject.response_needed == hiddenProject.response_needed)
    try rejects(HomeReply.self, changing(fixtures["home"]!, "project_preferences", to: nil))
    try rejects(HomeReply.self, changing(fixtures["home"]!, "project_preferences",
      to: .object([project: fixtureJSON(#"{"display_name":null,"hidden":"false"}"#)])))
    let connectedHome = try decode(HomeReply.self, "home_connected")
    precondition(connectedHome.connection?.stage == .connected)
    precondition(connectedHome.connection?.stages == [.findingExecutable, .checkingLogin, .loadingModels, .connected])
    precondition(connectedHome.connection?.error == nil)
    precondition(connectedHome.connection?.compatibility?.status == .testedVersion)
    precondition(connectedHome.connection?.compatibility?.tested_versions == ["0.159.0", "0.159.2"])
    precondition(connectedHome.connection?.compatibility?.unverified == [])
    precondition(connectedHome.clients[0].cli_version == "0.159.2")
    precondition(connectedHome.clients[0].compatibility == connectedHome.connection?.compatibility)
    precondition(connectedHome.connection?.model_catalog?.source == "codex_model_list")
    precondition(connectedHome.connection?.model_catalog?.observed == true)
    precondition(connectedHome.connection?.model_catalog?.missing_model_reason == "cli_version_and_account")
    let excludedHome = try decode(HomeReply.self, "home_model_excluded")
    precondition(excludedHome.connection?.stage == .connected)
    precondition(excludedHome.connection?.model_catalog?.excluded.map(\.reason) == ["invalid_metadata", "hidden_by_cli"])
    precondition(excludedHome.connection?.model_catalog?.excluded.first?.model == "bad-model")
    let compatibleHome = try decode(HomeReply.self, "home_capabilities_verified")
    precondition(compatibleHome.connection?.stage == .connected)
    precondition(compatibleHome.connection?.cli_version == "0.153.4")
    precondition(compatibleHome.connection?.compatibility?.status == .capabilitiesVerified)
    precondition(compatibleHome.clients[0].cli_version == "0.153.4")
    precondition(compatibleHome.clients[0].compatibility == compatibleHome.connection?.compatibility)
    let optionalHome = try decode(HomeReply.self, "home_optional_unverified")
    precondition(optionalHome.connection?.stage == .connected)
    precondition(optionalHome.connection?.error == nil)
    precondition(optionalHome.connection?.compatibility?.status == .testedVersion)
    precondition(optionalHome.connection?.compatibility?.unverified == ["durable hidden threads"])
    precondition(optionalHome.clients[0].compatibility == optionalHome.connection?.compatibility)
    try rejects(CLICompatibility.self,
      changing(fixtures["home_connected"]!["connection"]["compatibility"], "unverified", to: nil))
    let savedClient = try JSONDecoder().decode(ClientConfiguration.self, from:
      JSONEncoder().encode(compatibleHome.clients[0]))
    precondition(savedClient == compatibleHome.clients[0])
    let legacyClient = try JSONDecoder().decode(ClientConfiguration.self, from:
      Data(#"{"provider":"codex","executable":"/path/to/codex","account":"old"}"#.utf8))
    precondition(legacyClient.cli_version == nil && legacyClient.compatibility == nil)
    let versionOnlyClient = try JSONDecoder().decode(ClientConfiguration.self, from:
      Data(#"{"provider":"codex","executable":"/path/to/codex","cli_version":"0.153.4"}"#.utf8))
    precondition(versionOnlyClient.compatibility == nil)
    let incompatibleHome = try decode(HomeReply.self, "home_capability_missing")
    precondition(incompatibleHome.connection?.stage == .failed)
    precondition(incompatibleHome.connection?.cli_version == "0.159.2")
    precondition(incompatibleHome.connection?.compatibility == nil)
    precondition(incompatibleHome.clients == excludedHome.clients)
    precondition(incompatibleHome.connection?.model_catalog?.observed == false)
    precondition(incompatibleHome.connection?.model_catalog?.missing_model_reason == "cli_version_and_account")
    precondition(incompatibleHome.connection?.error?.contains("explicit model selection on thread resume") == true)
    precondition(incompatibleHome.connection?.error?.contains("tested versions: 0.159.0, 0.159.2") == true)
    let legacyConnection = try JSONDecoder().decode(CLIConnectionProgress.self, from:
      JSONEncoder().encode(changing(fixtures["home_connected"]!["connection"], "compatibility", to: nil)))
    precondition(legacyConnection.compatibility == nil)
    let legacyCatalog = try JSONDecoder().decode(CLIConnectionProgress.self, from:
      JSONEncoder().encode(changing(fixtures["home_connected"]!["connection"], "model_catalog", to: nil)))
    precondition(legacyCatalog.model_catalog == nil)

    precondition(fixtures["cli_updates"]!.items.count == 3)
    for item in fixtures["cli_updates"]!.items {
      let detected = try NativeResponse<HomeReply>.decode(responseData(item["detected"]))
      let health = detected.cli_health!.first!
      precondition(health.status == .updateAvailable && health.checked_at > 0)
      let plan = try NativeResponse<CLIUpdatePlan>.decode(responseData(item["plan"]))
      precondition(plan.recovery.executable != nil && plan.blocked_reason == nil)
      precondition(["claude update", "codex update", "agy update"].contains(plan.recovery.command))
      let updating = try NativeResponse<HomeReply>.decode(responseData(item["updating"]))
      precondition(updating.cli_update!.running && updating.cli_update!.stage == .updating)
      precondition(updating.cli_updates_blocked?[plan.recovery.provider] != nil)
      let done = try NativeResponse<HomeReply>.decode(responseData(item["done"]))
      precondition(done.cli_update!.stage == .connected && done.cli_update!.exit_code == 0)
      precondition(done.cli_update!.output.contains("Update complete."))
      precondition(done.connection!.stage == .connected)
      precondition(done.cli_update!.recovery.account == done.connection!.account)
      for field in ["confirmation", "recovery"] { try rejects(CLIUpdatePlan.self, changing(item["plan"], field, to: nil)) }
      try rejects(CLIUpdateProgress.self, changing(item["done"]["cli_update"], "stage", to: .string("unknown")))
    }
    precondition(incompatibleHome.connection?.cli_recovery?.command == "codex update")
    precondition(incompatibleHome.cli_health?.contains { $0.status == .requiredCheckFailed } == true)

    let recommendationsHome = try decode(HomeReply.self, "recommendations_home")
    let recommendations = recommendationsHome.recommendations!
    precondition(recommendations.version == "2026-10-18.1")
    precondition(recommendations.roles.map(\.role) == ["orchestrator", "architecture", "implementation", "verification", "design", "writing", "diagram", "computer_use"])
    let implementation = recommendations.roles.first { $0.role == "implementation" }!
    precondition(implementation.selected == 0)
    precondition(implementation.reason == "Close to the top model at lower cost; fits changes to existing code.")
    precondition(implementation.candidates[0].requested_effort == .level("medium"))
    precondition(implementation.candidates[0].effort == .level("low"))
    precondition(implementation.candidates[0].used_default_effort)
    precondition(implementation.candidates[0].available && implementation.candidates[0].unavailable == nil)
    precondition(implementation.candidates[1].effort == .level("medium"))
    precondition(implementation.candidates[2].unavailable?.code == "cli_model_unavailable")
    precondition(implementation.candidates[2].unavailable?.message.contains("1.2.3") == true)
    let diagram = recommendations.roles.first { $0.role == "diagram" }!.candidates[0]
    precondition(diagram.requested_effort == .level("medium") && diagram.effort == .modelDefined)
    precondition(diagram.model?.model == "gemini-3.8-flash-medium")
    let verification = recommendations.roles.first { $0.role == "verification" }!
    precondition(!verification.candidates.last!.available)
    let computer = recommendations.roles.last!
    precondition(computer.candidates.isEmpty && computer.selected == nil && computer.reason == nil)
    for role in recommendations.roles {
      for candidate in role.candidates { precondition(candidate.speed == .standard) }
    }
    let disconnected = try decode(HomeReply.self, "recommendations_disconnected")
    precondition(disconnected.recommendations!.roles[0].selected == nil)
    precondition(disconnected.recommendations!.roles[0].candidates[0].unavailable?.code == "provider_not_connected")
    let excluded = try decode(HomeReply.self, "recommendations_excluded")
    precondition(excluded.recommendations!.roles[1].candidates[0].unavailable?.code == "account_unavailable")
    let argon = try decode(HomeReply.self, "recommendations_argon").recommendations!.roles[1].candidates[2]
    precondition(argon.model?.model == "gemini-4-argon-high" && argon.effort == .modelDefined)
    let legacyRecommendations = try JSONDecoder().decode(HomeReply.self, from:
      JSONEncoder().encode(changing(fixtures["recommendations_home"]!, "recommendations", to: nil)))
    precondition(legacyRecommendations.recommendations == nil)

    let syncCatalog = try decode(HomeReply.self, "sync_catalog_verified")
    precondition(syncCatalog.connection == nil)
    precondition(syncCatalog.model_catalog?.observed == true)
    precondition(syncCatalog.model_catalog?.excluded.map(\.reason) == ["not_enabled_in_sitta"])
    let legacyHome = try JSONDecoder().decode(HomeReply.self, from:
      JSONEncoder().encode(changing(fixtures["sync_catalog_verified"]!, "model_catalog", to: nil)))
    precondition(legacyHome.model_catalog == nil)
    for (name, reason) in [
      ("sync_catalog_not_permitted", "not_enabled_in_sitta"),
      ("sync_catalog_invalid", "invalid_metadata"),
    ] {
      do {
        _ = try NativeResponse<HomeReply>.decode(JSONEncoder().encode(fixtures[name]!))
        preconditionFailure("Rejected catalog was accepted")
      } catch let failure as NativeFailure {
        precondition(!failure.invalidResponse && !failure.staleQuestion)
        precondition(failure.cliRecovery?.command == "codex update")
        precondition(failure.cliRecovery?.installation_url.hasPrefix("https://") == true)
        precondition(failure.modelCatalog?.source == "codex_model_list")
        precondition(failure.modelCatalog?.observed == true)
        precondition(failure.modelCatalog?.excluded.map(\.reason) == [reason])
        precondition(failure.message == fixtures[name]!["error"].text)
      }
    }

    let failedHome = try decode(HomeReply.self, "home_connection_failed")
    precondition(failedHome.connection?.stage == .failed)
    precondition(failedHome.connection?.failed_stage == .findingExecutable)
    precondition(failedHome.connection?.error != nil)
    let cancelledHome = try decode(HomeReply.self, "home_connection_cancelled")
    precondition(cancelledHome.connection?.stage == .cancelled)
    precondition(cancelledHome.connection?.stages == [.findingExecutable, .checkingLogin, .cancelled])
    precondition(cancelledHome.connection?.failed_stage == nil)
    precondition(cancelledHome.connection?.error == nil)
    precondition(cancelledHome.clients[0].cli_version == "0.159.2")
    precondition(cancelledHome.clients[0].compatibility?.status == .testedVersion)
    precondition(!failedHome.policy.allowsCredits(provider: "codex", account: "unknown"))
    precondition(!failedHome.policy.allowsCredits(provider: "gemini", account: "unknown"))
    let creditHome = try decode(HomeReply.self, "account_credits")
    let accounts = creditHome.policy.account_credits!["codex"]!
    precondition(accounts.count == 2 && accounts.values.filter { $0 }.count == 1)
    for (account, allowed) in accounts {
      precondition(creditHome.policy.allowsCredits(provider: "codex", account: account) == allowed)
      precondition(!creditHome.policy.allowsCredits(provider: "claude", account: account))
    }
    let legacyPolicy = try JSONDecoder().decode(PolicyReply.self,
      from: Data(#"{"revision":"old","models":[],"windows":[]}"#.utf8))
    precondition(!legacyPolicy.allowsCredits(provider: "codex", account: "first"))
    precondition(home.connections?.count == 3)
    precondition(home.connections?.first?.inheritance.count == 6)
    precondition(home.connections!.flatMap(\.inheritance).filter { $0.state == .isolated }.allSatisfy { $0.reason != nil })
    let view = try decode(TaskViewReply.self, "view")
    precondition(view.timeline.task.initial_delivery?.state == .delivered)
    precondition(view.timeline.task.initial_delivery?.delivered_ms != nil)
    let state = try decode(StateReply.self, "state")
    let action = try decode(ActionReply.self, "action")
    let created = try decode(CreatedTaskReply.self, "created")
    let trash = try decode(TrashReply.self, "trash")
    _ = try decode(TimelinePage.self, "history")
    _ = try decode(StorageStatus.self, "storage")
    _ = try decode(ConnectionReply.self, "connection")
    _ = try decode(ShutdownReply.self, "shutdown")
    _ = try decode(ShutdownStatus.self, "shutdown_status")
    _ = try decode(DetachReply.self, "detach")
    let info = try decode(ProjectInfoReply.self, "project_info")
    precondition(info.git == nil)
    try rejects(ProjectInfoReply.self, .object([:]))
    try rejects(CreatedTaskReply.self, changing(fixtures["created"]!, "run_error", to: nil))
    let stream = try decode(TimelineStream.self, "stream")
    precondition(stream.status == .complete && stream.started_ms == 100 && stream.ended_ms == 200)
    precondition(!home.tasks.isEmpty && !home.teams.isEmpty && state.control.pending != nil)
    precondition(action.control.running && created.task_id > 0 && !trash.tasks.isEmpty)
    let crews = try decode(CrewsReply.self, "crews")
    let capability = crews.models.first!
    precondition(capability.unavailable_efforts.isEmpty)
    precondition(capability.effort.supports(.level("ultra")))
    precondition(capability.effort.supports(.level("high")))
    precondition(Set(crews.crews.map(\.id)).count == crews.crews.count)
    precondition(crews.crews.contains { $0.id == .role(1) })
    precondition(crews.crews.contains { $0.id == .team(1) })
    precondition(crews.default_team == home.default_team)
    try rejects(CrewsReply.self, changing(fixtures["crews"]!, "default_team", to: nil))
    precondition(crews.crews.allSatisfy { !$0.name.isEmpty })
    try rejects(Crew.self, fixtureJSON(#"{"kind":"unknown","value":{}}"#))
    for crew in crews.crews {
      let request = try requestJSON(NativeRequests.CreateCrewTask(project: "/tmp", base: "", crew: crew.selection, request: "Inspect"))
      switch crew {
      case .role(let role):
        precondition(request["crew"]["kind"].text == "role" && request["crew"]["role"]["id"].int == role.id)
      case .team(let team):
        precondition(request["crew"]["kind"].text == "team" && request["crew"]["team"]["id"].int == team.id)
      }
    }
    let roles = try decode(RolesReply.self, "roles")
    let teams = try decode([ExecutionSnapshot].self, "teams")
    let createdRole = try decode(RoleRevision.self, "created_role")
    let updatedRole = try decode(RoleRevision.self, "updated_role")
    let createdTeam = try decode(ExecutionSnapshot.self, "created_role_team")
    let inheritedTeam = try decode(ExecutionSnapshot.self, "inherited_role_team")
    let updatedTeam = try decode(ExecutionSnapshot.self, "updated_team")
    let afterDeletion = try decode(CrewsReply.self, "deleted_role")
    let deletedTeam = try decode(ExecutionSnapshot.self, "deleted_team_target")
    let afterTeamDeletion = try decode(CrewsReply.self, "deleted_team")
    precondition(afterTeamDeletion.default_team == home.default_team)
    precondition(afterTeamDeletion.crews.contains { $0.id == .team(home.default_team.id) })
    precondition(!afterTeamDeletion.crews.contains { $0.id == .team(deletedTeam.id) })
    precondition(afterTeamDeletion.crews.filter { if case .role = $0 { true } else { false } }.count == roles.roles.count)
    precondition(afterDeletion.default_team == home.default_team)
    precondition(updatedTeam.config.instructions == inheritedTeam.config.instructions)
    precondition(updatedTeam.config.roles[0].definition == updatedRole.reference)
    precondition(!afterDeletion.crews.contains { $0.name == "Removed role" })
    precondition(home.policy.windows.first { $0.window == "300m" }?.duration_minutes == 300)
    precondition(home.policy.windows.first { $0.window == "10080m" }?.duration_minutes == 10080)
    let cleanup = try decode(ApprovalPrompt.self, "cleanup_prompt")
    precondition(cleanup.cleanupDescription.contains("print("))
    precondition(cleanup.cleanupDescription.contains("Directory:"))
    precondition(!cleanup.cleanupDescription.contains("unknown"))
    let unknownTargets = fixtureJSON(#"{"targets":[{"command":null,"working_directory":null,"truncated":false}],"targets_omitted":false}"#)
    precondition(ApprovalPrompt.cleanupDescription(unknownTargets) == "Command: unknown\nDirectory: unknown")
    let clippedTargets = fixtureJSON(#"{"targets":[{"command":"python…","working_directory":"/tmp","truncated":true}],"targets_omitted":true}"#)
    precondition(ApprovalPrompt.cleanupDescription(clippedTargets).contains("Truncated"))
    precondition(ApprovalPrompt.cleanupDescription(clippedTargets).contains("More commands"))
    let targetLinks = fixtureJSON(#"{"targets":[{"tool_id":7},{"command_id":9},{"command":null}]}"#)
    precondition(ApprovalPrompt.cleanupReferences(targetLinks) == [
      TimelineReference(kind: .tool, id: 7), TimelineReference(kind: .command, id: 9)])
    precondition(ApprovalPrompt.cleanupDescription(.null) == "Command: unknown\nDirectory: unknown")
    let question = try decode(ControlSnapshot.self, "question_control")
    precondition(question.question == "다음에 무엇을 할까요?")
    precondition(question.question_options == [])
    let choices = try decode(ControlSnapshot.self, "options_control")
    precondition(choices.question == question.question)
    precondition(choices.question_options == [
      QuestionOption(label: "Inspect", description: "Review the result.", recommended: true),
      QuestionOption(label: "Revise", description: "Update the result.", recommended: false)])
    let oldQuestion = try NativeResponse<ControlSnapshot>.decode(responseData(
      changing(fixtures["options_control"]!, "question_options", to: nil)))
    precondition(oldQuestion.question == question.question && oldQuestion.question_options == nil)
    let noRecommendation = changing(fixtures["options_control"]!["question_options"].items[0], "recommended", to: .bool(false))
    let neutral = try NativeResponse<ControlSnapshot>.decode(responseData(changing(
      fixtures["options_control"]!, "question_options", to: .array([
        noRecommendation, fixtures["options_control"]!["question_options"].items[1]]))))
    precondition(neutral.question_options!.allSatisfy { !$0.recommended })
    for key in ["label", "description", "recommended"] {
      let invalid = changing(fixtures["options_control"]!["question_options"].items[0], key, to: nil)
      try rejects(ControlSnapshot.self, changing(fixtures["options_control"]!, "question_options", to: .array([invalid])))
    }
    try rejects(ControlSnapshot.self, changing(fixtures["options_control"]!, "question_options", to: .string("Inspect")))
    let limit = try decode(ControlSnapshot.self, "limit_control")
    precondition(limit.limit_question!.resets_ms > 0 && limit.question == nil)
    precondition(limit.question_options == [])
    precondition(!roles.models.isEmpty && roles.roles.contains { $0.id == updatedRole.id })
    precondition(teams.contains { $0.id == createdTeam.id })
    precondition(updatedRole.reference.revision > createdRole.reference.revision)
    let screenRole = try decode(RoleRevision.self, "computer_use_role")
    precondition(screenRole.definition.symbol == .cursor)
    precondition(screenRole.definition.requires_computer_use == true)
    precondition(screenRole.tool_unavailability?.contains("Computer Use") == true)
    let marker = try decode(TimelinePayload.self, "model_change_payload")
    precondition(marker == .taskModelChanged)
    let roundTrip = try JSONDecoder().decode(TimelinePayload.self, from: JSONEncoder().encode(marker))
    precondition(roundTrip == marker)
    let roleSymbols = try decode([RoleSymbol].self, "role_symbols")
    precondition(Set(roleSymbols) == Set(RoleSymbol.allCases))
    precondition(updatedRole.definition.symbol == .eye)
    precondition(createdTeam.config.roles[0].symbol == .eye)
    precondition(createdTeam.config.roles[0].execution == nil)
    precondition(inheritedTeam.config.roles[0].definition == updatedRole.reference)
    precondition(updatedRole.definition.effort == .level("low"))
    let conversationRole = try decode(RoleRevision.self, "conversation_role")
    let restoredConversationRole = try decode(RoleRevision.self, "conversation_restored_role")
    precondition(conversationRole.definition.conversation?.effort == .level("low"))
    precondition(restoredConversationRole.definition.conversation == nil)
    let recommendationApplied = try decode(RolesReply.self, "recommendation_applied")
    let recommendationRestored = try decode(RoleRevision.self, "recommendation_restored")
    precondition(recommendationApplied.roles.count == 1)
    precondition(recommendationApplied.roles[0].reference.id == recommendationRestored.id)
    precondition(recommendationApplied.roles[0].definition.speed == recommendationRestored.definition.speed)
    precondition(recommendationApplied.roles[0].definition.conversation == recommendationRestored.definition.conversation)
    let recommendationHome = try decode(HomeReply.self, "recommendation_home")
    precondition(recommendationHome.recommendations?.roles.filter { !$0.candidates.isEmpty }.count == 7)
    let taskExecution = try decode(ExecutionSnapshot.self, "task_execution")
    precondition(taskExecution.config.effort(for: taskExecution.config.roles[0]) == .level("high"))
    var blockedConfig = fixtures["task_execution"]!["config"]
    let blockedMember = changing(blockedConfig["roles"].items[0], "effort_requires_selection", to: .bool(true))
    blockedConfig = changing(blockedConfig, "roles", to: .array([blockedMember]))
    let blockedTeam = try NativeResponse<ExecutionSnapshot>.decode(responseData(changing(fixtures["task_execution"]!, "config", to: blockedConfig)))
    precondition(blockedTeam.config.effort(for: blockedTeam.config.roles[0]) == nil)
    let runtimeConfig = changing(fixtures["task_execution"]!["config"], "runtime_models", to: .object([
      taskExecution.config.roles[0].id: fixtureJSON(#"{"model":{"mode":"sitta"},"effort":{"mode":"fixed","value":{"kind":"level","value":"low"}}}"#)
    ]))
    let runtimeTeam = try NativeResponse<ExecutionSnapshot>.decode(responseData(changing(fixtures["task_execution"]!, "config", to: runtimeConfig)))
    precondition(runtimeTeam.config.effort(for: runtimeTeam.config.roles[0]) == .level("low"))
    precondition(limit.limit_question!.effort == .level("high"))
    precondition(limit.limit_question!.can_continue && limit.limit_question!.window != nil)
    precondition(state.control.task_plan!.plan.responsibilities.count > 0)
    precondition(state.control.task_plan!.evidence[0].assessment.evidence.count > 0)
    let nativePlan = try decode(NativePlan.self, "native_plan")
    precondition(nativePlan.steps[0].status == .inProgress && nativePlan.attempt_id == 42)
    let badStep = changing(fixtures["native_plan"]!["steps"].items[0], "status", to: .string("unknown"))
    try rejects(NativePlan.self, changing(fixtures["native_plan"]!, "steps", to: .array([badStep])))
    precondition(roles.models[0].effort.supports(.level("low")))
    precondition(!roles.models[0].effort.supports(.modelDefined))
    let definedSupport = try JSONDecoder().decode(EffortSupport.self, from: Data(#"{"kind":"model_defined"}"#.utf8))
    precondition(definedSupport.choices == [.modelDefined])
    let legacyEffort = try JSONDecoder().decode(Effort.self, from: Data(#""high""#.utf8))
    precondition(legacyEffort == .level("high"))
    try rejects(RoleRevision.self, changing(fixtures["created_role"]!, "reference", to: nil))
    try rejects(ControlSnapshot.self, changing(fixtures["limit_control"]!, "limit_question", to: .object([:])))
    let id = view.timeline.task.id
    let snapshot = state.control
    precondition(snapshot.next_instruction == nil)
    let suggested = try JSONDecoder().decode(ControlSnapshot.self, from: JSONEncoder().encode(
      changing(fixtures["limit_control"]!, "next_instruction", to: .string("다음 변경을 검토해 줘"))))
    precondition(suggested.next_instruction == "다음 변경을 검토해 줘")
    try rejects(ControlSnapshot.self, changing(fixtures["limit_control"]!, "next_instruction", to: nil))
    let prompt = snapshot.pending!
    let requests: [JSON] = try [
      requestJSON(NativeRequests.Action(task_id: id, action: .message(
        session: choices.session, id: "option-reply", text: choices.question_options![0].label,
        reply: choices.workflow_revision))),
      requestJSON(NativeRequests.Open(directory: "/tmp/fixture")),
      requestJSON(NativeRequests.Home()), requestJSON(NativeRequests.Storage()),
      requestJSON(NativeRequests.RenameProject(project: project, name: "계약 프로젝트")),
      requestJSON(NativeRequests.RenameProject(project: project, name: "")),
      requestJSON(NativeRequests.RenameProject(project: project, name: nil)),
      requestJSON(NativeRequests.SetNotifications(notifications: notificationHome.notifications)),
      requestJSON(NativeRequests.SetProjectHidden(project: project, hidden: true)),
      requestJSON(NativeRequests.SetProjectHidden(project: project, hidden: false)),
      requestJSON(NativeRequests.OpenTask(task_id: id)),
      requestJSON(NativeRequests.PrepareTask(task_id: id)),
      requestJSON(
        NativeRequests.Poll(task_id: id, session: snapshot.session, cursor: view.timeline.cursor)),
      requestJSON(NativeRequests.State(task_id: id, session: snapshot.session)),
      requestJSON(NativeRequests.History(task_id: id, session: snapshot.session, before: 100)),
      requestJSON(
        NativeRequests.Action(
          task_id: id,
          action: .run(
            session: snapshot.session, revision: snapshot.revision,
            workflow: snapshot.workflow_revision))),
      requestJSON(
        NativeRequests.Action(
          task_id: id,
          action: .respond(
            session: snapshot.session, revision: snapshot.revision, request: prompt.id,
            accept: false))),
      requestJSON(
        NativeRequests.Action(
          task_id: id, action: .respondElicitation(session: snapshot.session,
            revision: snapshot.revision, request: prompt.id, decision: .accept,
            content: .object(["choice": .string("verify")])))),
      requestJSON(
        NativeRequests.Action(
          task_id: id, action: .respondElicitation(session: snapshot.session,
            revision: snapshot.revision, request: prompt.id, decision: .cancel, content: nil))),
      requestJSON(
        NativeRequests.Action(
          task_id: id, action: .cancel(session: snapshot.session, revision: snapshot.revision))),
      requestJSON(
        NativeRequests.Action(
          task_id: id,
          action: .recover(
            session: snapshot.session, revision: snapshot.revision,
            workflow: snapshot.workflow_revision, owner: owner))),
      requestJSON(
        NativeRequests.Action(
          task_id: id,
          action: .message(
            session: snapshot.session, id: "message", text: "한국어 message", reply: nil))),
      requestJSON(NativeRequests.PollTaskCreation(operation_id: "creation-1")),
      requestJSON(NativeRequests.CancelTaskCreation(operation_id: "creation-1")),
      requestJSON(NativeRequests.ContinueWithoutWorktree(operation_id: "creation-1")),
      requestJSON(
        NativeRequests.Connect(
          client: .init(provider: "codex", executable: "/tmp/peer"), workspace: "/tmp",
          max_percent: 90)),
      requestJSON(
        NativeRequests.Connect(
          client: .init(provider: "codex", executable: "/tmp/peer"), workspace: nil,
          max_percent: 90)),
      requestJSON(NativeRequests.SetLimits(provider: "codex", limits: ["five_hour": 80])),
      requestJSON(NativeRequests.SetLimits(provider: "codex", limits: ["five_hour": 100])),
      requestJSON(NativeRequests.CreateCrewTask(project: nil, base: "", crew: .team(home.default_team), request: "Chat")),
      requestJSON(NativeRequests.Action(task_id: id, action: .editPendingMessage(session: snapshot.session, id: 7, expectedText: "Original", text: "Edited"))),
      requestJSON(NativeRequests.Action(task_id: id, action: .deletePendingMessage(session: snapshot.session, id: 7, expectedText: "Edited"))),
      requestJSON(NativeRequests.SetAccountCredits(provider: "claude", account: "first", allowed: true)),
      requestJSON(NativeRequests.ProjectInfo(project: "/tmp")),
      requestJSON(NativeRequests.CopyTeam(source: home.default_team, name: "Copy")),
      requestJSON(NativeRequests.DefaultTeam(id: home.default_team.id)),
      requestJSON(NativeRequests.Trash()), requestJSON(NativeRequests.TrashTask(task_id: id)),
      requestJSON(NativeRequests.RestoreTask(task_id: id)),
      requestJSON(
        NativeRequests.Reference(
          task_id: id, session: snapshot.session, reference: .init(kind: .message, id: 1))),
      requestJSON(NativeRequests.Diff(task_id: id, session: snapshot.session)),
      requestJSON(NativeRequests.Crews()),
      requestJSON(NativeRequests.CreateCrewTask(project: "/tmp", base: "", crew: .role(updatedRole.reference), request: "Inspect")),
      requestJSON(NativeRequests.CreateCrewTask(project: "/tmp", base: "refs/heads/main", crew: .team(inheritedTeam.reference), request: "Inspect")),
      requestJSON(NativeRequests.CreateCrewTask(project: "/tmp", base: "", crew: .adHoc(roles: [updatedRole.reference]), request: "Inspect")),
      requestJSON(NativeRequests.Roles()), requestJSON(NativeRequests.Teams()),
      requestJSON(NativeRequests.CreateRole(definition: updatedRole.definition)),
      requestJSON(NativeRequests.UpdateRole(expected: updatedRole.reference, definition: updatedRole.definition)),
      requestJSON(NativeRequests.DeleteRole(expected: updatedRole.reference)),
      requestJSON(NativeRequests.DeleteTeam(expected: deletedTeam.reference)),
      requestJSON(NativeRequests.DeleteTeam(expected: deletedTeam.reference, replacement_default: home.default_team.id)),
      requestJSON(NativeRequests.UpdateRoleTeam(expected: updatedTeam.reference, bindings: [.init(role: updatedRole.reference)])),
      requestJSON(NativeRequests.CreateRoleTeam(name: "Role team", bindings: [.init(role: updatedRole.reference)])),
      requestJSON(NativeRequests.ApplyRoleRecommendations(roles: [updatedRole.id])),
      requestJSON(NativeRequests.UpdateRole(expected: recommendationApplied.roles[0].reference, definition: recommendationRestored.definition)),
      requestJSON(NativeRequests.TaskExecution(task_id: id, session: snapshot.session)),
      requestJSON(NativeRequests.Action(task_id: id, action: .answerLimit(session: limit.session, revision: limit.revision, workflow: limit.workflow_revision, choice: .wait))),
      requestJSON(NativeRequests.Action(task_id: id, action: .answerLimit(session: limit.session, revision: limit.revision, workflow: limit.workflow_revision, choice: .continueTo100))),
      requestJSON(NativeRequests.Action(task_id: id, action: .answerLimit(session: limit.session, revision: limit.revision, workflow: limit.workflow_revision, choice: .stop))),
      requestJSON(NativeRequests.Action(task_id: id, action: .answerLimit(session: limit.session, revision: limit.revision, workflow: limit.workflow_revision, choice: .switchModel(updatedRole.definition.model!, effort: .level("low"))))),
      requestJSON(NativeRequests.CurrentFolderChanges(task_id: id, session: snapshot.session)),
      requestJSON(NativeRequests.BeginConnection(provider: "codex", max_percent: 90)),
      requestJSON(NativeRequests.BeginConnection(provider: "claude", executable: "/tmp/claude", max_percent: 85)),
      requestJSON(NativeRequests.ConnectionStatus()),
      requestJSON(NativeRequests.BeginAccountLogin(provider: "codex", label: "회사")),
      requestJSON(NativeRequests.BeginAccountLogin(provider: "claude", label: "개인", executable: "/tmp/claude", profile: "/tmp/account")),
      requestJSON(NativeRequests.RenameAccount(provider: "codex", account: "fixture", label: "Renamed")),
      requestJSON(NativeRequests.RemoveAccount(provider: "codex", account: "fixture")),
      requestJSON(NativeRequests.RemoveAccount(provider: "codex", account: "fixture", confirmed_uses: accountPreview.uses)),
      requestJSON(NativeRequests.RemoveAccount(provider: "claude", profile: "/tmp/account", confirmed_uses: [])),
      requestJSON(NativeRequests.CheckCLIVersions()),
      requestJSON(NativeRequests.PrepareCLIUpdate(provider: "codex", account: "fixture")),
      requestJSON(NativeRequests.ConfirmCLIUpdate(confirmation: "reviewed-command")),
      requestJSON(NativeRequests.CancelCLIUpdate()),
      requestJSON(NativeRequests.CancelConnection()),
      requestJSON(NativeRequests.BeginConnection(provider: "codex", account: "second", max_percent: 90)),
      requestJSON(NativeRequests.SetLimits(provider: "codex", account: "second", limits: ["300m": 70])),
      requestJSON(NativeRequests.VerifyCLIConnection(provider: "codex")),
      requestJSON(NativeRequests.SetAccountCredits(provider: "codex", account: "second", allowed: true)),
      requestJSON(NativeRequests.SetAccountCredits(provider: "claude", account: "second", allowed: true)),
      requestJSON(NativeRequests.SetAccountCredits(provider: "gemini", account: "second", allowed: false)),
      requestJSON(NativeRequests.Detach()), requestJSON(NativeRequests.CheckShutdown()), requestJSON(NativeRequests.Shutdown()),
    ]
    FileHandle.standardOutput.write(try JSONEncoder().encode(requests))
  }
}
