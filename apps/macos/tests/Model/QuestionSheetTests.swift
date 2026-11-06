import AppKit
import SwiftUI
import Vision
@testable import NativeFixtures
@testable import DesktopUI

func checkQuestionSheet() throws {
  let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
  try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
  defer { try? FileManager.default.removeItem(at: directory) }
  try "A sample draft".write(to: directory.appendingPathComponent("draft.md"), atomically: true, encoding: .utf8)
  let question = "Which layout should we use?"
  for height in [800, 600] {
    for preview in [false, true] {
      let native = FakeNative()
      let model = AppModel(native: native)
      model.shown(); model.open(); native.reply("open", fixtureHome())
      guard case .object(var control) = fixtureControl("question"), case .object(var task) = view("question") else { preconditionFailure() }
      control["running"] = .bool(true)
      control["question"] = .string(question)
      control["question_options"] = fixtureJSON("""
        [{"label":"First layout","description":"Keep the navigation","recommended":true,"preview":\(preview ? "\"draft.md\"" : "null")},
         {"label":"Second layout","description":"Move the navigation","recommended":false}]
        """)
      task["control"] = .object(control)
      task["workspace"] = .object([
        "mode": .string("git_worktree"), "project": .string(directory.path), "path": .string(directory.path),
        "branch": .string("task"), "base_branch": .string("main"), "baseline_commit": .string("base"),
      ])
      model.openTask(1)
      native.reply("open_task", .object(task))
      let host = NSHostingView(rootView: WorkspaceView(model: model, modal: ModalCenter()))
      host.appearance = NSAppearance(named: .aqua)
      host.frame = NSRect(x: 0, y: 0, width: 1100, height: height)
      host.layoutSubtreeIfNeeded()
      RunLoop.main.run(until: Date().addingTimeInterval(0.05))
      host.layoutSubtreeIfNeeded()
      let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds)!
      host.cacheDisplay(in: host.bounds, to: bitmap)
      let read = VNRecognizeTextRequest()
      read.recognitionLevel = .accurate
      try VNImageRequestHandler(cgImage: bitmap.cgImage!).perform([read])
      let words = (read.results ?? []).compactMap { $0.topCandidates(1).first?.string }.joined(separator: " ")
      precondition(words.contains(question), "Question must be visible at \(height)pt with preview=\(preview): \(words)")
      precondition(words.contains("First layout") && words.contains("Second layout"), "Choices must stay visible")
      if preview { precondition(words.contains("Open"), "The preview must retain its Open button") }
      if let output = ProcessInfo.processInfo.environment["BREMEN_QUESTION_RENDER"] {
        try bitmap.representation(using: .png, properties: [:])!.write(
          to: URL(fileURLWithPath: output).appendingPathComponent("question-\(height)-\(preview).png"))
      }
      model.detached()
    }
  }
  // Long questions retain a bounded viewport with scrollable content.
  let host = NSHostingView(rootView: SheetQuestion(text: Array(repeating: question, count: 100).joined(separator: "\n")))
  host.frame = NSRect(x: 0, y: 0, width: 600, height: 180)
  let window = NSWindow(contentRect: host.frame, styleMask: .borderless, backing: .buffered, defer: false)
  window.isReleasedWhenClosed = false
  window.contentView = host
  defer { window.close() }
  host.layoutSubtreeIfNeeded()
  RunLoop.main.run(until: Date().addingTimeInterval(0.05))
  host.layoutSubtreeIfNeeded()
  let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds)!
  host.cacheDisplay(in: host.bounds, to: bitmap)
  func scrollView(_ view: NSView) -> NSScrollView? {
    if let scroll = view as? NSScrollView { return scroll }
    return view.subviews.lazy.compactMap { scrollView($0) }.first
  }
  let scroll = scrollView(host)!
  precondition(scroll.contentView.bounds.height > 0 && scroll.contentView.bounds.height <= 180)
  precondition(scroll.documentView!.bounds.height > scroll.contentView.bounds.height,
    "Long question must scroll: content=\(scroll.documentView!.bounds), viewport=\(scroll.contentView.bounds)")
  scroll.contentView.scroll(to: NSPoint(x: 0, y: scroll.documentView!.bounds.height - scroll.contentView.bounds.height))
  scroll.reflectScrolledClipView(scroll.contentView)
  precondition(scroll.contentView.bounds.minY > 0, "The end of a long question must be reachable")
}
