import AppKit
import SwiftUI
@testable import NativeFixtures
@testable import DesktopUI

private func replacing(_ json: JSON, _ fields: [String: JSON]) -> JSON {
  guard case .object(var value) = json else { preconditionFailure() }
  value.merge(fields) { _, new in new }
  return .object(value)
}
private func boundary(_ phase: String, commit: Bool = true, error: String? = nil, pending: Bool = false, applied: Bool = true) -> JSON {
  .object([
    "id": .integer(20), "task_id": .integer(1), "attempt_id": .integer(2),
    "created_ms": .integer(100), "workspace_revision": .string("fingerprint"),
    "workspace_snapshot": .object([
      "phase": .string(phase), "commit": commit ? .string("snapshot") : .null,
      "error": error.map(JSON.string) ?? .null,
      "restore": ["restore", "undo"].contains(phase) ? fixtureJSON("""
        {"attempt_id":2,"target_commit":"target","undo_of":null,"pending":\(pending),"applied":\(applied)}
        """) : .null,
    ]),
  ])
}
private func receipt(_ phase: String = "restore", commit: Bool = true, error: String? = nil,
  pending: Bool = false, applied: Bool = true, started: Bool = false, laterCalls: Int64 = 2) -> JSON {
  .object([
    "checkpoint_id": .integer(20), "checkpoint": boundary(phase, commit: commit, error: error, pending: pending, applied: applied),
    "role": .string("Coding"), "later_calls": .integer(laterCalls), "execution_started": .bool(started),
  ])
}
private func callSnapshots(running: Bool = false, writes: Bool = true, start: JSON = boundary("start"), end: JSON = boundary("end")) -> JSON {
  .object(["attempt_id": .integer(2), "writes_workspace": .bool(writes), "running": .bool(running), "checkpoint_id": .integer(10),
    "start": start, "end": end, "latest_restore": .null])
}
private func restoreView(_ status: JSON = .null, running: Bool = false, worktree: Bool = true) -> JSON {
  replacing(view("rewind"), [
    "workspace_restore": status,
    "control": replacing(fixtureControl("rewind"), ["running": .bool(running)]),
    "workspace": fixtureJSON("""
      {"mode":"\(worktree ? "git_worktree" : "current")","project":"/tmp","path":"/tmp","branch":"task","base_branch":"main","baseline_commit":"base"}
      """),
  ])
}

