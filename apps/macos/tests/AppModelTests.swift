import Darwin
import Foundation

@MainActor
final class FakeNative: NativeCalling {
  var changeHandler: (@MainActor @Sendable () -> Void)?
  func setChangeHandler(_ handler: (@MainActor @Sendable () -> Void)?) { changeHandler = handler }
  struct Pending {
    let request: JSON
    let completion: @MainActor @Sendable (Result<JSON, NativeFailure>) -> Void
  }
  var pending: [Pending] = []
  func call<Request: NativeRequest>(
    _ request: Request,
    completion: @escaping @MainActor @Sendable (Result<Request.Reply, NativeFailure>) -> Void
  ) {
    let encoded = try! JSONEncoder().encode(RequestEnvelope(request: request))
    let value = try! JSONDecoder().decode(JSON.self, from: encoded)
    pending.append(
      Pending(request: value) { result in
        do {
          let payload = try result.get()
          let data = try JSONEncoder().encode(JSON.object(["ok": .bool(true), "data": payload]))
          completion(.success(try NativeResponse<Request.Reply>.decode(data)))
        } catch let failure as NativeFailure { completion(.failure(failure)) } catch {
          preconditionFailure("Unexpected fixture error: \(error)")
        }
      })
  }
  @discardableResult func reply(
    _ op: String, _ value: JSON = .null, error: String? = nil, staleQuestion: Bool = false
  ) -> JSON {
    let index = pending.firstIndex { $0.request["op"].text == op }!
    let item = pending.remove(at: index)
    item.completion(
      error.map { .failure(NativeFailure(message: $0, staleQuestion: staleQuestion)) }
        ?? .success(value))
    return item.request
  }
  func request(_ op: String) -> JSON { pending.first { $0.request["op"].text == op }!.request }
}
@main struct AppModelTests {
  @MainActor static func main() async throws {
    checkReportRevisions()
    let native = FakeNative()
    let model = AppModel(native: native)
    model.shown()
    model.open()
    native.reply(
      "open", fixtureHome())
    precondition(model.opened)
    model.openTask(1)
    model.detached()
    model.shown()
    // A close/reopen during the native request must arrange a fresh attach.
    native.reply("open_task", view("old"))
    precondition(!model.connected && model.busy)
    native.reply("detach", .object(["detached": .bool(true)]))
    native.reply("open_task", view("fresh"))
    precondition(model.connected && model.control?.session == "fresh")
    model.poll()
    model.openTask(2)
    native.reply("poll", view("old-poll", report: fixtureUsage(99)))
    precondition(!model.connected && model.report == nil)
    native.reply("open_task", view("task-two"))
    precondition(model.control?.session == "task-two")
    model.draft = "follow up"
    model.sendMessage()
    let first = native.request("action")
    native.reply("action", error: "temporary failure")
    precondition(model.draft == "follow up")
    model.sendMessage()
    precondition(native.request("action")["action"]["message_id"] == first["action"]["message_id"])
    model.draft = "new unsent input"
    native.reply("action", view("task-two"))
    precondition(model.draft == "new unsent input")
    model.action(.run)
    let run = native.request("action")["action"]
    precondition(
      run["session"].text == "task-two" && run["revision"].int == 7
        && run["workflow_revision"].int == 3)
    native.reply("action", view("task-two"))
    model.shutdown { success in precondition(!success) }
    native.reply("shutdown", error: "persistence failure")
    precondition(model.closing && !model.canAct)
    model.shutdown { success in precondition(success) }
    native.reply("shutdown", .object(["stopped": .bool(true)]))
    checkLimitAnswer()
    checkUsageAccountSelection()
    checkSidebarRefresh()
    checkNewDraft()
    checkTrunkWaitsForExecution()
    checkQueuedMessageEdits()
    checkCrewDeletion()
    checkAccountRenameAndRemoval()
    checkTaskAccountLabels()
    checkCreateTaskDrafts()
    checkTrashWhileDetached()
    checkHistoryBoundary()
    checkInvalidReplyPreservesState()
    checkAnswerReceiptAfterQuestionChanges()
    checkUnboundReceiptWhenQuestionAppears()
    checkExistingConnectionRecovery()
    try await checkChangeRefresh()
    print("Native model lifecycle checks passed")
    try await checkNativeBridge()
  }
}

