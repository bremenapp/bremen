import AppKit
import SwiftUI
@testable import DesktopUI

@MainActor enum RoleQuestionTests {
  static func branch(_ id: Int64 = 2, running: Bool = false, replies: [RoleReply] = []) -> TrunkBranch {
    let started = Int64(Date().timeIntervalSince1970 * 1000) - 5000
    return TrunkBranch(attemptID: id, replies: replies,
      title: id == 2 ? "Review the retry behavior and its tests." : "Which cases did you check?",
      role: "Review", symbol: .sparkles, model: "GPT-5.5", provider: "openai",
      state: running ? .now : .done, startedMs: started, endedMs: running ? nil : started + 5000,
      endReason: running ? nil : .completed, summary: nil,
      blocks: [.prose(id: "answer-\(id)",
        text: id == 2 ? "The retry path preserves the request and stops at the configured limit."
          : "I checked a transient failure, a successful retry, and an exhausted retry limit. The request body stayed the same in each case.",
        streaming: running, interrupted: false)])
  }

  static func reply(_ attempts: [TrunkBranch] = []) -> RoleReply {
    RoleReply(id: 20, question: "Which cases did you check?", attempts: attempts)
  }

  static func run() throws {
    precondition(BranchView.questionEnabled(branch(), atUserBoundary: true))
    precondition(!BranchView.questionEnabled(branch(running: true), atUserBoundary: true))
    precondition(!BranchView.questionEnabled(branch(), atUserBoundary: false),
      "Running, quota and cleanup boundaries disable direct questions")
    precondition(!BranchView.questionEnabled(branch(replies: [reply([branch(3, running: true)])]), atUserBoundary: true))
    let pending = branch(replies: [reply()])
    precondition(!BranchView.questionEnabled(pending, atUserBoundary: false))
    let answer = branch(replies: [reply([branch(3), branch(4)])])
    let decoded = try JSONDecoder().decode(TrunkBranch.self, from: JSONEncoder().encode(answer))
    precondition(decoded.replies?.first?.id == 20 && decoded.replies?.first?.question == "Which cases did you check?")
    precondition(decoded.replies?.first?.attempts.map(\.attemptID) == [3, 4],
      "Retries stay under one saved question")
    let decodedPending = try JSONDecoder().decode(TrunkBranch.self, from: JSONEncoder().encode(pending))
    precondition(decodedPending.replies?.first?.question == decoded.replies?.first?.question
      && decodedPending.replies?.first?.attempts.isEmpty == true,
      "A saved question does not require an admitted attempt")
    var oldRecord = try JSONSerialization.jsonObject(with: JSONEncoder().encode(branch())) as! [String: Any]
    oldRecord.removeValue(forKey: "replies")
    let oldBranch = try JSONDecoder().decode(TrunkBranch.self, from: JSONSerialization.data(withJSONObject: oldRecord))
    precondition(oldBranch.replies == nil && oldBranch.replyAttempts.isEmpty)
    let store = ThreadStore()
    let item = ThreadItem(id: "branch-2", ordinal: 2, revision: 1, value: .branch(pending), summary_text: nil)
    store.apply(ThreadBatch(items: [item], deleted: [], total: 1, head_revision: 1,
      has_earlier: false, queued: [], changes_revision: 0), as: .open)
    let state = store.row("branch-2")
    state.expanded = true
    state.questionDraft = "A later question"
    let running = branch(replies: [reply([branch(3, running: true)])])
    store.apply(ThreadBatch(items: [ThreadItem(id: "branch-2", ordinal: 2, revision: 2,
      value: .branch(running), summary_text: nil)], deleted: [], total: 1, head_revision: 2,
      has_earlier: false, queued: [], changes_revision: 0), as: .changes)
    precondition(store.row("branch-2") === state && state.expanded == true && state.questionDraft == "A later question",
      "Admitting an answer preserves the original branch and its draft")
    precondition(store.items[0].markdown.keys.contains { $0.hasSuffix(" ▍") },
      "Nested answers prepare streaming Markdown")
    store.apply(ThreadBatch(items: [ThreadItem(id: "branch-2", ordinal: 2, revision: 3,
      value: .branch(answer), summary_text: nil)], deleted: [], total: 1, head_revision: 3,
      has_earlier: false, queued: [], changes_revision: 0), as: .changes)
    precondition(store.items.count == 1 && store.items[0].markdown.count == 2,
      "The answer stays inside the original branch and prepares its own Markdown")
    let action = TaskAction.askRole(session: "fixture", revision: 7, workflow: 3, attempt: 2, text: "Which cases?")
    let payload = try JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(action))
    precondition(payload["action"].text == "ask_role" && payload["attempt_id"].int == 2)
    precondition(payload["text"].text == "Which cases?" && payload["workflow_revision"].int == 3)
    if let directory = ProcessInfo.processInfo.environment["BREMEN_DESIGN_BOARD"] {
      try render(to: URL(fileURLWithPath: directory))
    }
  }

  private static func render(to directory: URL) throws {
    _ = NSApplication.shared
    let examples: [(String, TrunkBranch, Bool)] = [
      ("Ready for a question", branch(), true),
      ("Role running", branch(running: true), false),
      ("Task waiting for a usage decision", branch(), false),
      ("Question waiting to start", branch(replies: [reply()]), false),
      ("Role answering a question", branch(replies: [reply([branch(3, running: true)])]), false),
      ("Answer in the role branch", branch(replies: [reply([branch(3)])]), true),
    ]
    let root = VStack(alignment: .leading, spacing: 30) {
      ForEach(examples.indices, id: \.self) { index in
        VStack(alignment: .leading, spacing: 12) {
          Text(examples[index].0).font(.system(size: 16, weight: .semibold))
          BranchView(branch: examples[index].1, inspect: { _ in }, expanded: .constant(true),
            state: TrunkRowState(), summary: nil, render: ThreadRender(),
            canAsk: examples[index].2, ask: { _, _ in })
        }
      }
    }
    .padding(36).frame(width: 960, alignment: .leading)
    .background(Color.white).environment(\.colorScheme, .light)
    .transaction { $0.disablesAnimations = true }
    let host = NSHostingView(rootView: root)
    let size = host.fittingSize
    host.frame = NSRect(origin: .zero, size: size)
    let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    window.contentView = host
    window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
    window.orderBack(nil)
    host.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { fatalError("No board bitmap") }
    host.cacheDisplay(in: host.bounds, to: bitmap)
    guard let png = bitmap.representation(using: .png, properties: [:]) else { fatalError("No board PNG") }
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    try png.write(to: directory.appendingPathComponent("role-questions.png"))
    window.close()
  }
}
