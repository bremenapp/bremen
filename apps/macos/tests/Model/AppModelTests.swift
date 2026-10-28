import Darwin
import Foundation
import Observation
import SwiftUI
import AppKit

@testable import NativeFixtures
@testable import DesktopUI

final class FakeNative: NativeCalling {
  var changeHandler: (@MainActor @Sendable (ChangeHints) -> Void)?
  func setChangeHandler(_ handler: (@MainActor @Sendable (ChangeHints) -> Void)?) { changeHandler = handler }
  struct Pending {
    let request: JSON
    let completion: @MainActor @Sendable (Result<JSON, NativeFailure>) -> Void
  }
  var pending: [Pending] = []
  var sent: [JSON] = []
  func count(_ op: String) -> Int { pending.filter { $0.request["op"].text == op }.count }
  func sentCount(_ op: String) -> Int { sent.filter { $0["op"].text == op }.count }
  func call<Request: NativeRequest>(
    _ request: Request,
    completion: @escaping @MainActor @Sendable (Result<Request.Reply, NativeFailure>) -> Void
  ) {
    let encoded = try! JSONEncoder().encode(RequestEnvelope(request: request))
    let value = try! JSONDecoder().decode(JSON.self, from: encoded)
    sent.append(value)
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
  // Split view: splits on each edge, the sibling takes a closed tile's space,
  // resizing keeps both sides at the minimum, and a split needs room.
  static func checkPaneTiles() {
    var layout = PaneLayout(tab: .files)
    precondition(layout.single && layout.focused == 0 && layout.focusedTab == .files)
    let right = layout.split(0, .right, tab: .changes)!
    precondition(layout.root == .split(.horizontal, fraction: 0.5, .tile(PaneTile(id: 0, tab: .files)), .tile(PaneTile(id: right, tab: .changes))))
    precondition(layout.focused == right && layout.focusedTab == .changes)
    let above = layout.split(right, .top, tab: .changes)!
    precondition(layout.tiles.map(\.id) == [0, above, right])
    layout.focusedTab = .files
    precondition(layout.tiles.first { $0.id == above }?.tab == .files)
    layout.move(0, to: right, .bottom)
    precondition(layout.tiles.map(\.id) == [above, right, 0] && layout.focused == 0)
    layout.resize([], to: 0.3)
    guard case .split(.vertical, let fraction, _, _) = layout.root else { preconditionFailure("root") }
    precondition(fraction == 0.3)
    layout.close(right)
    layout.close(above)
    precondition(layout.single && layout.tiles.map(\.id) == [0])
    layout.close(0)
    precondition(layout.single, "the last tile stays")
    precondition(PaneLayout.clamp(0.05, length: 600, minimum: 140) > 0.23 && PaneLayout.clamp(0.95, length: 600, minimum: 140) < 0.77)
    precondition(PaneLayout.clamp(0.9, length: 200, minimum: 140) == 0.5)
    precondition(PaneLayout.edges(for: CGSize(width: 320, height: 700)) == [.top, .bottom])
    precondition(PaneLayout.edges(for: CGSize(width: 560, height: 200)) == [.left, .right])
    precondition(PaneLayout.edges(for: CGSize(width: 300, height: 200)).isEmpty)
    // No room either way: the file opens in the tile itself.
    var narrow = PaneLayout(tab: .changes)
    precondition(narrow.place(at: 0, .right, size: CGSize(width: 300, height: 200)) == 0 && narrow.focusedTab == .files)
    precondition(narrow.place(at: 0, .right, size: CGSize(width: 320, height: 700)) == 1, "falls back to below")
    guard case .split(.vertical, _, _, _) = narrow.root else { preconditionFailure("split below") }
    precondition(DropZone.at(CGPoint(x: 300, y: 350), in: CGSize(width: 320, height: 700), allowed: [.top, .bottom]) == .middle)
    precondition(DropZone.at(CGPoint(x: 160, y: 680), in: CGSize(width: 320, height: 700), allowed: [.top, .bottom]) == .edge(.bottom))
    // A task's panel comes back as it was saved, tiles, focus and open files.
    var saved = PaneMemory(task: 7, stamp: PaneMemory.stamp(request: "Fix retry", workspace: "/w"), open: true, layout: narrow)
    precondition(saved.stamp != PaneMemory.stamp(request: "Fix retry", workspace: "/v"))
    saved.files = [1: PaneMemory.File(path: Array("src/a.ts".utf8), name: "src/a.ts")]
    let restored = try! JSONDecoder().decode(PaneMemory.self, from: JSONEncoder().encode(saved))
    precondition(restored == saved && restored.layout.tiles.map(\.id) == [0, 1] && restored.layout.focused == 1)
    let payload = try! JSONDecoder().decode(PaneDrag.self, from: JSONEncoder().encode(PaneDrag.file(path: [97], name: "a")))
    precondition(payload == .file(path: [97], name: "a"))
  }
  // The Files tab: folders before files, changed folders open, the green bar
  // on the lines a patch adds, and highlighting that keeps every character.
  static func checkFilesTab() {
    let entries = ["README.md", "src", "src/b.ts", "src/a", "src/a/z.ts", "Docs"].map { name in
      WorkspaceTree.Entry(
        path: Array(name.utf8), display_path: name,
        kind: ["src", "src/a", "Docs"].contains(name) ? .directory : .file)
    }
    let index = FileIndex(WorkspaceTree(entries: entries, truncated: false))
    let names = { (rows: [Int]) in rows.map { index.nodes[$0].entry.display_path } }
    precondition(names(index.visible(open: [])) == ["Docs", "src", "README.md"])
    let open = Set(FileIndex.ancestors(Array("src/a/z.ts".utf8)))
    precondition(open == [Array("src".utf8), Array("src/a".utf8)])
    precondition(names(index.visible(open: open)) == ["Docs", "src", "src/a", "src/a/z.ts", "src/b.ts", "README.md"])
    precondition(names(index.matching("Z.TS", limit: 10)) == ["src/a/z.ts"])
    let patch = "--- a/x\n+++ b/x\n@@ -1,3 +1,4 @@\n a\n-b\n+c\n+d\n e\n@@ -10,1 +11,2 @@\n f\n+g\n"
    precondition(addedLines(patch) == [2, 3, 12])
    let code = "let a = \"x // y\" // note\n/* one\ntwo */ return 42"
    let lines = Highlighter.lines(code, ext: "ts")
    precondition(lines.map { String($0.characters) } == code.components(separatedBy: "\n"))
    let colors = lines[0].runs.compactMap { run in run.foregroundColor.map { (String(lines[0][run.range].characters), $0) } }
    precondition(colors.map(\.0) == ["let", "\"x // y\"", "// note"])
    precondition(lines[1].runs.count == 1 && lines[2].runs.contains { String(lines[2][$0.range].characters) == "42" })
    precondition(Highlighter.lines("plain", ext: "txt")[0].runs.allSatisfy { $0.foregroundColor == nil })
    // Thread paths open relative to the workspace and never outside it.
    precondition(AppModel.relative("/w/src/a.ts", in: "/w") == "src/a.ts")
    precondition(AppModel.relative("./src/a.ts", in: "/w") == "src/a.ts")
    precondition(AppModel.relative("/other/a.ts", in: "/w") == nil && AppModel.relative("/w", in: "/w") == nil)
    precondition(AppModel.relative("/wx/a.ts", in: "/w") == nil)
  }
  static func main() async throws {
    if CommandLine.arguments.contains("--scroll") { return }
    checkObservationAndRowState()
    checkPaneDragStorage()
    precondition(AccountRow.caveat(CLICompatibility(
      status: .testedVersion, tested_versions: ["1.4.7"], unverified: ["Antigravity terminal sandbox"]))
      == "Your Antigravity terminal sandbox is off in \(Product.name). \(Product.name)'s sandbox limits file writes, not network access or reads.")
    precondition(AccountRow.caveat(CLICompatibility(
      status: .testedVersion, tested_versions: ["2.1.305"], unverified: [])) == nil)
    precondition(ApprovalCard.reason(fixtureJSON(
      #"{"input":{"command":"git push","description":"Push the branch","dangerouslyDisableSandbox":true}}"#))
      == "Runs outside Claude Code's sandbox. Push the branch")
    precondition(ApprovalCard.reason(fixtureJSON(#"{"input":{"description":"List files"}}"#)) == "List files")
    let visibility = "\(Product.name) conversations may appear in the Codex app. Personal settings and conversation history are preserved."
    for checks in [[], ["Codex desktop visibility"], ["Codex desktop visibility", "Codex source metadata"], ["durable hidden threads"]] {
      let hint = checks.contains("Codex source metadata") || checks.contains("durable hidden threads")
        ? "\nThis CLI hasn't confirmed support for \(Product.name)'s visibility hint." : ""
      precondition(AccountRow.caveat(CLICompatibility(
        status: .testedVersion, tested_versions: ["0.159.2"], unverified: checks), provider: "codex") == visibility + hint)
    }

    checkProviderMetadata()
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
    checkUsageWithoutDuration()
    checkNewDraft()
    checkThreadDoesNotWaitForExecution()
    checkQueuedMessageEdits()
    checkCrewDeletion()
    checkCrewChoiceSurvivesEdit()
    checkStartupRecovery()
    checkSettingsFormFailures()
    checkAccountRenameAndRemoval()
    checkAccountCredits()
    checkTaskAccountLabels()
    checkSpeedLines()
    checkOlderTaskPages()
    try checkTaskPullRequests()
    checkQuestionAnswer()
    checkRoleQuestionChoice()
    checkTaskAlerts()
    checkNotificationPreferences()
    try await checkNotificationNavigation()
    checkCreateTaskDrafts()
    checkTrashWhileDetached()
    checkInvalidReplyPreservesState()
    checkAnswerReceiptAfterQuestionChanges()
    checkUnboundReceiptWhenQuestionAppears()
    checkExistingConnectionRecovery()
    try await checkChangeRefresh()
    try await checkGlobalRefresh()
    try await checkRefreshRecovery()
    try await checkAuxiliaryReadRecovery()
    try await checkStaleRecovery()
    try await checkCreationRefreshRecovery()
    try await checkCreationRetryAfterQuitCancel()
    checkHiddenSettings()
    checkUsageLimitOverlap()
    checkRecommendationUndo()
    checkElicitationAnswer()
    checkRoleQuestionDrafts()
    checkTaskTitle()
    checkFilesTab()
    checkPaneTiles()
    checkUsageRefresh()
    try await checkShutdownPreflight()
    print("Native model lifecycle checks passed")
    try await checkNativeBridge()
  }
}

private func checkNotificationNavigation() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("one"))
  model.displayedTask = 1
  model.detached()
  precondition(model.displayedTask == nil)
  // A click queued before reopening must open its target, not reattach task 1.
  model.openNotificationTask(99)
  precondition(native.count("open_task") == 0)
  model.shown()
  precondition(native.request("open_task")["task_id"].int == 99)
  native.reply("open_task", view("notification"))
  precondition(model.selected == 99 && model.control?.session == "notification")
  // A click during another request survives until that request finishes.
  model.openTask(2)
  model.openNotificationTask(100)
  native.reply("open_task", view("stale-two"))
  try await waitForRequest(native, "open_task")
  precondition(model.selected == 100 && model.busy && model.control == nil)
  precondition(native.request("open_task")["task_id"].int == 100)
  native.reply("open_task", view("hundred"))
  // Same-task clicks still emit selection so another screen can close.
  let revision = model.selectionRevision
  model.openNotificationTask(100)
  precondition(model.selectionRevision == revision + 1)
  native.reply("open_task", view("hundred-again"))
  // A click must wait for chained writes, such as adding a new role to a team.
  let teamJSON = fixtureJSON(#"""
    {"reference":{"id":1,"revision":1},"config":{"name":"T","instructions":"",
     "orchestrator":"lead","preferences":{"model":{"mode":"auto"},"effort":{"mode":"auto"}},"roles":[],
     "composition":"saved_team","runtime_models":null}}
    """#)
  let definition = RoleDefinition(model: nil, name: "New role", instructions: "")
  let definitionJSON = try JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(definition))
  var created = false
  model.createRole(definition, into: [fixtureDecode(ExecutionSnapshot.self, teamJSON)]) { _ in created = true }
  model.openNotificationTask(101)
  native.reply("create_role", .object([
    "reference": fixtureJSON(#"{"id":3,"revision":1}"#), "definition": definitionJSON]))
  precondition(created && native.count("update_role_team") == 1 && native.count("open_task") == 0)
  try await Task.sleep(for: .milliseconds(20))
  precondition(native.count("open_task") == 0)
  native.reply("update_role_team", teamJSON)
  try await waitForRequest(native, "open_task")
  precondition(native.request("open_task")["task_id"].int == 101)
  native.reply("open_task", view("after-writes"))
  // Startup delivery can arrive before the native host is ready.
  let startupNative = FakeNative()
  let startup = AppModel(native: startupNative)
  startup.open()
  startup.openNotificationTask(77)
  startup.shown()
  startupNative.reply("open", fixtureHome())
  precondition(startupNative.request("open_task")["task_id"].int == 77)
  startupNative.reply("open_task", view("startup"))
}

private func checkNotificationPreferences() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.open()
  native.reply("open", fixtureHome())
  let preferences = NotificationPreferences(response_needed: .off, completed: .sound, failed: .silent)
  model.setNotifications(preferences)
  precondition(native.request("set_notifications")["notifications"]["completed"].text == "sound")
  guard case .object(var saved) = fixtureHome() else { preconditionFailure() }
  saved["notifications"] = fixtureJSON(#"{"response_needed":"off","completed":"sound","failed":"silent"}"#)
  native.reply("set_notifications", .object(saved))
  precondition(model.home?.notifications == preferences)
}

private func checkAccountCredits() {
  let native = FakeNative()
  let model = AppModel(native: native)
  guard case .object(var fields) = fixtureHome() else { preconditionFailure() }
  fields["policy"] = fixtureJSON(#"{"revision":"credits","models":[],"windows":[],"account_credits":{"codex":{"work":true,"personal":false},"claude":{"work":false}}}"#)
  model.home = fixtureDecode(HomeReply.self, .object(fields))
  model.setAccountCredits("codex", account: "personal", true)
  let request = native.request("set_account_credits")
  precondition(request["provider"].text == "codex" && request["account"].text == "personal")
  precondition(request["allowed"] == .bool(true))
  // A pending or rejected change must not optimistically enable spending.
  precondition(model.home?.policy.allowsCredits(provider: "codex", account: "personal") == false)
  native.reply("set_account_credits", error: "Account unavailable")
  precondition(model.home?.policy.allowsCredits(provider: "codex", account: "personal") == false)
  precondition(model.home?.policy.allowsCredits(provider: "codex", account: "work") == true)
  model.setAccountCredits("codex", account: "personal", true)
  fields["policy"] = fixtureJSON(#"{"revision":"updated","models":[],"windows":[],"account_credits":{"codex":{"work":true,"personal":true},"claude":{"work":false}}}"#)
  native.reply("set_account_credits", .object(fields))
  precondition(model.home?.policy.allowsCredits(provider: "codex", account: "personal") == true)
  precondition(model.home?.policy.allowsCredits(provider: "codex", account: "work") == true)
  precondition(model.home?.policy.allowsCredits(provider: "claude", account: "work") == false)
  precondition(model.home?.policy.allowsCredits(provider: "codex", account: "new") == false)
}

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

// New provider IDs retain their usage in settings and the sidebar even before
// Rust knows their duration. Credit meters do not become subscription gauges.
private func checkUsageWithoutDuration() {
  let model = AppModel(native: FakeNative())
  guard case .object(var fields) = fixtureHome() else { preconditionFailure() }
  fields["catalog"] = fixtureJSON(#"[{"model":{"provider":"anthropic","account":"a","product":"claude-code","model":"claude"}}]"#)
  fields["usage"] = fixtureJSON(#"""
    [{"provider":"anthropic","account":"a","windows":[
      {"product":"claude-code","window":"provider_new","duration_minutes":null,"used_percent":15,"resets_ms":100,"observed_ms":1},
      {"product":"claude-code","window":"short","duration_minutes":300,"used_percent":10,"resets_ms":100,"observed_ms":1},
      {"product":"claude-code","window":"extra_usage","duration_minutes":null,"used_percent":25,"resets_ms":100,"observed_ms":1},
      {"product":"claude-code","window":"other_account_window","duration_minutes":null,"used_percent":30,"resets_ms":100,"observed_ms":1}]}]
    """#)
  fields["policy"] = fixtureJSON(#"""
    {"revision":"fixture","models":[],"windows":[
      {"provider":"anthropic","account":"a","product":"claude-code","window":"provider_new","duration_minutes":null,"percent":90},
      {"provider":"anthropic","account":"b","product":"claude-code","window":"other_account_window","duration_minutes":null,"percent":90}]}
    """#)
  model.home = fixtureDecode(HomeReply.self, .object(fields))
  let usage = model.activeUsage[0]
  precondition(model.sharedWindows(usage).map(\.window) == ["short", "provider_new"])
  let windows = model.accountWindows(provider: "anthropic", account: "a")
  precondition(windows.map(\.window) == ["short", "provider_new"])
  let added = windows[1]
  precondition(added.label == "provider_new" && added.used == 15 && added.cap == 90)
  precondition(usage.windows.count == 4, "The popover keeps all observed meters")
}

// A limit answer carries the current question revision and selected effort.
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
    {"reference":{"id":1,"revision":1},"config":{"name":"T","instructions":"",
     "orchestrator":"lead","preferences":{"model":{"mode":"auto"},"effort":{"mode":"auto"}},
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

// Usage screens read again only what is old, or everything when asked, and
// never mark the model busy.
private func checkUsageRefresh() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  let now = Int64(Date().timeIntervalSince1970 * 1000)
  func usage(_ account: String, _ observed: Int64) -> ProviderUsage {
    fixtureDecode(ProviderUsage.self, fixtureJSON("""
      {"provider":"openai","account":"\(account)","windows":[{"product":"codex","window":"primary",
       "duration_minutes":300,"used_percent":10,"resets_ms":\(now + 3_600_000),"observed_ms":\(observed)}]}
      """))
  }
  var schedule = UsageReadSchedule()
  let key = UsageAccount(provider: "openai", account: "old")
  schedule.begin(key, now: Double(now))
  precondition(schedule.due(key, observed: now - 600_000, now: Double(now) + 299_999) > Double(now) + 299_999)
  precondition(schedule.due(key, observed: now - 600_000, now: Double(now) + 300_000) == Double(now) + 300_000)
  let fresh = usage("fresh", now), old = usage("old", now - 10 * 60 * 1000)
  model.refreshUsage([fresh, old])
  precondition(native.count("refresh_usage") == 1 && !model.busy)
  precondition(native.request("refresh_usage")["account"].text == "old")
  // Asked once, an account is not asked again while its read is pending.
  model.refreshUsage([old], force: true)
  precondition(native.count("refresh_usage") == 1)
  model.refreshUsage([fresh], force: true)
  precondition(native.count("refresh_usage") == 2)
  native.reply("refresh_usage", error: "The CLI did not respond.")
  model.refreshUsage([old])
  precondition(native.count("refresh_usage") == 1)
  model.refreshUsage([old], force: true)
  precondition(native.count("refresh_usage") == 2)
}

// A request written with markdown sections is named by its first line of prose.
private func checkTaskTitle() {
  precondition("## 목표\n작업 하나가 연 PR을 모두 보관한다.\n\n## 할 일".taskTitle == "작업 하나가 연 PR을 모두 보관한다.")
  precondition("\n  결제 재시도 막기  \n자세히".taskTitle == "결제 재시도 막기")
  precondition("# Release notes\n## Draft".taskTitle == "Release notes")
  precondition("#123 회귀 확인".taskTitle == "#123 회귀 확인")
}

// Unsent role questions follow the task, without retaining its loaded history.
private func checkRoleQuestionDrafts() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("first"))
  model.draft = "Main message draft"
  model.thread.row("branch-2").questionDraft = "First task question"
  model.thread.row("branch-3").questionDraft = "Earlier role question"
  model.openTask(2)
  native.reply("open_task", view("second"))
  precondition(model.thread.row("branch-2").questionDraft.isEmpty,
    "Matching row IDs in different tasks do not share question drafts")
  model.thread.row("branch-2").questionDraft = "Second task question"
  model.openTask(1)
  native.reply("open_task", view("first-again"))
  precondition(model.draft == "Main message draft")
  precondition(model.thread.row("branch-2").questionDraft == "First task question",
    "A role question draft survives navigating to another task and back")
  // The earlier row need not be in the newly loaded page to keep its draft.
  model.thread.row("branch-2").questionDraft = ""
  model.openTask(2)
  native.reply("open_task", view("second-again"))
  precondition(model.thread.row("branch-2").questionDraft == "Second task question")
  model.openTask(1)
  native.reply("open_task", view("first-third"))
  precondition(model.thread.row("branch-2").questionDraft.isEmpty,
    "Clearing a draft does not restore an older cached value")
  precondition(model.thread.row("branch-3").questionDraft == "Earlier role question")
  model.openTask(1)
  native.reply("open_task", view("reattached"))
  precondition(model.thread.row("branch-3").questionDraft == "Earlier role question",
    "Reattaching the same task preserves unsent role questions")
  guard case .object(var control) = fixtureControl("reattached") else { preconditionFailure() }
  control["can_ask_role"] = .bool(true)
  model.control = try! JSONDecoder().decode(ControlSnapshot.self, from: JSONEncoder().encode(JSON.object(control)))
  model.askRole(3, text: "Earlier role question")
  native.reply("action", error: "Question was not accepted")
  precondition(model.thread.row("branch-3").questionDraft == "Earlier role question",
    "A failed question keeps its draft for retry")
  model.askRole(3, text: "Earlier role question")
  native.reply("action", .object(["control": .object(control)]))
  model.openTask(2)
  native.reply("open_task", view("after-send"))
  model.openTask(1)
  native.reply("open_task", view("sent"))
  precondition(model.thread.row("branch-3").questionDraft.isEmpty,
    "An accepted question does not reappear as an unsent draft")
  model.control = try! JSONDecoder().decode(ControlSnapshot.self, from: JSONEncoder().encode(JSON.object(control)))
  model.thread.row("branch-3").questionDraft = "Accepted while hidden"
  model.askRole(3, text: "Accepted while hidden")
  model.detached()
  native.reply("action", .object(["control": .object(control)]))
  model.shown()
  native.reply("open_task", view("shown-after-send"))
  precondition(model.thread.row("branch-3").questionDraft.isEmpty,
    "A question accepted while the window is closed does not return as a draft")
  model.thread.row("branch-3").questionDraft = "Discard on trash"
  model.trashTask(1)
  native.reply("trash_task", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("restored"))
  precondition(model.thread.row("branch-3").questionDraft.isEmpty,
    "Trashing a task clears its role questions together with its message draft")
}

// An MCP form answer goes to its prompt; declining never carries what was typed.
private func checkElicitationAnswer() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  guard case .object(var fields) = view("elicit"), case .object(var control) = fields["control"] else {
    preconditionFailure()
  }
  control["pending"] = fixtureJSON(#"""
    {"id":9,"kind":"mcp_elicitation","detail":{"params":{"mode":"form","message":"Pick","requestedSchema":
     {"type":"object","required":["name"],"properties":{"name":{"type":"string"}}}}}}
    """#)
  fields["control"] = .object(control)
  native.reply("open_task", .object(fields))
  let prompt = model.control!.pending!
  let draft = model.elicitationDraft(task: 1, prompt: prompt)
  draft.values["name"] = .text("보존할 입력 QA")
  draft.opened = true
  model.openTask(2)
  native.reply("open_task", view("other"))
  let otherDraft = model.elicitationDraft(task: 2, prompt: prompt)
  precondition(otherDraft !== draft && otherDraft.values.isEmpty && !otherDraft.opened)
  model.openTask(1)
  native.reply("open_task", .object(fields))
  precondition(model.elicitationDraft(task: 1, prompt: prompt) === draft)
  precondition(draft.values["name"] == .text("보존할 입력 QA") && draft.opened)
  let typed: JSON = .object(["name": .string("\(Product.name)")])
  model.action(.respondElicitation(.decline, typed))
  let declined = native.request("action")["action"]
  precondition(declined["action"].text == "respond_elicitation" && declined["request_id"].int == 9)
  precondition(declined["decision"].text == "decline" && declined["content"] == .null)
  native.reply("action", error: "local fixture response")
  model.action(.respondElicitation(.accept, typed))
  let accepted = native.request("action")["action"]
  precondition(accepted["decision"].text == "accept" && accepted["content"] == typed)
  native.reply("action", error: "retryable transport failure")
  precondition(model.elicitationDraft(task: 1, prompt: prompt) === draft)
  model.control = try! JSONDecoder().decode(ControlSnapshot.self, from: JSONEncoder().encode(view("finished")["control"]))
  precondition(model.elicitationDraft(task: 1, prompt: prompt) !== draft)
}

// The trunk waits for the task's execution snapshot, which names the Lead, so
// Lead chapters never draw as branches first. A failed snapshot read still
// shows the trunk.
private func checkThreadDoesNotWaitForExecution() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  func opened(_ session: String) -> JSON {
    guard case .object(var fields) = view(session) else { preconditionFailure() }
    guard case .object(let request) = fixtureThreadItem(1, text: "Task request") else { preconditionFailure() }
    fields["thread"] = fixtureThread([.object(request)], seq: 1)
    return .object(fields)
  }
  model.openTask(1)
  native.reply("open_task", opened("t"))
  precondition(!model.trunk.isEmpty)
  native.reply("task_execution", fixtureJSON(#"""
    {"reference":{"id":1,"revision":1},"config":{"name":"T","instructions":"",
     "orchestrator":"lead","preferences":{"model":{"mode":"auto"},"effort":{"mode":"auto"}},"roles":[],
     "composition":"saved_team","runtime_models":null}}
    """#))
  precondition(!model.trunk.isEmpty)
  model.openTask(2)
  native.reply("open_task", opened("u"))
  precondition(!model.trunk.isEmpty)
  native.reply("task_execution", error: "snapshot unavailable")
  precondition(!model.trunk.isEmpty)
}

// "새 작업" starts a fresh draft from anywhere and keeps the previous one for a
// single restore. An empty draft never replaces a kept one.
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

private func checkTaskAlerts() {
  func row(_ id: Int, _ status: String) -> TaskNotificationState {
    fixtureDecode(TaskNotificationState.self, fixtureJSON(#"{"id":\#(id),"request":"Task \#(id)\nmore","title":null,"status":\#(status)}"#))
  }
  let running = "null"
  let question = #"{"kind":"response_needed","reason":"question","detail":"Keep the label?","resets_ms":null}"#
  let done = #"{"kind":"done","reason":"completed","detail":null,"resets_ms":null}"#
  let error = #"{"kind":"stopped","reason":"error","detail":null,"resets_ms":null}"#
  for (reason, message) in [
    ("workspace_changed", "Review the changed files and choose Use current files"),
    ("queued", "Queued messages are ready. Choose Run.")
  ] {
    let status = row(1, #"{"kind":"response_needed","reason":"\#(reason)","detail":null,"resets_ms":null}"#).status!
    precondition(TaskAlerts.body(status) == message)
  }
  let defaults = NotificationPreferences(response_needed: .sound, completed: .silent, failed: .silent)
  var alerts = TaskAlerts()
  func update(_ rows: [TaskNotificationState], _ preferences: NotificationPreferences? = nil,
              showing: Int64? = nil, active: Bool = false) -> [TaskAlerts.Alert] {
    alerts.update(rows, preferences: preferences ?? defaults, showing: showing, active: active)
  }
  // Global snapshots include the oldest task even after 50 newer rows exist.
  let newer = (2...55).map { row($0, running) }
  precondition(update([row(1, running)] + newer).isEmpty)
  let asked = update([row(1, question)] + newer)
  precondition(asked == [TaskAlerts.Alert(task: 1, title: "Task 1", body: "Question: Keep the label?", sound: true)])
  precondition(update([row(1, question)] + newer).isEmpty)
  precondition(update([row(1, done), row(2, done)], showing: 1, active: true)
    == [TaskAlerts.Alert(task: 2, title: "Task 2", body: "Finished", sound: false)])
  precondition(update([row(1, done), row(2, done)]).isEmpty)
  // Every category supports each delivery mode; muted transitions are consumed.
  for mode in [NotificationPreferences.Delivery.off, .silent, .sound] {
    let preferences = NotificationPreferences(response_needed: mode, completed: mode, failed: mode)
    for state in [question, done, error] {
      _ = update([row(1, running)], preferences)
      let result = update([row(1, state)], preferences)
      precondition(result.count == (mode == .off ? 0 : 1))
      if let alert = result.first { precondition(alert.sound == (mode == .sound)) }
      precondition(update([row(1, state)], defaults).isEmpty)
    }
  }
  // A disabled completion must not silence attention/error categories.
  let mixed = NotificationPreferences(response_needed: .sound, completed: .off, failed: .silent)
  _ = update([row(1, running), row(2, running), row(3, running)], mixed)
  let result = update([row(1, question), row(2, done), row(3, error)], mixed)
  precondition(result.map(\.task) == [1, 3] && result.map(\.sound) == [true, false])
  // Enabling must also consume a transition whose muted Home update was coalesced.
  let muted = NotificationPreferences(response_needed: .off, completed: .off, failed: .off)
  _ = update([row(1, running)], muted)
  precondition(update([row(1, question)], defaults).isEmpty)
  _ = update([row(1, running)])
  precondition(update([row(1, question)]).count == 1)
  // Waiting for a usage reset notifies, and so does continuing after it.
  let waiting = #"{"kind":"waiting","reason":"reset","detail":null,"resets_ms":1893456000000}"#
  let resumed = #"{"kind":"running","reason":null,"detail":null,"resets_ms":null}"#
  _ = update([row(4, running)])
  precondition(update([row(4, waiting)]).first?.body.hasPrefix("Reached a usage limit. Continues after") == true)
  precondition(update([row(4, resumed)]).first?.body == "Continued after the usage reset")
  precondition(update([row(4, running)]).isEmpty)
  // Trash/removal forgets the baseline; restoration and restart do not replay history.
  precondition(update([]).isEmpty)
  precondition(update([row(1, done)]).isEmpty)
  var restarted = TaskAlerts()
  precondition(restarted.update([row(1, error)], preferences: defaults, showing: nil, active: false).isEmpty)
}

private func checkRoleQuestionChoice() {
  let native = FakeNative()
  let model = AppModel(native: native)
  let text = "Which approach?"
  let choices = fixtureJSON(#"[{"label":"Keep","description":"Keep current files","recommended":true},{"label":"Review","description":"Review once more","recommended":false}]"#)
  let changedChoices = fixtureJSON(#"[{"label":"Keep","description":"Keep current files","recommended":true},{"label":"Review","description":"Review the new evidence","recommended":false}]"#)
  func snapshot(_ revision: Int64, id: String = "question-lead-1", waiting: Bool = true,
    options: JSON? = nil, deleted: [String] = []) -> JSON {
    guard case .object(var reply) = view("choices"),
      case .object(var control) = fixtureControl("choices"),
      case .object(var thread) = fixtureThread() else { preconditionFailure() }
    control["question"] = waiting ? .string(text) : .null
    control["question_options"] = waiting ? options ?? choices : .array([])
    control["can_ask_role"] = .bool(waiting)
    control["running"] = .bool(!waiting)
    control["workflow_revision"] = .integer(revision)
    thread["head_revision"] = .integer(revision)
    thread["total"] = .integer(waiting ? 1 : 0)
    thread["deleted"] = .array(deleted.map(JSON.string))
    thread["items"] = waiting ? .array([.object([
      "id": .string(id), "ordinal": .integer(Int64.max), "revision": .integer(revision),
      "value": .object(["question": .object(["id": .string(id), "text": .string(text), "author": .null])]),
      "summary_text": .null, "render": fixtureThreadItem(0)["render"],
    ])]) : .array([])
    reply["control"] = .object(control)
    reply["thread"] = .object(thread)
    return .object(reply)
  }
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", snapshot(1))
  _ = NSApplication.shared
  let host = NSHostingView(rootView: TaskThread(model: model).transaction { $0.disablesAnimations = true })
  host.frame = NSRect(x: 0, y: 0, width: 700, height: 600)
  func render() {
    host.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.03))
    host.layoutSubtreeIfNeeded()
  }
  render()
  model.thread.row("question-lead-1").selectedChoice = 1
  render()
  for round in 0..<2 {
    let hidden = snapshot(Int64(2 + round * 2), waiting: false, deleted: ["question-lead-1"])
    model.askRole(2, text: "Explain the evidence")
    native.reply("action", .object(["control": hidden["control"]]))
    render()
    precondition(model.thread.row("question-lead-1").selectedChoice == 1,
      "Temporarily absent options do not clear the Lead's unsubmitted choice")
    if round == 0 {
      native.reply("poll", hidden)
      render()
      precondition(model.thread.entries["question-lead-1"] == nil)
      model.poll()
    }
    // The second answer finishes between polls, so deletion and restoration coalesce.
    native.reply("poll", snapshot(Int64(3 + round * 2)))
    render()
    precondition(model.thread.row("question-lead-1").selectedChoice == 1,
      "The same Lead question keeps its choice after each role answer")
  }
  precondition(native.sent.filter { $0["op"].text == "action" }.allSatisfy { $0["action"]["action"].text == "ask_role" },
    "Restoring a choice never submits it")
  model.poll()
  native.reply("poll", snapshot(6, options: changedChoices))
  render()
  precondition(model.thread.row("question-lead-1").selectedChoice == nil,
    "Changed choice evidence clears an unsubmitted selection")
  model.thread.row("question-lead-1").selectedChoice = 1
  model.answer(model.control!.question_options[1])
  native.reply("action", .object(["control": snapshot(7, waiting: false)["control"]]))
  native.reply("poll", snapshot(8, id: "question-lead-3", options: changedChoices, deleted: ["question-lead-1"]))
  render()
  precondition(model.thread.row("question-lead-3").selectedChoice == nil,
    "A new Lead question starts unselected even when its text and options are identical")
  precondition(native.sent.filter { $0["op"].text == "action" && $0["action"]["action"].text == "message" }.count == 1,
    "Only the explicit answer submits the selected label")
  withExtendedLifetime(host) {}
}

private func checkQuestionAnswer() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  guard case .object(var fields) = view("one"), case .object(var control) = fields["control"]!
  else { preconditionFailure() }
  control["question"] = .string("Keep the old label?")
  control["workflow_revision"] = .integer(7)
  fields["control"] = .object(control)
  native.reply("open_task", .object(fields))
  model.draft = "Change it"
  model.sendMessage()
  let action = native.request("action")["action"]
  precondition(action["text"].text == "Change it" && action["reply_to"] == .integer(7))
  native.reply("action", .object(fields))
  precondition(model.draft.isEmpty)
  let option = QuestionOption(label: "Keep", description: "Keep the current label", recommended: true)
  model.draft = "Unsent thought"
  model.answer(option)
  let choice = native.request("action")["action"]
  precondition(choice["text"].text == option.label && choice["reply_to"] == .integer(7))
  native.reply("action", .object(fields))
  precondition(model.draft == "Unsent thought")
}

// The row names one PR: open over merged over closed, the newest within a state.
private func checkTaskPullRequests() throws {
  let model = AppModel(native: FakeNative())
  func row(_ prs: String) throws -> TaskRow {
    try JSONDecoder().decode(TaskRow.self, from: Data(#"{"id":1,"request":"Split","state":"Completed","prepared":true,"workspace":"/tmp","project":"/tmp","status":null,"title":null,"last_activity_ms":null,"pull_requests":[\#(prs)]}"#.utf8))
  }
  func pr(_ number: Int, _ state: String) -> String {
    #"{"number":\#(number),"url":"https://github.com/o/r/pull/\#(number)","state":"\#(state)","title":null,"additions":null,"deletions":null}"#
  }
  let none = try row("")
  precondition(model.pullRequests(none) == nil)
  let split = model.pullRequests(try row([pr(1, "merged"), pr(2, "open"), pr(3, "open")].joined(separator: ",")))
  precondition(split?.lead?.number == 3 && split?.all.count == 3 && split?.hasCard == true)
  let followUp = model.pullRequests(try row([pr(4, "closed"), pr(5, "merged")].joined(separator: ",")))
  precondition(followUp?.lead?.number == 5)
}

private func checkOlderTaskPages() {
  let native = FakeNative()
  let model = AppModel(native: native)
  func row(_ id: Int, chat: Bool = false) -> JSON {
    let path = chat ? "/data/chats/task-\(id)" : "/dev/app"
    return fixtureJSON(#"{"id":\#(id),"request":"Task \#(id)","state":"Ready","prepared":true,"workspace":"\#(path)","project":"\#(path)","status":null,"title":null,"last_activity_ms":null,"pull_requests":[]}"#)
  }
  func page(_ ids: ClosedRange<Int>, chats: [Int] = [], next: Int?) -> JSON {
    guard case .object(var fields) = fixtureHome(tasks: ids.reversed().map { row($0) }) else { preconditionFailure() }
    fields["chats"] = .array(chats.map { row($0, chat: true) })
    fields["next_before"] = next.map { .integer(Int64($0)) } ?? .null
    return .object(fields)
  }
  model.shown()
  model.open()
  // A full first page may have more behind it.
  native.reply("open", page(51...100, next: 51))
  precondition(model.hasOlderTasks && model.taskRows.count == 50)
  model.loadOlderTasks()
  precondition(native.request("home")["before"] == .integer(51))
  native.reply("home", page(43...50, chats: [42], next: 42))
  precondition(model.taskRows.count == 59 && model.isChat(42) && !model.hasOlderTasks)
  // Refreshing the first page keeps the older rows.
  model.refreshHome()
  native.reply("home", page(51...100, next: 51))
  precondition(model.taskRows.count == 59 && model.taskRows.last?.id == 42)
}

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

private func checkSpeedLines() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  // A Lead conversation that repeats Standard across attempts reads as one counted line.
  func attempt(_ id: Int, _ count: Int) -> String {
    let standard = #"{"source_id":"s","model":"m","applied":"standard","reason":null,"billing":null,"estimated_cost":null}"#
    return #"{"submitted_turns":1,"speed_observations":[\#(Array(repeating: standard, count: count).joined(separator: ","))],"attempt":{"id":\#(id),"assignment":{"role":"orchestrator","model":{"provider":"anthropic","account":"a","product":"claude-code","model":"m"},"billing":"Subscription","selection":null},"ended_ms":1,"outcome":null,"stop":null},"usage":[]}"#
  }
  native.reply("open_task", view("one", report: fixtureJSON(#"{"attempts":[\#(attempt(1, 46)),\#(attempt(2, 4))],"tokens":[]}"#)))
  let lines = model.report?.rows.first?.speedLines
  precondition(lines?.count == 1 && lines?.first?.requests == 50 && lines?.first?.observation.applied == .standard)
}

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

private func checkCrewDeletion() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  func team(_ id: Int) -> String {
    #"{"kind":"team","value":{"reference":{"id":\#(id),"revision":4},"config":{"name":"T\#(id)","instructions":"","orchestrator":"lead","preferences":{"model":{"mode":"auto"},"effort":{"mode":"auto"}},"roles":[],"composition":"saved_team","runtime_models":null}}}"#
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

// A chosen crew stays chosen when its roles change, and a new task uses the
// revision the reloaded crew list reports.
private func checkCrewChoiceSurvivesEdit() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  func crews(_ revision: Int) -> JSON {
    fixtureJSON(#"{"crews":[{"kind":"team","value":{"reference":{"id":1,"revision":\#(revision)},"config":{"name":"Default","instructions":"","permission_contract":"per_call","orchestrator":"lead","preferences":{"model":{"mode":"auto"},"effort":{"mode":"auto"}},"roles":[],"composition":"saved_team","runtime_models":null}}}],"models":[],"default_team":{"id":1,"revision":\#(revision)}}"#)
  }
  model.loadCrews()
  native.reply("crews", crews(1))
  model.newChoice = .team(1)
  model.loadCrews()
  native.reply("crews", crews(2))
  precondition(model.newChoice == .team(1))
  precondition(model.crewReference(1) == ExecutionReference(id: 1, revision: 2))

  // Saving a pick as a crew hands the new crew back so the composer can choose it.
  var saved: Int64?
  model.createCrew(name: "Docs", bindings: []) { saved = $0.reference.id }
  precondition(native.request("create_role_team")["name"].text == "Docs")
  native.reply("create_role_team", fixtureJSON(#"{"reference":{"id":7,"revision":1},"config":{"name":"Docs","instructions":"","permission_contract":"per_call","orchestrator":"lead","preferences":{"model":{"mode":"auto"},"effort":{"mode":"auto"}},"roles":[],"composition":"saved_team","runtime_models":null}}"#))
  precondition(saved == 7)
}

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

private func checkInvalidReplyPreservesState() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  var good = view("one")
  guard case .object(var fields) = good else { preconditionFailure() }
  fields["thread"] = fixtureThread([fixtureThreadItem(1)], seq: 1)
  good = .object(fields)
  native.reply("open_task", good)
  let control = model.control
  let events = model.thread.items
  model.draft = "keep my input"
  model.poll()
  fields["control"] = fixtureControl("must-not-apply")
  fields["thread"] = .object(["entries": .array([])])
  native.reply("poll", .object(fields))
  precondition(!model.connected && !model.canAct && model.error != nil)
  precondition(model.control == control && model.thread.items == events && model.thread.headRevision == 1)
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

private func checkChangeRefresh() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("one"))
  // Initial catch-up and a burst share one read, rather than one per event.
  for _ in 0..<1000 { native.changeHandler?(.task) }
  try await Task.sleep(nanoseconds: 200_000_000)
  precondition(native.pending.filter { $0.request["op"].text == "poll" }.count == 1)
  for _ in 0..<1000 { native.changeHandler?(.task) }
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
  native.changeHandler?(.task)
  try await Task.sleep(nanoseconds: 150_000_000)
  precondition(!native.pending.contains { $0.request["op"].text == "poll" })
  native.reply("action", view("one"))
  native.reply("poll", view("one"))
  model.poll()
  model.detached()
  precondition(native.changeHandler != nil)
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

private func waitForRequest(_ native: FakeNative, _ op: String, file: StaticString = #file, line: UInt = #line) async throws {
  let deadline = ContinuousClock.now + .seconds(3)
  while native.count(op) == 0 && ContinuousClock.now < deadline {
    try await Task.sleep(for: .milliseconds(10))
  }
  precondition(native.count(op) == 1, "Expected one outstanding \(op) request", file: file, line: line)
}

private func stopFixture(_ model: AppModel, _ native: FakeNative) {
  model.shutdown { success in precondition(success) }
  native.reply("shutdown", .object(["stopped": .bool(true)]))
}

private func checkGlobalRefresh() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  try await waitForRequest(native, "home")
  native.reply("home", fixtureHome())
  native.reply("storage", fixtureStorage())
  precondition(model.selected == nil && native.count("poll") == 0)
  model.detached()
  native.reply("detach", .object(["detached": .bool(true)]))
  precondition(native.changeHandler != nil)

  guard case .object(var changed) = fixtureHome(tasks: [fixtureJSON(#"{"id":2,"request":"Background task","state":"Waiting","prepared":true,"workspace":"/tmp","project":"/tmp","status":{"kind":"response_needed","reason":"question"},"title":null,"last_activity_ms":12,"pull_requests":[]}"#)]) else { preconditionFailure() }
  changed["response_needed"] = .integer(3)
  changed["usage"] = fixtureJSON(#"[{"provider":"openai","account":"a","plan":"pro","windows":[{"product":"codex","window":"300m","duration_minutes":300,"used_percent":81,"resets_ms":100,"observed_ms":12}]}]"#)
  changed["connection"] = fixtureJSON(#"{"provider":"codex","stage":"connected","stages":["checking_login","connected"],"inheritance":[]}"#)
  for _ in 0..<1000 { native.changeHandler?(.home) }
  try await waitForRequest(native, "home")
  native.changeHandler?(.home)
  native.reply("home", .object(changed))
  precondition(model.home?.response_needed == 3 && model.taskRows.first?.id == 2)
  precondition(model.home?.usage.first?.windows.first?.used_percent == 81)
  precondition(model.home?.connection?.stage == .connected)
  try await waitForRequest(native, "home")
  native.reply("home", .object(changed))
  try await Task.sleep(for: .milliseconds(200))
  precondition(native.count("home") == 0 && native.sentCount("poll") == 0)

  // A final failed read must recover even if no further write produces a hint.
  native.changeHandler?(.home)
  try await waitForRequest(native, "home")
  native.reply("home", error: "database temporarily unavailable")
  try await Task.sleep(for: .milliseconds(150))
  precondition(native.count("home") == 0 && model.home?.response_needed == 3)
  try await waitForRequest(native, "home")
  changed["response_needed"] = .integer(4)
  native.reply("home", .object(changed))
  precondition(model.home?.response_needed == 4)
  native.changeHandler?(.storage)
  try await waitForRequest(native, "storage")
  native.reply("storage", fixtureJSON(#"{"bytes":123,"measured_ms":12,"error":null}"#))
  precondition(model.storage?.bytes == 123 && native.count("home") == 0)

  model.shown()
  native.reply("home", .object(changed))
  model.openTask(1)
  native.reply("open_task", view("scope"))
  native.changeHandler?(.task)
  try await waitForRequest(native, "poll")
  native.reply("poll", view("scope"))
  if native.count("home") > 0 { native.reply("home", .object(changed)) }
  if native.count("storage") > 0 { native.reply("storage", fixtureStorage()) }
  try await Task.sleep(for: .milliseconds(200))
  let homeReads = native.sentCount("home")
  for _ in 0..<1000 { native.changeHandler?(.task) }
  try await waitForRequest(native, "poll")
  native.reply("poll", view("scope"))
  try await Task.sleep(for: .milliseconds(200))
  precondition(native.sentCount("home") == homeReads && native.count("poll") == 0)
  stopFixture(model, native)
}

private func checkRefreshRecovery() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  guard case .object(var initial) = view("old") else { preconditionFailure() }
  initial["thread"] = fixtureThread([fixtureThreadItem(1, text: "Saved progress")], seq: 1)
  native.reply("open_task", .object(initial))
  model.draft = "Preserve this message"
  model.sendMessage()
  let receipt = native.request("action")["action"]["message_id"]
  native.reply("action", error: "Reply lost after message receipt")
  model.poll()
  let cursor = native.request("poll")["cursor"]
  native.reply("poll", error: "Reopen the task view")
  precondition(!model.connected && model.thread.headRevision == 1)
  try await Task.sleep(for: .milliseconds(150))
  precondition(native.count("open_task") == 0)
  try await waitForRequest(native, "open_task")
  precondition(native.request("open_task")["task_id"] == .integer(1))
  native.reply("open_task", view("renewed"))
  precondition(model.connected && model.control?.session == "renewed")
  precondition(model.thread.headRevision == 1 && model.thread.items.first?.value == .notice(id: "event-1", text: "Saved progress"))
  precondition(model.draft == "Preserve this message")
  precondition(native.sentCount("action") == 1 && native.sentCount("prepare_task") == 0)
  try await waitForRequest(native, "poll")
  precondition(native.request("poll")["cursor"] == cursor)
  precondition(native.request("poll")["session"].text == "renewed")
  initial["control"] = fixtureControl("renewed")
  native.reply("poll", .object(initial))
  model.sendMessage()
  precondition(native.request("action")["action"]["message_id"] == receipt)
  native.reply("action", view("renewed"))
  precondition(model.draft.isEmpty)
  stopFixture(model, native)
}

private func checkStaleRecovery() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("first"))
  model.poll()
  native.reply("poll", error: "temporary failure")
  try await waitForRequest(native, "open_task")
  model.openTask(2)
  precondition(native.count("open_task") == 2)
  native.reply("open_task", view("stale-retry"))
  precondition(model.selected == 2 && model.control == nil && !model.connected)
  native.reply("open_task", view("second"))
  model.poll()
  native.reply("poll", error: "temporary failure")
  try await waitForRequest(native, "open_task")
  model.detached()
  native.reply("open_task", view("hidden-retry"))
  precondition(model.control?.session == "second" && !model.connected)
  native.reply("detach", .object(["detached": .bool(true)]))
  let reads = native.sentCount("open_task")
  try await Task.sleep(for: .milliseconds(600))
  precondition(native.sentCount("open_task") == reads)
  stopFixture(model, native)
}

private func checkAuxiliaryReadRecovery() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  guard case .object(var initial) = view("auxiliary") else { preconditionFailure() }
  initial["thread"] = fixtureThread([fixtureThreadItem(1, text: "Preserved progress")], seq: 1)
  native.reply("open_task", .object(initial))
  native.reply("task_execution", error: "Temporary execution snapshot read failure")
  native.reply("diff", error: "The workspace writer has not released its lock")
  precondition(model.connected && model.changes == nil && model.taskCrew == nil)
  try await Task.sleep(for: .milliseconds(150))
  precondition(native.count("task_execution") == 0 && native.count("diff") == 0)
  // No new chapter or native notification is required to recover these panes.
  try await waitForRequest(native, "task_execution")
  try await waitForRequest(native, "diff")
  let execution = fixtureJSON(#"""
    {"reference":{"id":1,"revision":1},"config":{"name":"Recovered crew","instructions":"",
     "orchestrator":"lead","preferences":{"model":{"mode":"auto"},"effort":{"mode":"auto"}},
     "roles":[{"id":"writing","definition":null,"name":"Writing","instructions":"","conversation":null,
       "kind":null,"symbol":"sparkles","required":false,"inherits_role_model":true,"inherits_role_effort":true,
       "effort_requires_selection":false,"execution":{"model":null,"effort":null}}],
     "composition":"saved_team","runtime_models":null}}
    """#)
  let diff = fixtureJSON(#"""
    {"location":{"mode":"current","project":"/tmp","path":"/tmp"},"baseline_available":true,
     "files":[{"path":[97],"display_path":"a","status":"modified","additions":1,"deletions":0,"patch":null,"patch_omitted":true}]}
    """#)
  native.reply("task_execution", execution)
  native.reply("diff", diff)
  precondition(model.taskCrew?.name == "Recovered crew" && model.roleLabel("writing").name == "Writing")
  precondition(model.changes?.files.first?.display_path == "a")
  precondition(model.thread.headRevision == 1 && model.thread.items.first?.value == .notice(id: "event-1", text: "Preserved progress"))
  precondition(native.sentCount("action") == 0 && native.sentCount("open_task") == 1)
  try await Task.sleep(for: .milliseconds(200))
  precondition(native.count("task_execution") == 0 && native.count("diff") == 0)

  // A cancelled quit check reads the view again, which recreates the lost
  // auxiliary reads.
  model.openTask(2)
  native.reply("open_task", view("history-auxiliary"))
  precondition(native.count("task_execution") == 1 && native.count("diff") == 1)
  model.checkShutdown { result in
    guard case .success(let state) = result else { preconditionFailure() }
    precondition(state.needsConfirmation)
  }
  native.reply("task_execution", execution)
  native.reply("diff", diff)
  precondition(model.closing && model.taskCrew == nil && model.changes == nil)
  native.reply("shutdown_status", fixtureShutdownStatus(running: 1))
  model.cancelShutdownCheck()
  try await waitForRequest(native, "poll")
  native.reply("poll", view("history-auxiliary"))
  try await waitForRequest(native, "task_execution")
  try await waitForRequest(native, "diff")
  precondition(native.request("task_execution")["task_id"] == .integer(2))
  precondition(native.request("diff")["task_id"] == .integer(2))
  native.reply("task_execution", execution)
  native.reply("diff", diff)
  precondition(model.taskCrew?.name == "Recovered crew")
  precondition(model.changes?.files.first?.display_path == "a")
  precondition(native.sentCount("action") == 0 && native.sentCount("open_task") == 2)
  stopFixture(model, native)
}

private func checkUsageLimitOverlap() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.open()
  native.reply("open", fixtureHome())
  let first = [(provider: "openai", account: "first" as String?, limits: ["300m": 80.0])]
  let second = [(provider: "openai", account: "second" as String?, limits: ["300m": 70.0])]
  model.setLimits(first)
  model.setLimits(second)
  precondition(native.sentCount("set_limits") == 1 && model.busy)
  precondition(model.error == "Usage cap wasn't saved. Another request is in progress. Try again.")
  native.reply("set_limits", error: "Fixture write failure")
  precondition(!model.busy && model.error == "Fixture write failure")
  model.setLimits(second)
  precondition(model.error == nil && native.request("set_limits")["account"].text == "second")
  native.reply("set_limits", fixtureHome())
  precondition(!model.busy && native.sentCount("set_limits") == 2)
  stopFixture(model, native)
}

private func checkHiddenSettings() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.detached()
  native.reply("detach", .object(["detached": .bool(true)]))
  model.setLimits([
    (provider: "openai", account: "first", limits: ["300m": 80]),
    (provider: "openai", account: "second", limits: ["300m": 70]),
  ])
  precondition(native.request("set_limits")["account"].text == "first")
  native.reply("set_limits", fixtureHome())
  precondition(native.request("set_limits")["account"].text == "second")
  native.reply("set_limits", fixtureHome())
  precondition(!model.busy && native.sentCount("set_limits") == 2)
  stopFixture(model, native)
}

private func checkCreationRefreshRecovery() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.newRequest = "Keep preparing this task"
  model.createTask {}
  native.reply("create_crew_task", fixtureJSON(#"{"operation_id":"retry-creation","state":"creating"}"#))
  model.detached()
  native.reply("detach", .object(["detached": .bool(true)]))
  for _ in 0..<1000 { native.changeHandler?(.task) }
  precondition(native.count("poll_task_creation") == 1)
  native.reply("poll_task_creation", error: "Temporary creation status failure")
  for _ in 0..<1000 { native.changeHandler?(.task) }
  try await Task.sleep(for: .milliseconds(150))
  precondition(native.count("poll_task_creation") == 0 && model.creation?.active == true)
  try await waitForRequest(native, "poll_task_creation")
  precondition(native.request("poll_task_creation")["operation_id"].text == "retry-creation")
  native.reply("poll_task_creation", fixtureJSON(#"{"operation_id":"retry-creation","state":"cancelled"}"#))
  precondition(model.creation == nil && model.newRequest == "Keep preparing this task")
  let reads = native.sentCount("poll_task_creation")
  try await Task.sleep(for: .milliseconds(1100))
  precondition(native.sentCount("poll_task_creation") == reads)
  precondition(native.sentCount("create_crew_task") == 1 && native.sentCount("action") == 0)
  stopFixture(model, native)
}

private func checkCreationRetryAfterQuitCancel() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.newRequest = "Keep preparing after cancelling Quit"
  model.createTask {}
  native.reply("create_crew_task", fixtureJSON(#"{"operation_id":"quit-creation","state":"creating"}"#))
  native.changeHandler?(.task)
  precondition(native.count("poll_task_creation") == 1)
  model.checkShutdown { result in
    guard case .success(let state) = result else { preconditionFailure() }
    precondition(state.creating_task && state.needsConfirmation)
  }
  precondition(model.closing)
  // A failed in-flight read cannot schedule its fallback while quitting.
  native.reply("poll_task_creation", error: "Creation status temporarily unavailable")
  native.reply("shutdown_status", fixtureShutdownStatus(creating: true))
  model.cancelShutdownCheck()
  precondition(!model.closing && model.creation?.active == true)
  try await Task.sleep(for: .milliseconds(150))
  precondition(native.count("poll_task_creation") == 0)
  // Cancelling Quit restores the delayed retry without another native hint.
  try await waitForRequest(native, "poll_task_creation")
  precondition(native.request("poll_task_creation")["operation_id"].text == "quit-creation")
  native.reply("poll_task_creation", fixtureJSON(#"{"operation_id":"quit-creation","state":"cancelled"}"#))
  precondition(model.creation == nil && native.sentCount("create_crew_task") == 1)
  precondition(native.sentCount("action") == 0 && native.sentCount("shutdown") == 0)
  stopFixture(model, native)
}

private func checkShutdownPreflight() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  // A quit check waits for the complete user mutation, including chained saves.
  model.setLimits([
    (provider: "openai", account: "first", limits: ["300m": 80]),
    (provider: "openai", account: "second", limits: ["300m": 70]),
  ])
  model.checkShutdown { result in
    guard case .success(let state) = result else { preconditionFailure() }
    precondition(!state.needsConfirmation)
  }
  precondition(native.count("shutdown_status") == 0)
  native.reply("set_limits", fixtureHome())
  try await Task.sleep(for: .milliseconds(150))
  precondition(native.count("shutdown_status") == 0)
  precondition(native.request("set_limits")["account"].text == "second")
  native.reply("set_limits", fixtureHome())
  try await waitForRequest(native, "shutdown_status")
  native.reply("shutdown_status", fixtureShutdownStatus())
  precondition(model.closing && native.sentCount("set_limits") == 2)
  model.cancelShutdownCheck()
  model.openTask(1)
  native.reply("open_task", view("quit"))
  model.checkShutdown { result in
    guard case .success(let state) = result else { preconditionFailure() }
    precondition(state.running_tasks == 51 && state.needsConfirmation)
  }
  precondition(model.closing && !model.canAct)
  model.action(.run)
  model.beginConnection("codex")
  model.createTask {}
  precondition(native.count("action") == 0 && native.count("begin_connection") == 0)
  precondition(native.count("create_crew_task") == 0)
  native.reply("shutdown_status", fixtureShutdownStatus(running: 51))
  precondition(model.closing && !model.canAct && native.count("shutdown") == 0)
  native.changeHandler?(.all)
  model.cancelShutdownCheck()
  precondition(!model.closing && model.canAct && native.changeHandler != nil)
  try await waitForRequest(native, "home")
  native.reply("home", fixtureHome())
  native.reply("storage", fixtureStorage())
  native.reply("poll", view("quit"))
  model.checkShutdown { result in
    guard case .failure = result else { preconditionFailure() }
  }
  native.reply("shutdown_status", error: "Could not inspect worker ownership")
  precondition(!model.closing && model.canAct && native.count("shutdown") == 0)
  model.checkShutdown { result in
    guard case .success(let state) = result else { preconditionFailure() }
    precondition(!state.needsConfirmation)
  }
  native.reply("shutdown_status", fixtureShutdownStatus())
  stopFixture(model, native)
}

// Creation runs in the background: the request omits the workspace mode and
// sends an empty base for the default branch; polling adopts the task only when
// it is ready. Cancel, the current-folder fallback and failure end it as well.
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
      "progress": fixtureJSON(#"{"phase":"\#(phase)","task_id":9,"stop_requested":false}"#),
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
    "error": .string("git failed"), "retained_task_id": .integer(9),
  ]))
  precondition(model.creation?.state == "failed" && model.creation?.retained_task_id == 9)
  model.dismissCreation()
  precondition(model.creation == nil && model.newRequest == "again")

  // No folder starts a chat: no project or base, and a later Home keeps the choice.
  guard case .object(var chatHome) = home else { preconditionFailure() }
  chatHome["projects"] = .array([.string("/dev/app")])
  chatHome["chats"] = .array([
    fixtureJSON(#"{"id":5,"request":"Quick question","state":"Ready","prepared":true,"workspace":"/data/chats/task-5","project":"/data/chats/task-5","status":null,"title":null,"last_activity_ms":null,"pull_requests":[]}"#)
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

private func checkNativeBridge() async throws {
  // Match a Swift/AppKit entry point, not Rust's SIGPIPE-ignoring main runtime.
  signal(SIGPIPE, SIG_DFL)
  let client = NativeClient()
  let directory = FileManager.default.temporaryDirectory.appendingPathComponent(
    "app-native-" + UUID().uuidString)
  defer { try? FileManager.default.removeItem(at: directory) }
  func call<Request: NativeRequest>(_ request: Request) async -> Result<
    Request.Reply, NativeFailure
  > {
    await withCheckedContinuation { continuation in
      client.call(request) { result in
        MainActor.preconditionIsolated()
        continuation.resume(returning: result)
      }
    }
  }
  let request = NativeRequests.Open(directory: directory.path)
  let home = try await call(request).get()
  precondition(!home.teams.isEmpty && home.tasks.isEmpty)
  let changes = ChangeCounter()
  client.setChangeHandler { hints in
    MainActor.preconditionIsolated()
    changes.count += 1
    changes.hints.formUnion(hints)
  }
  precondition(changes.count == 0, "Registering the Rust observer must not deliver changes inline")
  try await Task.sleep(nanoseconds: 100_000_000)
  precondition(changes.count > 0)
  precondition(changes.hints.contains(.all), "Initial native scopes: \(changes.hints.rawValue)")
  _ = try await call(NativeRequests.Home()).get()
  let before = changes.count
  changes.hints = []
  let copy = NativeRequests.CopyTeam(source: home.default_team, name: "Change fixture")
  _ = try await call(copy).get()
  try await Task.sleep(nanoseconds: 100_000_000)
  precondition(changes.count > before)
  precondition(changes.hints.contains(.home))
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
  // Reuse the protocol fixture for model-free version/schema checks so this
  // peer still reaches the closed-input boundary under the new preflight.
  let metadataPeer = directory.appendingPathComponent("codex-metadata.py")
  try FileManager.default.copyItem(
    at: URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
      .appendingPathComponent("crates/app-core/tests/support/codex.py"),
    to: metadataPeer)
  let peer = directory.appendingPathComponent("closed-input.py")
  try """
  #!/usr/bin/python3
  import json, os, pathlib, sys, time
  if '--version' in sys.argv or 'generate-json-schema' in sys.argv:
      metadata = pathlib.Path(__file__).with_name('codex-metadata.py')
      os.execv(sys.executable, [sys.executable, str(metadata), *sys.argv[1:]])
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
    precondition(failure.message == "Codex 0.159.2 cannot connect because app-server initialization with app isolation settings could not be verified; tested versions: 0.159.0, 0.159.2.")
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

private final class ChangeCounter {
  var count = 0
  var hints: ChangeHints = []
}

private func checkTrashWhileDetached() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", view("one"))
  model.draft = "unsent"
  let prompt = try! JSONDecoder().decode(ApprovalPrompt.self, from: Data(#"{"id":9,"kind":"mcp_elicitation","detail":{}}"#.utf8))
  let elicitation = model.elicitationDraft(task: 1, prompt: prompt)
  elicitation.values["name"] = .text("discard on trash")
  model.trashTask(1)
  model.detached()
  native.reply("trash_task", fixtureHome())
  precondition(model.selected == nil && model.draft.isEmpty && !model.connected)
  precondition(model.elicitationDraft(task: 1, prompt: prompt) !== elicitation)
  model.shown()
  precondition(!native.pending.contains { $0.request["op"].text == "open_task" })
  model.restoreTask(1)
  native.reply(
    "restore_task",
    fixtureHome(tasks: [
      fixtureJSON(#"{"id":1,"request":"Restored","state":"Ready","prepared":true,"workspace":"/tmp","project":"/tmp","status":null,"title":null,"last_activity_ms":null,"pull_requests":[]}"#)
    ]))
  precondition(
    model.selected == nil && !native.pending.contains { $0.request["op"].text == "action" })
  model.shutdown { _ in }
  native.reply("shutdown", .object(["stopped": .bool(true)]))
}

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
  model.openTask(2)
  precondition(model.report == nil)
  native.reply("open_task", view("two"))
  model.poll()
  precondition(native.request("poll")["report_revision"] == .null)
  native.reply("poll", view("two"))
  model.shutdown { _ in }
  native.reply("shutdown", .object(["stopped": .bool(true)]))
}

private func checkQueuedMessageEdits() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  func received(_ text: String, seq: Int64, deleted: Bool = false) -> JSON {
    guard case .object(var fields) = view("messages"),
      case .object(var page) = fixtureThread([], seq: seq) else { preconditionFailure() }
    page["queued"] = .array(deleted ? [] : [.object([
      "message_id": .number(7), "state": .string("pending"),
      "text": .string(text), "deleted": .bool(false), "editable": .bool(true),
      "delivered_ms": .null, "attempt_id": .null
    ])])
    fields["thread"] = .object(page)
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

// Undo restores full role definitions, including an empty model. Partial failure
// retains the remaining role and its expected revision for a safe retry.
private func checkRecommendationUndo() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  func role(_ id: Int, _ revision: Int, applied: Bool) -> JSON {
    let selected = applied ? #"{"provider":"openai","account":"b","product":"codex","model":"recommended"}"#
      : (id == 3 ? "null" : #"{"provider":"openai","account":"b","product":"codex","model":"previous"}"#)
    let effort = !applied && id == 3 ? "null" : #"{"kind":"level","value":"high"}"#
    return fixtureJSON("""
      {"reference":{"id":\(id),"revision":\(revision)},"definition":{
        "name":"Role \(id)","symbol":"code","instructions":"Keep me","speed":"fast",
        "model":\(selected),"effort":\(effort),"conversation":null,"functions":[]}}
      """)
  }
  func crews(_ roles: [JSON]) -> JSON {
    .object(["crews": .array(roles.map { .object(["kind":.string("role"),"value":$0]) }),
             "models": .array([]), "default_team": fixtureJSON(#"{"id":1,"revision":1}"#)])
  }
  var before = [role(3, 1, applied: false), role(4, 2, applied: false)]
  model.loadCrews()
  native.reply("crews", crews(before))
  let original = try! JSONDecoder().decode(RoleRevision.self, from: JSONEncoder().encode(before[0]))
  var edited = original.definition
  edited.instructions = "Just edited before recommendations"
  model.updateRole(original, edited)
  guard case .object(var editedFields) = role(3, 2, applied: false) else { preconditionFailure() }
  editedFields["definition"] = try! JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(edited))
  before[0] = .object(editedFields)
  native.reply("update_role", before[0])
  // Leave the crew refresh pending: apply must capture the saved edit immediately.
  model.applyRecommendations(roles: [3, 4])
  let after = [role(3, 3, applied: true), role(4, 3, applied: true)]
  let apply = native.reply("apply_role_recommendations", .object(["roles":.array(after),"models":.array([])]))
  precondition(apply["expected"] == .null && apply["roles"] == fixtureJSON("[3,4]"))
  native.reply("crews", crews(after))
  precondition(model.canUndoRecommendations)
  model.undoRecommendations()
  guard case .object(var restoredFields) = before[0] else { preconditionFailure() }
  restoredFields["reference"] = fixtureJSON(#"{"id":3,"revision":4}"#)
  let first = native.reply("update_role", .object(restoredFields))
  precondition(first["expected"] == after[0]["reference"])
  precondition(first["definition"] == before[0]["definition"])
  let refreshes = native.sentCount("crews")
  let second = native.reply("update_role", error: "temporary failure")
  precondition(native.sentCount("crews") == refreshes + 1)
  precondition(second["expected"] == after[1]["reference"])
  precondition(model.recommendationUndo?.entries.count == 1)
  let restored = model.crews!.crews.compactMap { crew -> RoleRevision? in
    if case .role(let role) = crew, role.id == 3 { return role }; return nil
  }.first!
  precondition(restored.reference.revision == 4 && restored.definition == edited)
  model.undoRecommendations()
  let retry = native.reply("update_role", role(4, 4, applied: false))
  precondition(retry["expected"] == after[1]["reference"])
  let restoredDefinition = try! JSONDecoder().decode(RoleDefinition.self, from: JSONEncoder().encode(retry["definition"]))
  let previousDefinition = try! JSONDecoder().decode(RoleDefinition.self, from: JSONEncoder().encode(before[1]["definition"]))
  precondition(restoredDefinition == previousDefinition)
  precondition(model.recommendationUndo == nil && native.count("update_role") == 0)
  // Role-by-role applies add up; undoing one role leaves the other's undo.
  native.reply("crews", crews([role(3, 4, applied: false), role(4, 4, applied: false)]))
  model.applyRecommendations(roles: [3])
  native.reply("apply_role_recommendations", .object(["roles":.array([role(3, 5, applied: true)]),"models":.array([])]))
  native.reply("crews", crews([role(3, 5, applied: true), role(4, 4, applied: false)]))
  model.applyRecommendations(roles: [4])
  native.reply("apply_role_recommendations", .object(["roles":.array([role(4, 5, applied: true)]),"models":.array([])]))
  native.reply("crews", crews([role(3, 5, applied: true), role(4, 5, applied: true)]))
  precondition(model.recommendationUndo?.entries.count == 2 && model.canUndoRecommendation(role: 3))
  model.undoRecommendations(roles: [4])
  let single = native.reply("update_role", role(4, 6, applied: false))
  precondition(single["expected"] == role(4, 5, applied: true)["reference"])
  precondition(native.count("update_role") == 0 && model.recommendationUndo?.entries.count == 1)
  precondition(model.canUndoRecommendation(role: 3) && !model.canUndoRecommendation(role: 4))
}

private func checkProviderMetadata() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.open()
  var home = fixtureHome()
  let connections = fixtureJSON(#"[{"provider":"new-cli","usage_provider":"new-vendor","display_name":"New provider","brand_key":"new-brand","model_menu_order":0,"multiple_accounts":true,"credits_tooltip":"Uses personal credits","executable":null,"inheritance":[]}]"#)
  if case .object(var fields) = home {
    fields["connections"] = connections
    home = .object(fields)
  }
  native.reply("open", home)
  precondition(model.home?.connections?.map(\.provider) == ["new-cli"])
  precondition(ProviderDirectory.name("new-cli") == "New provider")
  precondition(ProviderDirectory.name("new-vendor") == "New provider")
  precondition(ProviderDirectory.usage("new-cli") == "new-vendor")
  precondition(ProviderDirectory.info("new-cli")?.multiple_accounts == true)
  precondition(ProviderDirectory.info("new-cli")?.credits_tooltip == "Uses personal credits")
  precondition(Palette.providerColors("new-cli") == [Palette.fog])
  precondition(Palette.providerColors("unrecognized") == [Palette.fog])
  precondition(ProviderDirectory.name("unrecognized") == "unrecognized")
  model.setLimits([(provider: "new-vendor", account: "a", limits: ["300m": 75])])
  let request = native.reply("set_limits", home)
  precondition(request["provider"].text == "new-cli")
  precondition(request["account"].text == "a")
  // Metadata replacement must not leave removed provider IDs in the directory.
  model.refreshHome()
  native.reply("home", fixtureHome())
  precondition(ProviderDirectory.info("new-cli") == nil)
  precondition(["claude", "codex", "antigravity"].map(ProviderDirectory.modelOrder) == [0, 1, 2])
  precondition(Palette.providerColors("claude").count == 1)
  precondition(Palette.providerColors("codex").count == 1)
  precondition(Palette.providerColors("antigravity").count == 4)
}

nonisolated private final class Invalidations: @unchecked Sendable {
  private let lock = NSLock()
  private var value = 0
  var count: Int { lock.lock(); defer { lock.unlock() }; return value }
  func increment() { lock.lock(); defer { lock.unlock() }; value += 1 }
}

private struct BodyProbe: View {
  let count: Invalidations
  let render: @MainActor () -> AnyView
  var body: some View { count.increment(); return render() }
}

private func checkObservationAndRowState() {
  let windowModel = AppModel(native: FakeNative())
  windowModel.selected = 1
  let window = Invalidations()
  withObservationTracking {
    _ = WorkspaceView(model: windowModel, modal: ModalCenter()).body
  } onChange: { window.increment() }
  windowModel.draft = "Typing"
  windowModel.home = fixtureDecode(HomeReply.self, fixtureHome())
  precondition(window.count == 0, "Typing and home refreshes must not invalidate the window body")

  let model = AppModel(native: FakeNative())
  let thread = Invalidations()
  withObservationTracking { _ = TaskThread(model: model).body } onChange: { thread.increment() }
  model.draft = "Typing"
  model.draft += " another character"
  precondition(thread.count == 0, "Draft must not invalidate the actual thread body")
  model.thread.apply(fixtureDecode(ThreadBatch.self, fixtureThread([fixtureThreadItem(2)], seq: 2)), as: .open)
  precondition(thread.count == 1, "The thread still observes its own history boundary")

  let state = model.thread.row("branch-1")
  state.expanded = true
  state.opened.insert("work-1")
  state.instructionOpen = true
  state.arrivalConsumed = true
  let first = TrunkEntry(id: "branch-1", ordinal: 1, value: .notice(id: "branch-1", text: "Before"), revision: 1,
    firstRevision: 0, markdown: [:], summary: nil, summaryText: nil)
  let next = TrunkEntry(id: "branch-1", ordinal: 1, value: .notice(id: "branch-1", text: "After"), revision: 2,
    firstRevision: 0, markdown: [:], summary: nil, summaryText: nil)
  func row(_ entry: TrunkEntry, asks: Bool = false) -> TrunkRow {
    TrunkRow(entry: entry, state: model.thread.row(entry.id), inspect: { _ in },
      account: nil, effort: nil, lastUser: false, asks: asks, from: nil, decision: nil)
  }
  let before = row(first)
  let after = row(next)
  precondition(before != after && after == row(next))
  // A request that starts waiting for the user redraws the role that asked.
  precondition(row(next, asks: true) != after)
  precondition(before.state === after.state && after.state.expanded == true)
  precondition(after.state.opened == ["work-1"] && after.state.instructionOpen && after.state.arrivalConsumed)
  let renderedRow = Invalidations()
  withObservationTracking { _ = after.body } onChange: { renderedRow.increment() }
  model.draft += "."
  precondition(renderedRow.count == 0, "Typing must not invalidate a thread row")
  // Exercise SwiftUI's actual dependency registration as well as its read set.
  _ = NSApplication.shared
  let threadBodies = Invalidations(), rowBodies = Invalidations()
  let host = NSHostingView(rootView: VStack {
    BodyProbe(count: threadBodies) { AnyView(TaskThread(model: model).body) }
    BodyProbe(count: rowBodies) { AnyView(after.body) }
  })
  host.frame = NSRect(x: 0, y: 0, width: 600, height: 400)
  host.layoutSubtreeIfNeeded()
  RunLoop.main.run(until: Date().addingTimeInterval(0.05))
  host.layoutSubtreeIfNeeded()
  let threads = threadBodies.count, rows = rowBodies.count
  precondition(threads > 0 && rows > 0)
  model.draft += " More typing"
  RunLoop.main.run(until: Date().addingTimeInterval(0.05))
  host.layoutSubtreeIfNeeded()
  precondition(threadBodies.count == threads && rowBodies.count == rows,
    "SwiftUI must not re-evaluate thread or row bodies for draft edits")
  withExtendedLifetime(host) {}

}

private func checkPaneDragStorage() {
  let name = "app-pane-drag-\(UUID())"
  let defaults = UserDefaults(suiteName: name)!
  defer { defaults.removePersistentDomain(forName: name) }
  let stored = AppStorage(wrappedValue: 320.0, "paneWidth", store: defaults)
  var drag = PaneWidthDrag()
  var writes = 0
  for pixel in 1...40 { drag.update(saved: stored.wrappedValue, translation: CGFloat(-pixel), room: 600) }
  precondition(stored.wrappedValue == 320 && defaults.object(forKey: "paneWidth") == nil)
  precondition(drag.width == 360)
  drag.finish { writes += 1; stored.wrappedValue = $0 }
  precondition(stored.wrappedValue == 360 && writes == 1 && drag.width == nil)
  drag.finish { writes += 1; stored.wrappedValue = $0 }
  precondition(writes == 1)
}

// Form completions dismiss only after the host accepts the write. Validation
// errors stay with the draft instead of also appearing across Settings.
private func checkSettingsFormFailures() {
  let modal = ModalCenter()
  modal.present { Text("Original editor") }
  let closeOriginal = modal.dismissAction()
  modal.dismiss()
  modal.present { Text("Another dialog") }
  closeOriginal()
  precondition(modal.isPresented, "A late save must not dismiss a newer dialog")
  let closeCurrent = modal.dismissAction()
  closeCurrent()
  precondition(!modal.isPresented)
  let native = FakeNative()
  let model = AppModel(native: native)
  model.open()
  native.reply("open", fixtureHome())
  var error: String?
  var completed = false
  model.beginAccountLogin("codex", label: String(repeating: "x", count: 41), formError: { error = $0 }) { completed = true }
  precondition(!completed && model.busy)
  native.reply("begin_account_login", error: "Enter an account name of 1–40 characters")
  precondition(!completed && error != nil && model.error == nil && !model.busy)
  model.beginAccountLogin("codex", label: "Work", formError: { error = $0 }) { completed = true }
  native.reply("begin_account_login", fixtureHome())
  precondition(completed)

  let definition = RoleDefinition(name: "Review", instructions: "Keep these instructions")
  let role = RoleRevision(reference: RoleReference(id: 3, revision: 1), definition: definition)
  completed = false
  error = nil
  model.updateRole(role, definition, formError: { error = $0 }) { completed = true }
  native.reply("update_role", error: "A role named Lead already exists")
  precondition(!completed && error != nil && model.error == nil)
  model.updateRole(role, definition, formError: { error = $0 }) { completed = true }
  native.reply("update_role", .object([
    "reference": fixtureJSON(#"{"id":3,"revision":2}"#),
    "definition": try! JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(definition)),
  ]))
  precondition(completed)
  completed = false
  model.createRole(definition, into: [], formError: { error = $0 }) { _ in completed = true }
  native.reply("create_role", error: "A role named Review already exists")
  precondition(!completed && model.error == nil)
  let client = ClientConfiguration(provider: "codex", executable: "/x/codex", account: "acct", label: "Work")
  model.renameAccount(client, to: "", formError: { error = $0 }) { completed = true }
  native.reply("rename_account", error: "Enter an account name of 1–40 characters")
  precondition(!completed && model.error == nil)
  model.renameAccount(client, to: "Personal", formError: { error = $0 }) { completed = true }
  native.reply("rename_account", fixtureHome())
  precondition(completed)
}


@MainActor private func checkStartupRecovery() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.open()
  let directory = native.request("open")["directory"].text
  model.open()
  precondition(native.count("open") == 1, "repeated retry cannot overlap opens")
  native.reply("open", error: "Could not open tasks.sqlite: file is not a database")
  precondition(!model.opened && !model.busy && model.error == nil)
  precondition(model.startupFailure?.contains("tasks.sqlite") == true)
  precondition(model.dataDirectory?.path == directory)
  model.open()
  precondition(model.busy && model.startupFailure != nil, "keep recovery controls visible while retrying")
  native.reply("open", fixtureHome())
  precondition(model.opened && model.startupFailure == nil)
}