func checkWorkspaceRestore() {
  checkRunningCallChanges()
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown(); model.open(); native.reply("open", fixtureHome())
  model.openTask(1); native.reply("open_task", restoreView())
  precondition(model.canRestoreFiles)
  let files = model.attemptFiles
  files.load(model: model, attempt: 2)
  precondition(!files.showsChanges, "Do not show loading text before a writing boundary is known")
  native.reply("attempt_snapshots", callSnapshots(running: true, end: .null))
  precondition(!files.showsChanges && files.reason == nil && files.diff == nil)
  precondition(native.sentCount("attempt_diff") == 0, "Running calls must not read a patch")
  files.load(model: model, attempt: 2)
  native.reply("attempt_snapshots", callSnapshots(running: true, start: boundary("start", commit: false, error: "Capture failed"), end: .null))
  precondition(!files.showsChanges && files.reason == nil, "Even failed captures stay hidden until the call ends")
  files.load(model: model, attempt: 2)
  native.reply("attempt_snapshots", callSnapshots())
  native.reply("attempt_diff", fixtureJSON(#"{"attempt_id":2,"start_commit":"snapshot","end_commit":"snapshot","files":[{"path":[97],"display_path":"a","status":"added","additions":1,"deletions":0,"patch":"@@ -0,0 +1 @@\n+new\n","patch_omitted":false}],"patch":[],"total_bytes":0,"truncated":false}"#))
  precondition(files.showsChanges && files.canRewind && files.diff?.files.count == 1 && files.reason == nil)
  precondition(model.changes == nil, "Call patches must not replace task changes")
  let reads = native.sentCount("attempt_diff")
  files.load(model: model, attempt: 2)
  native.reply("attempt_snapshots", callSnapshots())
  precondition(native.sentCount("attempt_diff") == reads, "Immutable patches are read once")
  for (start, end, canRewind) in [
    (boundary("start"), JSON.null, true),
    (boundary("start", commit: false, error: "Capture failed"), boundary("end"), false),
    (boundary("start"), boundary("end", commit: false, error: "Capture failed"), true),
  ] {
    files.load(model: model, attempt: 2)
    native.reply("attempt_snapshots", callSnapshots(start: start, end: end))
    precondition(files.showsChanges && files.reason != nil && files.diff == nil && files.canRewind == canRewind)
  }
  files.load(model: model, attempt: 2)
  native.reply("attempt_snapshots", callSnapshots(writes: false, start: .null, end: .null))
  precondition(!files.showsChanges && files.reason == nil && files.diff == nil && !files.canRewind)
  let diffReads = native.sentCount("attempt_diff")
  // A writing attempt without boundaries is either unmanaged or older history;
  // neither is a failed capture, including when opening a different call.
  for worktree in [false, true] {
    model.poll(); native.reply("poll", restoreView(worktree: worktree))
    files.load(model: model, attempt: 3)
    precondition(!files.showsChanges)
    native.reply("attempt_snapshots", replacing(callSnapshots(start: .null, end: .null), ["attempt_id": .integer(3)]))
    precondition(!files.showsChanges && files.reason == nil && files.diff == nil && !files.canRewind)
  }
  precondition(native.sentCount("attempt_diff") == diffReads, "Calls without snapshots must not request a diff")
  model.poll(); native.reply("poll", restoreView(running: true))
  precondition(!model.canRestoreFiles)
  model.poll(); native.reply("poll", restoreView(worktree: false))
  precondition(!model.canRestoreFiles)
  model.poll(); native.reply("poll", restoreView())
  model.rewindFiles(attempt: 2, role: "Coding", checkpoint: 10)
  let action = native.request("action")["action"]
  precondition(action["action"].text == "restore_attempt" && action["attempt_id"].int == 2 && action["checkpoint"].int == 10)
  native.reply("action", .object(["control": fixtureControl("rewind")]))
  native.reply("poll", restoreView(receipt()))
  precondition(model.workspaceRestore?.action == "Undo")
  precondition(model.workspaceRestoreNotice?.text == "Files rewound before Coding's call · 2 later calls also rewound")
  // The host counts only writing calls. Read-only-only history supplies zero;
  // mixed history supplies the writer count, and the line describes what rewound.
  model.poll(); native.reply("poll", restoreView(receipt(laterCalls: 0)))
  precondition(model.workspaceRestoreNotice?.text == "Files rewound before Coding's call")
  model.poll(); native.reply("poll", restoreView(receipt(laterCalls: 1)))
  precondition(model.workspaceRestoreNotice?.text == "Files rewound before Coding's call · 1 later call also rewound")
  model.recoverFiles()
  precondition(native.request("action")["action"]["action"].text == "undo_workspace_restore")
  precondition(native.request("action")["action"]["restore_checkpoint"].int == 20)
  native.reply("action", .object(["control": fixtureControl("rewind")]))
  native.reply("poll", restoreView(receipt("undo")))
  precondition(model.workspaceRestore?.action == nil)
  precondition(model.workspaceRestoreNotice != nil)
  for phase in ["restore", "undo"] {
    model.poll(); native.reply("poll", restoreView(receipt(phase), running: true))
    precondition(model.workspaceRestoreNotice == nil, "Hide the successful line as soon as control reports execution")
    model.poll(); native.reply("poll", restoreView(receipt(phase, started: true)))
    precondition(model.workspaceRestoreNotice == nil, "The whole line stays hidden when execution stops")
    model.openTask(1); native.reply("open_task", restoreView(receipt(phase, started: true)))
    precondition(model.workspaceRestoreNotice == nil, "Reopening must not bring back a successful line")
  }

  // Reopening has no local action history, but retains interrupted recovery.
  for backup in [false, true] {
    model.openTask(1)
    native.reply("open_task", restoreView(receipt(commit: backup, pending: true, applied: false)))
    precondition(model.workspaceRestore?.action == (backup ? "Undo" : "Try again"))
    precondition(model.workspaceRestore?.failed == true)
    model.recoverFiles()
    precondition(native.request("action")["action"]["action"].text == (backup ? "undo_workspace_restore" : "restore_attempt"))
    native.reply("action", error: "Restore failed")
    precondition(!model.canRestoreFiles, "Wait for the durable backup state before offering recovery")
    let sent = native.sentCount("action")
    model.recoverFiles()
    precondition(native.sentCount("action") == sent)
    native.reply("poll", restoreView(receipt(commit: backup, error: "Restore failed", applied: false)))
    for running in [true, false] {
      model.poll(); native.reply("poll", restoreView(receipt(commit: backup, error: "Restore failed", applied: false, started: true), running: running))
      precondition(model.workspaceRestoreNotice?.failed == true, "Failed lines persist until recovery")
      precondition(model.workspaceRestoreNotice?.action == (backup ? "Undo" : "Try again"))
    }
    model.recoverFiles()
    precondition(native.request("action")["action"]["action"].text == (backup ? "undo_workspace_restore" : "restore_attempt"))
    native.reply("action", .object(["control": fixtureControl("rewind")]))
    native.reply("poll", restoreView(receipt(backup ? "undo" : "restore")))
    precondition(model.workspaceRestoreNotice?.failed == false)
  }
  // A failure before creating a receipt stays on the footer and retries with a
  // fresh checkpoint. Selecting another task cannot reuse its files or actions.
  model.openTask(1); native.reply("open_task", restoreView())
  model.rewindFiles(attempt: 2, role: "Coding", checkpoint: 10)
  native.reply("action", error: "The task changed")
  native.reply("poll", restoreView())
  precondition(model.rewindFailure != nil && model.error == nil)
  model.poll(); native.reply("poll", restoreView(running: true))
  precondition(model.rewindFailure != nil, "A failure before a receipt also remains until recovery")
  model.poll(); native.reply("poll", restoreView())
  model.recoverFiles()
  native.reply("attempt_snapshots", callSnapshots())
  precondition(native.request("action")["action"]["checkpoint"].int == 10)
  native.reply("action", .object(["control": fixtureControl("rewind")]))
  native.reply("poll", restoreView(receipt()))
  precondition(model.rewindFailure == nil)
  renderRestoreLine(model)
  model.openTask(2); native.reply("open_task", restoreView())
  precondition(model.workspaceRestore == nil && model.attemptFiles.snapshots == nil)
  model.detached()
}

private func renderRestoreLine(_ model: AppModel) {
  let host = NSHostingView(rootView: WorkspaceRestoreLine(model: model).padding(20).frame(width: 720).background(Color.white))
  host.frame = NSRect(x: 0, y: 0, width: 720, height: 80)
  host.layoutSubtreeIfNeeded()
  guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { preconditionFailure("Cannot render restore footer") }
  host.cacheDisplay(in: host.bounds, to: bitmap)
  if let directory = ProcessInfo.processInfo.environment["BREMEN_REWIND_RENDER"] {
    try! bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: directory).appendingPathComponent("restore-footer.png"))
  }
}

