import AppKit
import SwiftUI
@testable import DesktopUI

@MainActor enum RoleQuestionTests {
  static func branch(_ id: Int64 = 2, running: Bool = false, replies: [TrunkBranch] = []) -> TrunkBranch {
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

  static func run() throws {
    precondition(BranchView.questionEnabled(branch(), atUserBoundary: true))
    precondition(!BranchView.questionEnabled(branch(running: true), atUserBoundary: true))
    precondition(!BranchView.questionEnabled(branch(), atUserBoundary: false),
      "Running, quota and cleanup boundaries disable direct questions")
    precondition(!BranchView.questionEnabled(branch(replies: [branch(3, running: true)]), atUserBoundary: true))
    let answer = branch(replies: [branch(3)])
    let decoded = try JSONDecoder().decode(TrunkBranch.self, from: JSONEncoder().encode(answer))
    precondition(decoded.replies?.first?.attemptID == 3 && decoded.replies?.first?.role == "Review")
    let store = ThreadStore()
    let item = ThreadItem(id: "branch-2", ordinal: 2, revision: 1, value: .branch(answer), summary_text: nil)
    store.apply(ThreadBatch(items: [item], deleted: [], total: 1, head_revision: 1,
      has_earlier: false, queued: [], changes_revision: 0), as: .open)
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
      ("Answer in the role branch", branch(replies: [branch(3)]), true),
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
