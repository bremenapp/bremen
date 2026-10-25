import AppKit
import SwiftUI
@testable import Sitta
@testable import NativeFixtures

@MainActor func checkTrunkScrolling() {
  _ = NSApplication.shared
  let native = FakeNative()
  let model = AppModel(native: native)
  let execution = fixtureJSON(#"""
    {"reference":{"id":1,"revision":1},"config":{"name":"Fixture","instructions":"",
     "orchestrator":"lead","preferences":{"model":{"mode":"sitta"},"effort":{"mode":"sitta"}},
     "roles":[],"composition":"saved_team","runtime_models":null}}
    """#)
  model.shown()
  model.open()
  native.reply("open", fixtureHome())
  model.openTask(1)
  func entries(_ range: ClosedRange<Int>) -> [JSON] {
    range.map { number in
      guard case .object(var fields) = fixtureEntry(number) else { fatalError() }
      fields["kind"] = .string("waiting")
      fields["text"] = .string("Row \(number)\n" + String(repeating: "Detail \(number)\n", count: number % 4))
      return .object(fields)
    }
  }
  func page(_ range: ClosedRange<Int>, more: Bool = false) -> JSON {
    guard case .object(var fields) = fixturePage(entries(range), seq: Int64(range.upperBound), hasMore: more),
      case .object(var cursor) = fields["cursor"]!, case .object(var task) = fields["task"]! else { fatalError() }
    cursor["task_id"] = .integer(model.selected!)
    task["id"] = .integer(model.selected!)
    fields["cursor"] = .object(cursor)
    fields["task"] = .object(task)
    return .object(fields)
  }
  func replyPage(_ range: ClosedRange<Int>, more: Bool = false) -> JSON {
    guard case .object(var fields) = view("scroll") else { fatalError() }
    fields["timeline"] = page(range, more: more)
    return .object(fields)
  }
  native.reply("open_task", replyPage(301...400, more: true))
  model.history(before: 301)
  precondition(model.initialTrunkPages && native.sentCount("history") == 0,
    "Opening pages must reject history requests even before the view gate")
  model.poll()
  native.reply("poll", replyPage(401...586))
  precondition(!model.initialTrunkPages && model.timeline.rows.count == 200,
    "Initial pages must keep the 200-row window")
  native.reply("task_execution", execution)
  let host = NSHostingView(rootView: TaskThread(model: model))
  let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 700, height: 420),
    styleMask: [.borderless], backing: .buffered, defer: false)
  window.isReleasedWhenClosed = false
  window.contentView = host
  window.orderFront(nil)
  defer {
    window.close()
    model.detached()
    if native.count("detach") > 0 { native.reply("detach", .object(["detached": .bool(true)])) }
  }
  func settle() {
    for _ in 0..<30 {
      host.layoutSubtreeIfNeeded()
      RunLoop.main.run(until: Date().addingTimeInterval(0.01))
    }
  }
  func observer(_ view: NSView) -> TrunkScrollView? {
    if let result = view as? TrunkScrollView { return result }
    return view.subviews.lazy.compactMap(observer).first
  }
  func scrollView() -> NSScrollView { observer(host)!.enclosingScrollView! }
  func loaders(_ view: NSView) -> [NSProgressIndicator] {
    guard !view.isHidden else { return [] }
    if let loader = view as? NSProgressIndicator { return loader.visibleRect.isEmpty ? [] : [loader] }
    return view.subviews.flatMap(loaders)
  }
  func rowViews(_ view: NSView) -> [TrunkRowAnchorView] {
    if let row = view as? TrunkRowAnchorView { return [row] }
    return view.subviews.flatMap(rowViews)
  }
  func lastRowVisible(_ scroll: NSScrollView) -> Bool {
    guard let row = rowViews(host).first(where: { $0.id == model.trunk.last?.id }) else { return false }
    return row.convert(row.bounds, to: scroll.documentView).intersects(scroll.documentVisibleRect)
  }
  func bottom(_ scroll: NSScrollView) -> Bool {
    scroll.documentView!.bounds.maxY - scroll.documentVisibleRect.maxY < 2
  }
  func move(_ scroll: NSScrollView, to y: CGFloat, user: Bool = false) {
    if user {
      let delta = Int32(scroll.documentVisibleRect.minY - y)
      let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel,
        wheelCount: 1, wheel1: delta, wheel2: 0, wheel3: 0)!
      let point = window.convertPoint(toScreen: NSPoint(x: 350, y: 210))
      event.location = CGPoint(x: point.x, y: (NSScreen.screens.first?.frame.height ?? 0) - point.y)
      event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(window.windowNumber))
      event.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
      scroll.scrollWheel(with: NSEvent(cgEvent: event)!)
    } else {
      scroll.contentView.scroll(to: NSPoint(x: 0, y: y))
      scroll.reflectScrolledClipView(scroll.contentView)
    }
    settle()
  }
  settle()
  var scroll = scrollView()
  precondition(model.trunk.count >= 200 && scroll.documentView!.bounds.height > 420)
  precondition(bottom(scroll) && lastRowVisible(scroll), "Opening a long thread must include its last row")
  precondition(native.sentCount("history") == 0 && !model.historyLoading, "Initial layout must not load history")
  move(scroll, to: 0)
  precondition(loaders(host).isEmpty, "Opening a task must not render the earlier-history loader")
  move(scroll, to: 150)
  precondition(native.sentCount("history") == 0, "Programmatic/layout movement must not load history")
  move(scroll, to: 220, user: true)
  precondition(native.sentCount("history") == 0, "Downward scrolling near the top must not fetch history")
  NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
  precondition(native.sentCount("history") == 0, "A stationary offset must not fetch history")
  let oldObserver = observer(host)!
  model.openTask(2)
  settle()
  precondition(native.sentCount("history") == 0, "An empty opening render must not fetch history")
  native.reply("open_task", replyPage(201...250))
  native.reply("task_execution", execution)
  settle()
  scroll = scrollView()
  precondition(observer(host) !== oldObserver, "A different task needs a new scroll identity")
  precondition(model.trunk.count >= 50 && scroll.documentView!.bounds.height > 420)
  precondition(bottom(scroll) && lastRowVisible(scroll), "Switching tasks must include the last row")
  precondition(native.sentCount("history") == 0, "Switching tasks must not fetch history")
  let sameObserver = observer(host)!
  model.poll()
  native.reply("poll", replyPage(251...251))
  settle()
  precondition(observer(host) === sameObserver, "Polling must retain the task's scroll identity")
  precondition(lastRowVisible(scroll), "Polling at the bottom must keep the latest row in view")
  move(scroll, to: 220, user: true)
  precondition(native.sentCount("history") == 1 && model.historyLoading, "Upward user scrolling must show the loader and request a page")
  move(scroll, to: 0, user: true)
  precondition(!loaders(host).isEmpty && native.sentCount("history") == 1, "Only a pending user request renders the loader")
  move(scroll, to: 220, user: true)
  func viewport() -> Data {
    // Exclude the scrollbar, whose thumb changes length when the page arrives.
    let rect = host.bounds.insetBy(dx: 30, dy: 4)
    let bitmap = host.bitmapImageRepForCachingDisplay(in: rect)!
    host.cacheDisplay(in: rect, to: bitmap)
    return bitmap.representation(using: .png, properties: [:])!
  }
  // Compare the visible rows themselves, including partially clipped rows.
  // Matching pixels require their content and screen positions to stay fixed.
  let before = viewport()
  native.reply("history", page(151...200, more: true))
  settle()
  let after = viewport()
  precondition(before == after, "Prepending must retain the visible rows' screen positions")
  precondition(native.sentCount("history") == 1, "Prepending must not cascade history requests")
  precondition(!model.historyLoading && loaders(host).isEmpty, "The loader must disappear when the page completes")
  move(scroll, to: 210, user: true)
  precondition(native.sentCount("history") == 2 && model.historyLoading)
  // Moving down while a request is pending changes the row we must preserve.
  move(scroll, to: scroll.documentVisibleRect.minY + 130, user: true)
  let whileWaiting = viewport()
  native.reply("history", page(51...150, more: true))
  settle()
  precondition(whileWaiting == viewport(), "A pending page must preserve the reader's latest position")
  precondition(native.sentCount("history") == 2 && !model.historyLoading)
  precondition(model.timeline.rows.count == 201, "Only user-loaded history may extend the window")
  model.poll()
  native.reply("poll", replyPage(252...252))
  settle()
  precondition(model.timeline.rows.count == 201 && native.sentCount("history") == 2)
  // Quit confirmation can be cancelled after the read completes. Its loader
  // must clear even though content updates are suspended during confirmation.
  model.history(before: model.firstSequence)
  precondition(model.historyLoading)
  model.closing = true
  native.reply("history", page(1...50))
  precondition(!model.historyLoading)
  model.closing = false
  print("Native trunk scroll checks passed")
}