// Mount the real conversation so this checks its reload trigger, not just load().
private func checkRunningCallChanges() {
  let native = FakeNative()
  let model = AppModel(native: native)
  model.shown(); model.open(); native.reply("open", fixtureHome())
  model.openTask(1)
  native.reply("open_task", restoreView(running: true))
  let branch = TrunkBranch(attemptID: 2, title: "Make a draft", role: "Coding", symbol: .compass,
    model: "fixture", provider: "codex", state: .now, startedMs: 100, endedMs: nil,
    endReason: nil, summary: nil, blocks: [])
  let host = NSHostingView(rootView: RoleConversationView(model: model, branch: branch, render: ThreadRender(), back: {}))
  host.frame = NSRect(x: 0, y: 0, width: 720, height: 600)
  func layout() {
    host.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    host.layoutSubtreeIfNeeded()
  }
  layout()
  native.reply("attempt_snapshots", callSnapshots(running: true, end: .null))
  precondition(!model.attemptFiles.showsChanges && model.attemptFiles.reason == nil)
  // The Lead is still running. A saved workflow update must reload the role call.
  model.poll()
  native.reply("poll", replacing(restoreView(running: true), [
    "control": replacing(fixtureControl("rewind"), ["running": .bool(true), "workflow_revision": .integer(4)]),
  ]))
  layout()
  native.reply("attempt_snapshots", callSnapshots())
  native.reply("attempt_diff", fixtureJSON(#"{"attempt_id":2,"start_commit":"snapshot","end_commit":"snapshot","files":[{"path":[97],"display_path":"a","status":"added","additions":1,"deletions":0,"patch":"+new","patch_omitted":false}],"patch":[],"total_bytes":0,"truncated":false}"#))
  precondition(model.control?.running == true && model.attemptFiles.showsChanges)
  precondition(model.attemptFiles.diff?.files.first?.display_path == "a" && model.attemptFiles.reason == nil)
  withExtendedLifetime(host) {}
  model.detached()
}