@MainActor
private func checkUsageAccountSelection() {
  let model = AppModel(native: FakeNative())
  guard case .object(var fields) = fixtureHome() else { preconditionFailure() }
  fields["catalog"] = fixtureJSON(#"""
    [{"model":{"provider":"openai","account":"current","product":"codex","model":"gpt"}},
     {"model":{"provider":"openai","account":"current","product":"codex","model":"gpt-other"}}]
    """#)
  fields["usage"] = fixtureJSON(#"""
    [{"provider":"openai","account":"aaa-old","plan":"Old plan","windows":[
       {"product":"codex","window":"300m","duration_minutes":300,"used_percent":20,"resets_ms":10,"observed_ms":1}]},
     {"provider":"openai","account":"current","plan":"Current plan","windows":[
       {"product":"other","window":"300m","duration_minutes":300,"used_percent":10,"resets_ms":10,"observed_ms":1},
       {"product":"codex","window":"300m","duration_minutes":300,"used_percent":95,"resets_ms":10,"observed_ms":2},
       {"product":"codex","window":"10080m","duration_minutes":10080,"used_percent":null,"resets_ms":null,"observed_ms":1}]},
     {"provider":"anthropic","account":"current","plan":null,"windows":[]}]
    """#)
  model.home = fixtureDecode(HomeReply.self, .object(fields))
  let identity = ModelIdentity(provider: "openai", account: "current", product: "codex", model: "gpt")
  let selected = model.usage(for: identity)!
  precondition(selected.plan == "Current plan" && selected.windows.count == 2)
  precondition(selected.windows[0].used_percent == 95 && selected.windows[1].used_percent == nil)
  // Multiple models share one account row; unsupported scopes remain visible in
  // the provider summary, but never stand in for a model's product windows.
  precondition(model.activeUsage.count == 1 && model.activeUsage[0].windows.count == 3)
  precondition(model.activeUsage[0].account == "current")
  let old = ModelIdentity(provider: "openai", account: "aaa-old", product: "codex", model: "gpt")
  precondition(model.usage(for: old)?.windows.first?.used_percent == 20)
  let missing = ModelIdentity(provider: "openai", account: "absent", product: "codex", model: "gpt")
  precondition(model.usage(for: missing) == nil)
  let otherProduct = ModelIdentity(provider: "openai", account: "current", product: "absent", model: "gpt")
  precondition(model.usage(for: otherProduct)?.windows.isEmpty == true)
  fields["catalog"] = .array([])
  model.home = fixtureDecode(HomeReply.self, .object(fields))
  precondition(model.activeUsage.isEmpty && model.usage(for: old)?.windows.first?.used_percent == 20)
}

// A limit answer carries the current question revision and selected effort.
@MainActor
private func checkLimitAnswer() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  guard case .object(var fields) = view("limit"), case .object(var control) = fields["control"] else {
    preconditionFailure()
  }
  control["limit_question"] = fixtureJSON(#"""
    {"window":"five_hour","can_continue":false,"role":"writing",
     "model":{"provider":"anthropic","account":"b","product":"claude-code","model":"claude-sonnet-5-5"},
     "effort":{"kind":"level","value":"high"},"resets_ms":100,"reason":"","models":[],"waiting":false}
    """#)
  fields["control"] = .object(control)
  native.reply("open_task", .object(fields))
  precondition(model.control?.limit_question?.role == "writing")
  // The card names the role from the task's pinned crew, even before it has run.
  native.reply("task_execution", fixtureJSON(#"""
    {"reference":{"id":1,"revision":1},"config":{"name":"T","instructions":"","permission_contract":"per_call",
     "orchestrator":"lead","preferences":{"model":{"mode":"sitta"},"effort":{"mode":"sitta"}},
     "roles":[{"id":"writing","definition":null,"name":"Writing","instructions":"","conversation":null,
       "kind":null,"symbol":"sparkles","required":false,"inherits_role_model":true,"inherits_role_effort":true,
       "effort_requires_selection":false,"execution":{"model":null,"effort":null}}],
     "composition":"saved_team","runtime_models":null}}
    """#))
  precondition(model.roleLabel("writing").name == "Writing")
  precondition(model.control?.question == nil)
  model.draft = "기다리기"
  model.sendMessage()
  let message = native.request("action")["action"]
  precondition(message["action"].text == "message" && message["reply_to"].int == 3)
  native.reply("action", error: "local fixture response")
  let other = ModelIdentity(provider: "openai", account: "a", product: "codex", model: "gpt-6-astra")
  model.action(.answerLimit(.switchModel(other, effort: .level("medium"))))
  let sent = native.request("action")["action"]
  precondition(sent["action"].text == "answer_limit" && sent["revision"].int == 7)
  precondition(sent["workflow_revision"].int == 3 && sent["choice"]["choice"].text == "switch")
  precondition(sent["choice"]["model"]["model"].text == "gpt-6-astra")
  precondition(sent["choice"]["effort"]["value"].text == "medium")
}

// Home is not polled, so the open task's state change rereads it for the
// sidebar; an unchanged state does not.
@MainActor
private func checkSidebarRefresh() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  func state(running: Bool, status: String?) -> JSON {
    guard case .object(var fields) = view("s"), case .object(var control) = fields["control"] else {
      preconditionFailure()
    }
    control["running"] = .bool(running)
    control["status"] = status.map(JSON.string) ?? .null
    fields["control"] = .object(control)
    return .object(fields)
  }
  native.reply("open_task", state(running: true, status: nil))
  let homeRequests = { native.pending.filter { $0.request["op"].text == "home" }.count }
  model.poll()
  native.reply("poll", state(running: true, status: nil))
  precondition(homeRequests() == 0)
  model.poll()
  native.reply("poll", state(running: false, status: "작업을 완료했습니다"))
  precondition(homeRequests() == 1)
}

// The trunk waits for the task's execution snapshot, which names the Lead, so
// Lead chapters never draw as branches first. A failed snapshot read still
// shows the trunk.
@MainActor
private func checkTrunkWaitsForExecution() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  func opened(_ session: String) -> JSON {
    guard case .object(var fields) = view(session) else { preconditionFailure() }
    guard case .object(var request) = fixtureEntry(1, text: "Task request") else { preconditionFailure() }
    request["payload"] = fixtureJSON(#"{"kind":"task_requested"}"#)
    fields["timeline"] = fixturePage([.object(request)], seq: 1)
    return .object(fields)
  }
  model.openTask(1)
  native.reply("open_task", opened("t"))
  precondition(model.trunk.isEmpty)
  native.reply("task_execution", fixtureJSON(#"""
    {"reference":{"id":1,"revision":1},"config":{"name":"T","instructions":"","permission_contract":"per_call",
     "orchestrator":"lead","preferences":{"model":{"mode":"sitta"},"effort":{"mode":"sitta"}},"roles":[],
     "composition":"saved_team","runtime_models":null}}
    """#))
  precondition(!model.trunk.isEmpty)
  model.openTask(2)
  native.reply("open_task", opened("u"))
  precondition(model.trunk.isEmpty)
  native.reply("task_execution", error: "snapshot unavailable")
  precondition(!model.trunk.isEmpty)
}

// "새 작업" starts a fresh draft from anywhere and keeps the previous one for a
// single restore. An empty draft never replaces a kept one.
@MainActor
private func checkNewDraft() {
  let model = AppModel(native: FakeNative())
  model.newRequest = "결제 재시도 막기"
  model.newChoice = .roles([5])
  model.base = "refs/heads/dev"
  model.startNewDraft()
  precondition(model.newRequest.isEmpty && model.newChoice == nil && model.base.isEmpty)
  precondition(model.previousDraft?.request == "결제 재시도 막기")
  model.startNewDraft()
  precondition(model.previousDraft?.choice == .roles([5]))
  model.restoreDraft()
  precondition(model.newRequest == "결제 재시도 막기" && model.newChoice == .roles([5]))
  precondition(model.base == "refs/heads/dev" && model.previousDraft == nil)
}

// Deleting the default with several crews left sends the user's replacement;
// the reply alone updates the crew list and the default.
@MainActor
private func checkTaskAccountLabels() {
  let model = AppModel(native: FakeNative())
  func attempt(_ id: Int, _ account: String, _ label: String?) -> String {
    #"{"submitted_turns":1,"attempt":{"id":\#(id),"account_label":\#(label.map { "\"\($0)\"" } ?? "null"),"assignment":{"role":"implementation","model":{"provider":"openai","account":"\#(account)","product":"codex","model":"m"},"billing":"Subscription","selection":null},"ended_ms":1,"outcome":null,"stop":null},"usage":[]}"#
  }
  func report(_ attempts: [String], labels: String = "[]") -> TaskUsageReport {
    fixtureDecode(TaskUsageReport.self, fixtureJSON(#"{"account_labels":\#(labels),"attempts":[\#(attempts.joined(separator: ","))],"tokens":[]}"#))
  }
  // Each attempt keeps the name it ran under; Home's current names are not used.
  model.report = report([attempt(1, "a", "Work"), attempt(2, "b", "Personal")])
  precondition(model.taskAccountLabel(attempt: 1) == "Work" && model.taskAccountLabel(attempt: 2) == "Personal")
  // An unrecorded attempt falls back to the task's initial names, else nothing.
  model.report = report([attempt(1, "a", nil), attempt(2, "b", nil)],
    labels: #"[{"provider":"openai","account":"a","product":"codex","label":"Work"}]"#)
  precondition(model.taskAccountLabel(attempt: 1) == "Work" && model.taskAccountLabel(attempt: 2) == nil)
  // One account needs no name.
  model.report = report([attempt(1, "a", "Work")])
  precondition(model.taskAccountLabel(attempt: 1) == nil)
}

@MainActor
private func checkAccountRenameAndRemoval() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  let pending = ClientConfiguration(provider: "codex", executable: "/x/codex", profile: "/p/work", label: "Work")
  let connected = ClientConfiguration(provider: "codex", executable: "/x/codex", account: "acct", profile: "/p/work", label: "Work")
  // A registration awaiting login is named by its profile, a connected login by its account.
  model.renameAccount(pending, to: "Client")
  let rename = native.request("rename_account")
  precondition(rename["profile"].text == "/p/work" && rename["account"] == .null && rename["label"].text == "Client")
  native.reply("rename_account", fixtureHome())
  var previewed: [AccountUse]?
  model.removeAccount(connected) { previewed = $0 }
  let preview = native.request("remove_account")
  guard case .object(let fields) = preview, fields["confirmed_uses"] == nil, fields["profile"] == nil else {
    preconditionFailure("preview confirmed")
  }
  native.reply("remove_account", .object(["removed": .bool(false), "uses": .array([]), "home": fixtureHome()]))
  precondition(previewed == [])
  // Confirming echoes the preview, including an empty one.
  model.removeAccount(connected, confirmed: [])
  precondition(native.request("remove_account")["confirmed_uses"] == .array([]))
  native.reply("remove_account", .object(["removed": .bool(true), "uses": .array([]), "home": fixtureHome()]))
  precondition(native.request("crews")["op"].text == "crews")
}

@MainActor
private func checkCrewDeletion() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  func team(_ id: Int) -> String {
    #"{"kind":"team","value":{"reference":{"id":\#(id),"revision":4},"config":{"name":"T\#(id)","instructions":"","permission_contract":"per_call","orchestrator":"lead","preferences":{"model":{"mode":"sitta"},"effort":{"mode":"sitta"}},"roles":[],"composition":"saved_team","runtime_models":null}}}"#
  }
  model.loadCrews()
  native.reply("crews", fixtureJSON("{\"crews\":[\(team(1)),\(team(2)),\(team(3))],\"models\":[],\"default_team\":{\"id\":1,\"revision\":4}}"))
  func teams() -> [ExecutionSnapshot] {
    model.crews?.crews.compactMap { if case .team(let team) = $0 { team } else { nil } } ?? []
  }
  guard let deleted = teams().first else { preconditionFailure("crews loaded") }
  model.deleteCrew(deleted, replacement: 3)
  let sent = native.request("delete_team")
  precondition(sent["expected"]["id"].int == 1 && sent["expected"]["revision"].int == 4)
  precondition(sent["replacement_default"].int == 3)
  native.reply("delete_team", fixtureJSON("{\"crews\":[\(team(2)),\(team(3))],\"models\":[],\"default_team\":{\"id\":3,\"revision\":4}}"))
  precondition(teams().map(\.reference.id) == [2, 3] && model.crews?.default_team.id == 3)
}

@MainActor
private func checkUnboundReceiptWhenQuestionAppears() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("one"))
  model.draft = "멈추기"
  model.sendMessage()
  let first = native.request("action")["action"]
  precondition(first["reply_to"] == .null)
  native.reply("action", error: "Database is locked")

  guard case .object(var fields) = view("one"),
    case .object(var control) = fields["control"]!
  else { preconditionFailure() }
  control["question"] = .string("Usage limit question")
  control["workflow_revision"] = .integer(5)
  fields["control"] = .object(control)
  let question = JSON.object(fields)
  model.poll()
  native.reply("poll", question)
  model.sendMessage()
  let retry = native.request("action")["action"]
  precondition(retry["message_id"] == first["message_id"] && retry["reply_to"] == .null)
  native.reply("action", error: "Question appeared before receipt", staleQuestion: true)
  native.reply("poll", question)
  precondition(model.draft == "멈추기")
  precondition(!native.pending.contains { $0.request["op"].text == "action" })
  model.sendMessage()
  let rebound = native.request("action")["action"]
  precondition(rebound["message_id"] != first["message_id"] && rebound["reply_to"] == .integer(5))
  native.reply("action", view("one"))
  native.reply("poll", view("one"))
  precondition(model.draft.isEmpty)
  model.detached()
  native.reply("detach", .object(["detached": .bool(true)]))
}

@MainActor
private func checkAnswerReceiptAfterQuestionChanges() {
  let native = FakeNative()
  let model = AppModel(native: native)
  func question(_ text: String?, revision: Int64) -> JSON {
    guard case .object(var fields) = view("one"),
      case .object(var control) = fields["control"]!
    else { preconditionFailure() }
    control["question"] = text.map(JSON.string) ?? .null
    control["workflow_revision"] = .integer(revision)
    fields["control"] = .object(control)
    return .object(fields)
  }
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", question("First question", revision: 3))
  model.draft = "yes"
  model.sendMessage()
  let first = native.request("action")["action"]
  native.reply("action", error: "Snapshot failed after the answer was saved")
  model.poll()
  native.reply("poll", question(nil, revision: 4))

  // Sending in another task must not discard this task's ambiguous receipt.
  model.openTask(2)
  native.reply("open_task", view("two"))
  model.draft = "another task"
  model.sendMessage()
  native.reply("action", view("two"))
  native.reply("poll", view("two"))
  model.openTask(1)
  native.reply("open_task", question(nil, revision: 4))
  precondition(model.draft == "yes")
  model.sendMessage()
  let retry = native.request("action")["action"]
  precondition(retry["message_id"] == first["message_id"] && retry["reply_to"] == .integer(3))
  native.reply("action", question(nil, revision: 4))
  native.reply("poll", question("Next question", revision: 5))
  precondition(model.draft.isEmpty)

  model.draft = "yes"
  model.sendMessage()
  let rejected = native.request("action")["action"]
  precondition(rejected["message_id"] != first["message_id"])
  native.reply("action", error: "Question changed before receipt", staleQuestion: true)
  native.reply("poll", question("Current question", revision: 6))
  precondition(model.draft == "yes")
  model.sendMessage()
  let rebound = native.request("action")["action"]
  precondition(rebound["message_id"] != rejected["message_id"] && rebound["reply_to"] == .integer(6))
  native.reply("action", question(nil, revision: 7))
  model.detached()
  native.reply("poll", question(nil, revision: 7))
  native.reply("detach", .object(["detached": .bool(true)]))
}

@MainActor
private func checkInvalidReplyPreservesState() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  var good = view("one")
  guard case .object(var fields) = good else { preconditionFailure() }
  fields["timeline"] = fixturePage([fixtureEntry(1)], seq: 1)
  good = .object(fields)
  native.reply("open_task", good)
  let control = model.control
  let events = model.events
  model.draft = "keep my input"
  model.poll()
  fields["control"] = fixtureControl("must-not-apply")
  fields["timeline"] = .object(["entries": .array([])])
  native.reply("poll", .object(fields))
  precondition(!model.connected && !model.canAct && model.error != nil)
  precondition(model.control == control && model.events == events && model.lastSequence == 1)
  precondition(model.draft == "keep my input")
  model.action(.run)
  model.sendMessage()
  precondition(!native.pending.contains { $0.request["op"].text == "action" })
  model.openTask(1)
  native.reply("open_task", good)
  model.sendMessage()
  let receipt = native.request("action")["action"]["message_id"]
  native.reply("action", .object(["control": .object([:])]))
  precondition(!model.canAct && model.draft == "keep my input")
  model.openTask(1)
  native.reply("open_task", good)
  model.sendMessage()
  precondition(native.request("action")["action"]["message_id"] == receipt)
  native.reply("action", good)
  native.reply("poll", good)
  precondition(model.draft.isEmpty && model.connected)
  model.shutdown { success in precondition(!success) }
  native.reply("shutdown", .object(["stopped": .bool(false)]))
  precondition(model.closing && !model.canAct)
  model.shutdown { success in precondition(success) }
  native.reply("shutdown", .object(["stopped": .bool(true)]))
}

@MainActor
private func checkChangeRefresh() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("one"))
  // Initial catch-up and a burst share one read, rather than one per event.
  for _ in 0..<1000 { native.changeHandler?() }
  try await Task.sleep(nanoseconds: 200_000_000)
  precondition(native.pending.filter { $0.request["op"].text == "poll" }.count == 1)
  for _ in 0..<1000 { native.changeHandler?() }
  try await Task.sleep(nanoseconds: 150_000_000)
  precondition(native.pending.filter { $0.request["op"].text == "poll" }.count == 1)
  native.reply("poll", view("one", report: fixtureUsage(10)))
  precondition(model.report?.tokens.first?.tokens.input_tokens == 10)
  try await Task.sleep(nanoseconds: 200_000_000)
  // A hint received during an in-flight read must not be lost.
  native.reply("poll", view("one"))
  try await Task.sleep(nanoseconds: 1_100_000_000)
  precondition(!native.pending.contains { $0.request["op"].text == "poll" })
  model.action(.run)
  native.changeHandler?()
  try await Task.sleep(nanoseconds: 150_000_000)
  precondition(!native.pending.contains { $0.request["op"].text == "poll" })
  native.reply("action", view("one"))
  native.reply("poll", view("one"))
  model.browsingHistory = true
  native.changeHandler?()
  try await Task.sleep(nanoseconds: 200_000_000)
  precondition(native.request("poll")["state_only"].flag)
  native.reply("poll", view("one", report: fixtureUsage(20)))
  precondition(model.report?.tokens.first?.tokens.input_tokens == 20)
  model.poll()
  model.detached()
  precondition(native.changeHandler == nil)
  native.reply("poll", view("stale"))
  native.reply("detach", .object(["detached": .bool(true)]))
  try await Task.sleep(nanoseconds: 150_000_000)
  precondition(!model.connected && !native.pending.contains { $0.request["op"].text == "poll" })
  model.shown()
  native.reply("open_task", view("fresh"))
  try await Task.sleep(nanoseconds: 200_000_000)
  native.reply("poll", view("fresh"))
  model.shutdown { _ in }
  precondition(native.changeHandler == nil)
  native.reply("shutdown", .object(["stopped": .bool(true)]))
}

@MainActor
private func checkHistoryBoundary() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("one"))
  let entries = (501...600).map { fixtureEntry($0) }
  model.history(before: 601)
  native.reply("history", fixturePage(entries, seq: 600, hasMore: true))
  precondition(model.events.count == 100 && model.historyHasPrevious && model.historyHasMore)
  model.history(before: 501)
  native.reply("history", fixturePage(seq: 500, omitted: 500))
  // An old retention gap must not erase the current page or its forward boundary.
  precondition(model.events.count == 100 && model.firstSequence == 501 && model.lastSequence == 600)
  precondition(!model.historyHasPrevious && model.historyHasMore)
  model.history(before: 701)
  native.reply("history", fixturePage([fixtureEntry(700, text: "latest")], seq: 700))
  precondition(model.lastSequence == 700 && !model.historyHasMore && model.historyHasPrevious)
  model.detached()
  native.reply("detach", .object(["detached": .bool(true)]))
}

// Creation runs in the background: the request omits the workspace mode and
// sends an empty base for the default branch; polling adopts the task only when
// it is ready. Cancel, the current-folder fallback and failure end it as well.
@MainActor
private func checkCreateTaskDrafts() {
  let native = FakeNative()
  let model = AppModel(native: native)
  let home = fixtureHome()
  model.shown()
  model.open()
  native.reply("open", home)
  func creation(_ id: String, _ state: String, phase: String = "preparing", extra: [String: JSON] = [:]) -> JSON {
    var fields: [String: JSON] = [
      "operation_id": .string(id), "state": .string(state),
      "progress": fixtureJSON(#"{"phase":"\#(phase)","task_id":9,"stop_requested":false,"termination_uncertain":false}"#),
    ]
    for (key, value) in extra { fields[key] = value }
    return .object(fields)
  }
  let created: JSON = .object([
    "task_id": .integer(1), "view": view("created"), "home": home, "run_error": .null,
    "git_start": fixtureJSON(#"{"base_branch":"main","base_reference":"refs/heads/main","commit":"abc","source":"local_fallback","fetch_error":"offline","uncommitted":2}"#),
  ])

  model.newRequest = "submitted request"
  var dismissed = false
  model.createTask { dismissed = true }
  let request = native.request("create_crew_task")
  precondition(request["request"].text == "submitted request" && request["base"].text.isEmpty)
  guard case .object(let fields) = request, fields["mode"] == nil else { preconditionFailure("mode sent") }
  native.reply("create_crew_task", creation("c1", "preparing"))
  precondition(model.creation?.active == true && model.selected == nil)
  // The reserved task is hidden from the sidebar until it can be opened.
  precondition(!model.taskRows.contains { $0.id == 9 })
  model.newRequest = "edited while creation was pending"
  model.poll()
  native.reply("poll_task_creation", creation("c1", "creating", phase: "checking_out"))
  precondition(model.creation?.progress?.phase == .checking_out)
  model.poll()
  native.reply("poll_task_creation", creation("c1", "ready", extra: ["result": created]))
  precondition(model.selected == 1 && model.connected && model.creation == nil)
  precondition(model.startNotices[1]?.contains("main") == true)
  precondition(model.newRequest == "edited while creation was pending" && !dismissed)

  // Cancel keeps the draft for another try.
  model.createTask { dismissed = true }
  native.reply("create_crew_task", creation("c2", "creating"))
  model.cancelCreation()
  native.reply("cancel_task_creation", creation("c2", "stopping"))
  precondition(model.creation?.state == "stopping")
  model.poll()
  native.reply("poll_task_creation", creation("c2", "cancelled", extra: ["retained_task_id": .integer(9)]))
  precondition(model.creation == nil && model.newRequest == "edited while creation was pending" && !dismissed)

  // The current-folder fallback ends ready like a normal creation.
  model.createTask { dismissed = true }
  native.reply("create_crew_task", creation("c3", "creating"))
  model.continueWithoutWorktree()
  guard case .object(var fallback) = created else { preconditionFailure() }
  fallback["git_start"] = .null
  fallback["without_worktree"] = .bool(true)
  native.reply("continue_without_worktree", creation("c3", "ready", extra: ["result": .object(fallback)]))
  precondition(model.creation == nil && model.newRequest.isEmpty && dismissed)

  // A failure stays on screen with the saved task until closed.
  model.newRequest = "again"
  model.createTask {}
  native.reply("create_crew_task", creation("c4", "creating"))
  model.poll()
  native.reply("poll_task_creation", creation("c4", "failed", extra: [
    "error": .string("git failed"), "retained_task_id": .integer(9), "stop_confirmed": .bool(true),
  ]))
  precondition(model.creation?.state == "failed" && model.creation?.retained_task_id == 9)
  model.dismissCreation()
  precondition(model.creation == nil && model.newRequest == "again")

  // No folder starts a chat: no project or base, and a later Home keeps the choice.
  guard case .object(var chatHome) = home else { preconditionFailure() }
  chatHome["projects"] = .array([.string("/dev/app")])
  chatHome["chats"] = .array([
    fixtureJSON(#"{"id":5,"request":"Quick question","state":"Ready","prepared":true,"workspace":"/data/chats/task-5","project":"/data/chats/task-5","status":null,"last_activity_ms":null}"#)
  ])
  model.selectNoFolder()
  model.refreshHome()
  native.reply("home", .object(chatHome))
  precondition(model.project.isEmpty && model.isChat(5) && !model.isChat(1))
  precondition(model.taskRows.contains { $0.id == 5 })
  model.createTask {}
  let chat = native.request("create_crew_task")
  guard case .object(let chatFields) = chat, chatFields["project"] == nil, chat["base"].text.isEmpty
  else { preconditionFailure("chat sent a project") }
  native.reply("create_crew_task", creation("c5", "creating"))
  model.cancelCreation()
  native.reply("cancel_task_creation", creation("c5", "cancelled"))
  model.detached()
  native.reply("detach", .object(["detached": .bool(true)]))
}

@MainActor
private func checkNativeBridge() async throws {
  // Match a Swift/AppKit entry point, not Rust's SIGPIPE-ignoring main runtime.
  signal(SIGPIPE, SIG_DFL)
  let client = NativeClient()
  let directory = FileManager.default.temporaryDirectory.appendingPathComponent(
    "sitta-native-" + UUID().uuidString)
  defer { try? FileManager.default.removeItem(at: directory) }
  func call<Request: NativeRequest>(_ request: Request) async -> Result<
    Request.Reply, NativeFailure
  > {
    await withCheckedContinuation { continuation in
      client.call(request) { result in continuation.resume(returning: result) }
    }
  }
  let request = NativeRequests.Open(directory: directory.path)
  let home = try await call(request).get()
  precondition(!home.teams.isEmpty && home.tasks.isEmpty)
  let changes = ChangeCounter()
  client.setChangeHandler { changes.count += 1 }
  try await Task.sleep(nanoseconds: 100_000_000)
  precondition(changes.count > 0)
  _ = try await call(NativeRequests.Home()).get()
  let before = changes.count
  let copy = NativeRequests.CopyTeam(source: home.default_team, name: "Change fixture")
  _ = try await call(copy).get()
  try await Task.sleep(nanoseconds: 100_000_000)
  precondition(changes.count > before)
  client.setChangeHandler(nil)
  let detached = changes.count
  _ = try await call(copy).get()
  try await Task.sleep(nanoseconds: 100_000_000)
  precondition(changes.count == detached)
  let duplicate = await call(request)
  if case .failure(let failure) = duplicate {
    precondition(failure.message == "The app is already open")
  } else {
    preconditionFailure("Duplicate native host was accepted")
  }
  let peer = directory.appendingPathComponent("closed-input.py")
  try """
  #!/usr/bin/python3
  import json, os, pathlib, sys, time
  message = json.loads(sys.stdin.readline())
  pathlib.Path(__file__).with_suffix('.pid').write_text(str(os.getpid()))
  os.close(0)
  print(json.dumps({'id': message['id'], 'result': {
      'userAgent': 'Codex Desktop/0.159.2 (fixture)', 'codexHome': '/tmp'
  }}), flush=True)
  time.sleep(60)
  """.write(to: peer, atomically: true, encoding: .utf8)
  try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: peer.path)
  let closedInput = await call(
    NativeRequests.Connect(
      client: .init(provider: "codex", executable: peer.path), workspace: directory.path,
      max_percent: 90))
  if case .failure(let failure) = closedInput {
    precondition(failure.message.contains("cannot send provider request"))
  } else {
    preconditionFailure("Closed provider input did not return an error")
  }
  let pidText = try String(
    contentsOf: peer.deletingPathExtension().appendingPathExtension("pid"), encoding: .utf8)
  let childPID = Int32(pidText)!
  // Metadata cleanup signals the owned child before returning and reaps it on
  // another thread. Observe its disappearance instead of racing that thread.
  let cleanupDeadline = ContinuousClock.now + .seconds(5)
  while true {
    let result = kill(childPID, 0)
    let error = errno
    if result == -1 && error == ESRCH { break }
    precondition(ContinuousClock.now < cleanupDeadline,
      "Metadata child still exists: pid=\(childPID), kill=\(result), errno=\(error)")
    try await Task.sleep(nanoseconds: 1_000_000)
  }
  _ = try await call(NativeRequests.Home()).get()
  let stopped = try await call(NativeRequests.Shutdown()).get()
  precondition(stopped.stopped)
  if case .success = await call(NativeRequests.Home()) {
    preconditionFailure("A closed native host accepted requests")
  }
  print("Native bridge round-trip checks passed")
}

@MainActor private final class ChangeCounter { var count = 0 }

@MainActor
private func checkTrashWhileDetached() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("one"))
  model.draft = "unsent"
  model.trashTask(1)
  model.detached()
  native.reply("trash_task", fixtureHome())
  precondition(model.selected == nil && model.draft.isEmpty && !model.connected)
  model.shown()
  precondition(!native.pending.contains { $0.request["op"].text == "open_task" })
  model.restoreTask(1)
  native.reply(
    "restore_task",
    fixtureHome(tasks: [
      fixtureJSON(#"{"id":1,"request":"Restored","state":"Ready","prepared":true,"workspace":"/tmp","project":"/tmp","status":null,"last_activity_ms":null}"#)
    ]))
  precondition(
    model.selected == nil && !native.pending.contains { $0.request["op"].text == "action" })
  model.shutdown { _ in }
  native.reply("shutdown", .object(["stopped": .bool(true)]))
}


@MainActor
private func checkExistingConnectionRecovery() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.verifyCLIConnection("codex")
  precondition(native.request("verify_cli_connection")["provider"].text == "codex")
  precondition(native.request("verify_cli_connection")["max_percent"] == .null)
  native.reply("verify_cli_connection", error:"Sign in again")
  precondition(model.cliConnectionErrors["codex"] == "Sign in again")
  model.verifyCLIConnection("codex")
  native.reply("verify_cli_connection", fixtureHome())
  precondition(model.cliConnectionErrors["codex"] == nil)
}

@MainActor
private func checkReportRevisions() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  guard case .object(var initial) = view("one", report: fixtureUsage(10)) else { fatalError() }
  initial["report_revision"] = .integer(7)
  native.reply("open_task", .object(initial))
  model.poll()
  precondition(native.request("poll")["report_revision"].int == 7)
  initial["report"] = .null
  native.reply("poll", .object(initial))
  precondition(model.report?.tokens.first?.tokens.input_tokens == 10)
  model.browsingHistory = true
  model.poll()
  precondition(native.request("poll")["report_revision"].int == 7)
  precondition(native.request("poll")["state_only"].flag)
  initial["report"] = fixtureUsage(20)
  initial["report_revision"] = .integer(8)
  native.reply("poll", .object(initial))
  precondition(model.report?.tokens.first?.tokens.input_tokens == 20)
  model.openTask(2)
  precondition(model.report == nil)
  native.reply("open_task", view("two"))
  model.poll()
  precondition(native.request("poll")["report_revision"] == .null)
  native.reply("poll", view("two"))
  model.shutdown { _ in }
  native.reply("shutdown", .object(["stopped": .bool(true)]))
}

@MainActor
private func checkQueuedMessageEdits() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  func received(_ text: String, seq: Int64, deleted: Bool = false) -> JSON {
    guard case .object(var fields) = view("messages"),
      case .object(var row) = fixtureEntry(1, text: "Message"),
      case .object(var page) = fixturePage([], seq: seq) else { preconditionFailure() }
    row["detail"] = .string("original")
    row["reference"] = fixtureJSON(#"{"kind":"message","id":7}"#)
    page["entries"] = .array(seq == 1 ? [.object(row)] : [])
    page["messages"] = .array([.object([
      "message_id": .number(7), "state": .string(deleted ? "cancelled" : "pending"),
      "text": .string(text), "deleted": .bool(deleted), "editable": .bool(!deleted),
      "delivered_ms": .null, "attempt_id": .null
    ])])
    fields["timeline"] = .object(page)
    return .object(fields)
  }
  native.reply("open_task", received("original", seq: 1))
  native.reply("task_execution", error: "fixture")
  precondition(model.queued.first?.text == "original" && model.queued.first?.editable == true)
  // Edits and removals name the message and the text the user saw.
  model.editQueued(model.queued[0], to: "edited")
  let edit = native.request("action")["action"]
  precondition(edit["action"].text == "edit_pending_message" && edit["message_id"] == .integer(7))
  precondition(edit["expected_text"].text == "original" && edit["text"].text == "edited")
  native.reply("action", received("original", seq: 1))
  model.deleteQueued(model.queued[0])
  let removal = native.request("action")["action"]
  precondition(removal["action"].text == "delete_pending_message" && removal["expected_text"].text == "original")
  native.reply("action", received("original", seq: 1))
  model.poll()
  native.reply("poll", received("edited", seq: 2))
  precondition(model.queued.first?.text == "edited")
  model.poll()
  native.reply("poll", received("", seq: 3, deleted: true))
  precondition(model.queued.isEmpty && model.trunk.isEmpty)
}
