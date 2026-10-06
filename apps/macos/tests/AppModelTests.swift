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
  func call(
    _ request: JSON,
    completion: @escaping @MainActor @Sendable (Result<JSON, NativeFailure>) -> Void
  ) { pending.append(Pending(request: request, completion: completion)) }
  @discardableResult func reply(_ op: String, _ value: JSON = .null, error: String? = nil) -> JSON {
    let index = pending.firstIndex { $0.request["op"].text == op }!
    let item = pending.remove(at: index)
    item.completion(error.map { .failure(NativeFailure(message: $0)) } ?? .success(value))
    return item.request
  }
  func request(_ op: String) -> JSON { pending.first { $0.request["op"].text == op }!.request }
}
func view(_ session: String) -> JSON {
  .object([
    "control": .object([
      "session": .string(session), "revision": .integer(7), "workflow_revision": .integer(3),
      "can_run": .bool(true),
    ])
  ])
}
@main struct AppModelTests {
  @MainActor static func main() async throws {
    let native = FakeNative()
    let model = AppModel(native: native)
    model.shown()
    model.open()
    native.reply(
      "open", .object(["tasks": .array([]), "default_team": .object(["id": .integer(1)])]))
    precondition(model.opened)
    model.openTask(1)
    model.detached()
    model.shown()
    // A close/reopen during the native request must arrange a fresh attach.
    native.reply("open_task", view("old"))
    precondition(!model.connected && model.busy)
    native.reply("detach")
    native.reply("open_task", view("fresh"))
    precondition(model.connected && model.control["session"].text == "fresh")
    model.poll()
    model.openTask(2)
    native.reply("poll", view("old-poll"))
    precondition(!model.connected)
    native.reply("open_task", view("task-two"))
    precondition(model.control["session"].text == "task-two")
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
    model.action("run")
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
    checkCreateTaskDrafts()
    checkTrashWhileDetached()
    checkHistoryBoundary()
    try await checkChangeRefresh()
    print("Native model lifecycle checks passed")
    try await checkNativeBridge()
  }
}

@MainActor
private func checkChangeRefresh() async throws {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", .object(["tasks": .array([])]))
  model.openTask(1)
  native.reply("open_task", view("one"))
  // Initial catch-up and a burst share one read, rather than one per event.
  for _ in 0..<1000 { native.changeHandler?() }
  try await Task.sleep(nanoseconds: 200_000_000)
  precondition(native.pending.filter { $0.request["op"].text == "poll" }.count == 1)
  for _ in 0..<1000 { native.changeHandler?() }
  try await Task.sleep(nanoseconds: 150_000_000)
  precondition(native.pending.filter { $0.request["op"].text == "poll" }.count == 1)
  native.reply("poll", view("one"))
  try await Task.sleep(nanoseconds: 200_000_000)
  // A hint received during an in-flight read must not be lost.
  native.reply("poll", view("one"))
  try await Task.sleep(nanoseconds: 1_100_000_000)
  precondition(!native.pending.contains { $0.request["op"].text == "poll" })
  model.action("run")
  native.changeHandler?()
  try await Task.sleep(nanoseconds: 150_000_000)
  precondition(!native.pending.contains { $0.request["op"].text == "poll" })
  native.reply("action", view("one"))
  native.reply("poll", view("one"))
  model.browsingHistory = true
  native.changeHandler?()
  try await Task.sleep(nanoseconds: 200_000_000)
  precondition(native.request("poll")["state_only"].flag)
  model.detached()
  precondition(native.changeHandler == nil)
  native.reply("poll", view("stale"))
  native.reply("detach")
  try await Task.sleep(nanoseconds: 150_000_000)
  precondition(!model.connected && !native.pending.contains { $0.request["op"].text == "poll" })
  model.shown()
  native.reply("open_task", view("fresh"))
  try await Task.sleep(nanoseconds: 200_000_000)
  native.reply("poll", view("fresh"))
  model.shutdown { _ in }
  precondition(native.changeHandler == nil)
  native.reply("shutdown")
}

