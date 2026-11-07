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
  // A solid image lets the render check measure the preview in screen points.
  let image = NSImage(size: NSSize(width: 32, height: 32))
  image.lockFocus()
  NSColor.magenta.setFill()
  NSRect(x: 0, y: 0, width: 32, height: 32).fill()
  image.unlockFocus()
  let draft = NSBitmapImageRep(data: image.tiffRepresentation!)!
  try draft.representation(using: .png, properties: [:])!.write(to: directory.appendingPathComponent("draft.png"))
  let question = "Which layout should we use?"
  for height in [800, 600] {
    for path in [nil, "draft.md", "draft.png"] {
      let preview = path != nil
      let native = FakeNative()
      let model = AppModel(native: native)
      model.shown(); model.open(); native.reply("open", fixtureHome())
      guard case .object(var control) = fixtureControl("question"), case .object(var task) = view("question") else { preconditionFailure() }
      control["running"] = .bool(true)
      control["question"] = .string(question)
      control["question_options"] = fixtureJSON("""
        [{"label":"First layout","description":"Keep the navigation","recommended":true,"preview":\(path.map { "\"\($0)\"" } ?? "null")},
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
      let rendered = try renderQuestionSheet(host)
      let bitmap = rendered.bitmap
      let words = rendered.words
      precondition(words.contains(question), "Question must be visible at \(height)pt with preview=\(preview): \(words)")
      precondition(words.contains("First layout") && words.contains("Second layout"), "Choices must stay visible")
      if preview { precondition(words.contains("Open"), "The preview must retain its Open button") }
      if let output = ProcessInfo.processInfo.environment["BREMEN_QUESTION_RENDER"] {
        try bitmap.representation(using: .png, properties: [:])!.write(
          to: URL(fileURLWithPath: output).appendingPathComponent("question-\(height)-\(path ?? "none").png"))
      }
      if path == "draft.png" {
        let rows = (0..<bitmap.pixelsHigh).filter { y in
          stride(from: 0, to: bitmap.pixelsWide, by: 8).contains { x in
            guard let color = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { return false }
            return color.redComponent > 0.8 && color.greenComponent < 0.5 && color.blueComponent > 0.8
          }
        }
        let previewHeight = CGFloat(rows.count) * host.bounds.height / CGFloat(bitmap.pixelsHigh)
        if height == 800 {
          precondition(abs(previewHeight - 260) <= 2,
            "With room available the preview must grow to 260pt, got \(previewHeight)pt")
        } else {
          precondition(previewHeight >= 38 && previewHeight < 258,
            "The preview must shrink in a short window, got \(previewHeight)pt")
        }
      }
      if height == 800 && path == "draft.md" {
        // Send clicks to this test window, kept offscreen so it does not cover the app.
        let window = NSWindow(contentRect: NSRect(x: -10000, y: -10000, width: 1100, height: height),
          styleMask: .borderless, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = host
        window.orderFront(nil)
        defer { window.close() }
        var selected = try renderQuestionSheet(host)
        precondition(selected.words.contains("A sample draft"), "Before a choice, show the first offered draft")
        func click(_ label: String) throws {
          guard let line = selected.lines.first(where: { $0.topCandidates(1).first?.string.contains(label) == true }) else {
            preconditionFailure("Missing clickable text: \(label)")
          }
          let box = line.boundingBox
          let point = NSPoint(x: box.midX * host.bounds.width,
            y: (host.isFlipped ? 1 - box.midY : box.midY) * host.bounds.height)
          // Queue both events before dispatch: text fields track the mouse synchronously.
          for type: NSEvent.EventType in [.leftMouseDown, .leftMouseUp] {
            let event = NSEvent.mouseEvent(with: type, location: host.convert(point, to: nil), modifierFlags: [],
              timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
              context: nil, eventNumber: 0, clickCount: 1, pressure: type == .leftMouseDown ? 1 : 0)!
            NSApp.postEvent(event, atStart: false)
          }
          while let event = NSApp.nextEvent(matching: [.leftMouseDown, .leftMouseUp],
            until: .distantPast, inMode: .default, dequeue: true) {
            window.sendEvent(event)
          }
          selected = try renderQuestionSheet(host)
        }
        for (choice, visible) in [("First layout", true), ("Second layout", false), ("First layout", true)] {
          try click(choice)
          precondition(selected.words.contains("A sample draft") == visible,
            "The preview must match \(choice): \(selected.words)")
          precondition(selected.words.contains("Open") == visible,
            "Open must appear only with the selected draft: \(selected.words)")
        }
        try click("Second layout")
        try click("Type your own answer")
        guard let input = window.firstResponder as? any NSTextInputClient else {
          preconditionFailure("The answer field must accept text")
        }
        input.insertText("My own layout", replacementRange: NSRange(location: NSNotFound, length: 0))
        selected = try renderQuestionSheet(host)
        precondition(selected.words.contains("My own layout"), "The typed answer must be visible")
        precondition(selected.words.contains("A sample draft") && selected.words.contains("Open"),
          "Typing an answer must restore the first offered draft: \(selected.words)")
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

private func renderQuestionSheet(
  _ host: NSView
) throws -> (bitmap: NSBitmapImageRep, words: String, lines: [VNRecognizedTextObservation]) {
  host.layoutSubtreeIfNeeded()
  RunLoop.main.run(until: Date().addingTimeInterval(0.05))
  host.layoutSubtreeIfNeeded()
  let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds)!
  host.cacheDisplay(in: host.bounds, to: bitmap)
  let read = VNRecognizeTextRequest()
  read.recognitionLevel = .accurate
  try VNImageRequestHandler(cgImage: bitmap.cgImage!).perform([read])
  let words = (read.results ?? []).compactMap { $0.topCandidates(1).first?.string }.joined(separator: " ")
  return (bitmap, words, read.results ?? [])
}
