import Foundation

@MainActor
final class FakeNative: NativeCalling {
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
    print("Native model lifecycle checks passed")
    try await checkNativeBridge()
  }
}

@MainActor
private func checkNativeBridge() async throws {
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
  let duplicate = await call(request)
  if case .failure(let failure) = duplicate {
    precondition(failure.message.contains("이미"))
  } else {
    preconditionFailure("Duplicate native host was accepted")
  }
  let stopped = try await call(.object(["op": .string("shutdown")])).get()
  precondition(stopped["stopped"].flag)
  if case .success = await call(.object(["op": .string("home")])) {
    preconditionFailure("A closed native host accepted requests")
  }
  print("Native bridge round-trip checks passed")
}