@MainActor
private func checkHistoryBoundary() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown()
  model.open()
  native.reply("open", .object(["tasks": .array([])]))
  model.openTask(1)
  native.reply("open_task", view("one"))
  let entries: [JSON] = (501...600).map {
    .object(["seq": .integer(Int64($0)), "kind": .string("task"), "text": .string("saved")])
  }
  model.history(before: 601)
  native.reply(
    "history",
    .object([
      "entries": .array(entries), "has_more": .bool(true),
      "cursor": .object([
        "journal": .string("journal"), "task_id": .integer(1), "seq": .integer(600),
      ]),
    ]))
  precondition(model.events.count == 100 && model.historyHasPrevious && model.historyHasMore)
  model.history(before: 501)
  native.reply("history", .object(["entries": .array([]), "omitted_through": .integer(500)]))
  // An old retention gap must not erase the current page or its forward boundary.
  precondition(model.events.count == 100 && model.firstSequence == 501 && model.lastSequence == 600)
  precondition(!model.historyHasPrevious && model.historyHasMore)
  model.history(before: 701)
  native.reply(
    "history",
    .object([
      "entries": .array([
        .object(["seq": .integer(700), "kind": .string("task"), "text": .string("latest")])
      ]),
      "has_more": .bool(false),
      "cursor": .object([
        "journal": .string("journal"), "task_id": .integer(1), "seq": .integer(700),
      ]),
    ]))
  precondition(model.lastSequence == 700 && !model.historyHasMore && model.historyHasPrevious)
  model.detached()
  native.reply("detach")
}

@MainActor
private func checkCreateTaskDrafts() {
  let native = FakeNative()
  let model = AppModel(native: native)
  let home: JSON = .object([
    "teams": .array([.object(["reference": .object(["id": .integer(1)])])]),
    "default_team": .object(["id": .integer(1)]),
  ])
  model.shown()
  model.open()
  native.reply("open", home)
  model.newRequest = "submitted request"
  var dismissed = false
  model.createTask { dismissed = true }
  precondition(native.request("create_task")["request"].text == "submitted request")
  model.newRequest = "edited while creation was pending"
  let created: JSON = .object([
    "task_id": .integer(1), "view": view("created"), "home": home,
  ])
  native.reply("create_task", created)
  precondition(model.selected == 1 && model.connected)
  precondition(model.newRequest == "edited while creation was pending" && !dismissed)
  model.createTask { dismissed = true }
  native.reply("create_task", created)
  precondition(model.newRequest.isEmpty && dismissed)
  model.detached()
  native.reply("detach")
}

@MainActor
private func checkNativeBridge() async throws {
  // Match a Swift/AppKit entry point, not Rust's SIGPIPE-ignoring main runtime.
  signal(SIGPIPE, SIG_DFL)
  let client = NativeClient()
  let directory = FileManager.default.temporaryDirectory.appendingPathComponent(
    "sitta-native-" + UUID().uuidString)
  defer { try? FileManager.default.removeItem(at: directory) }
  func call(_ request: JSON) async -> Result<JSON, NativeFailure> {
    await withCheckedContinuation { continuation in
      client.call(request) { result in continuation.resume(returning: result) }
    }
  }
  let request = JSON.object(["op": .string("open"), "directory": .string(directory.path)])
  let home = try await call(request).get()
  precondition(!home["teams"].items.isEmpty && home["tasks"].items.isEmpty)
  let changes = ChangeCounter()
  client.setChangeHandler { changes.count += 1 }
  try await Task.sleep(nanoseconds: 100_000_000)
  precondition(changes.count > 0)
  _ = try await call(.object(["op": .string("home")])).get()
  let before = changes.count
  let copy: JSON = .object([
    "op": .string("copy_team"), "source": home["default_team"], "name": .string("Change fixture"),
  ])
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
    precondition(failure.message.contains("이미"))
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
    .object([
      "op": .string("connect"),
      "client": .object(["provider": .string("codex"), "executable": .string(peer.path)]),
      "workspace": .string(directory.path), "max_percent": .number(90),
    ]))
  if case .failure(let failure) = closedInput {
    precondition(failure.message.contains("cannot send provider request"))
  } else {
    preconditionFailure("Closed provider input did not return an error")
  }
  let pidText = try String(
    contentsOf: peer.deletingPathExtension().appendingPathExtension("pid"), encoding: .utf8)
  precondition(kill(Int32(pidText)!, 0) == -1 && errno == ESRCH)
  _ = try await call(.object(["op": .string("home")])).get()
  let stopped = try await call(.object(["op": .string("shutdown")])).get()
  precondition(stopped["stopped"].flag)
  if case .success = await call(.object(["op": .string("home")])) {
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
  native.reply("open", .object(["tasks": .array([])]))
  model.openTask(1)
  native.reply("open_task", view("one"))
  model.draft = "unsent"
  model.trashTask(1)
  model.detached()
  native.reply("trash_task", .object(["tasks": .array([])]))
  precondition(model.selected == nil && model.draft.isEmpty && !model.connected)
  model.shown()
  precondition(!native.pending.contains { $0.request["op"].text == "open_task" })
  model.restoreTask(1)
  native.reply("restore_task", .object(["tasks": .array([.object(["id": .integer(1)])])]))
  precondition(
    model.selected == nil && !native.pending.contains { $0.request["op"].text == "action" })
  model.shutdown { _ in }
  native.reply("shutdown")
}
