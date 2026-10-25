import AppKit
import SwiftUI

// AppKit distinguishes user scrolling from LazyVStack's estimated-height and
// anchor corrections on macOS 14 too. Geometry changes alone never fetch pages.
struct TrunkScrollObserver: NSViewRepresentable {
  var initialLoading: Bool
  var historyLoading: Bool
  var earlier: (() -> Void)?
  var restore: (String) -> Void

  func makeNSView(context: Context) -> TrunkScrollView { TrunkScrollView() }
  func updateNSView(_ view: TrunkScrollView, context: Context) {
    let finished = view.historyLoading && !historyLoading
    view.initialLoading = initialLoading
    view.historyLoading = historyLoading
    view.earlier = earlier
    view.restore = restore
    if finished { view.restorePosition() }
    view.scheduleSample()
  }
  static func dismantleNSView(_ view: TrunkScrollView, coordinator: ()) { view.detach() }
}

final class TrunkScrollView: NSView {
  var initialLoading = true { didSet { if initialLoading { armed = false; anchor = nil } } }
  var historyLoading = false
  var earlier: (() -> Void)?
  var restore: ((String) -> Void)?
  private var anchor: (id: String, y: CGFloat)?
  private weak var scroll: NSScrollView?
  private var offset: CGFloat?
  private var movedUp = false
  private var armed = false
  private var scheduled = false

  override func hitTest(_ point: NSPoint) -> NSView? { nil }
  override func viewDidMoveToWindow() { super.viewDidMoveToWindow(); scheduleSample() }
  override func layout() { super.layout(); scheduleSample() }

  func detach() {
    NotificationCenter.default.removeObserver(self)
    scroll = nil
    offset = nil
    armed = false
    anchor = nil
  }

  func scheduleSample() {
    guard !scheduled else { return }
    scheduled = true
    DispatchQueue.main.async { [weak self] in
      guard let self else { return }
      self.scheduled = false
      self.sample()
    }
  }

  private func sample() {
    guard window != nil, let enclosing = enclosingScrollView else { return }
    if scroll !== enclosing {
      detach()
      scroll = enclosing
      let center = NotificationCenter.default
      center.addObserver(self, selector: #selector(boundsChanged),
        name: NSView.boundsDidChangeNotification, object: enclosing.contentView)
      center.addObserver(self, selector: #selector(userScrolled),
        name: NSScrollView.didLiveScrollNotification, object: enclosing)
    }
    if historyLoading && anchor == nil { anchor = visibleAnchor() }
    restoreAnchor()
    recordOffset()
    movedUp = false
    guard !initialLoading, let document = enclosing.documentView else { return }
    // Arm only after the initial bottom anchor has reached the laid-out content.
    if document.bounds.maxY - enclosing.documentVisibleRect.maxY <= 2 { armed = true }
  }

  private func recordOffset() {
    guard let scroll else { return }
    let next = scroll.documentVisibleRect.minY
    if let offset, next != offset { movedUp = next < offset }
    offset = next
  }

  private func rowFrames() -> [(String, CGRect)] {
    guard let document = scroll?.documentView else { return [] }
    func visit(_ view: NSView) -> [(String, CGRect)] {
      guard !view.isHidden else { return [] }
      if let row = view as? TrunkRowAnchorView {
        return row.visibleRect.isEmpty ? [] : [(row.id, row.convert(row.bounds, to: document))]
      }
      return view.subviews.flatMap(visit)
    }
    return visit(document)
  }

  private func visibleAnchor() -> (id: String, y: CGFloat)? {
    guard let visible = scroll?.documentVisibleRect else { return nil }
    guard let row = rowFrames().filter({ $0.0 != "gap" && $0.1.intersects(visible) }).min(by: { $0.1.minY < $1.1.minY }) else { return nil }
    return (row.0, row.1.minY - visible.minY)
  }

  func restorePosition() {
    // Re-materialize the saved row even if lazy layout temporarily placed it
    // outside the viewport. Then retain the partially visible row's offset.
    DispatchQueue.main.async { [weak self] in
      guard let self, let anchor = self.anchor, self.window != nil else { return }
      self.restore?(anchor.id)
      self.scroll?.layoutSubtreeIfNeeded()
      self.restoreAnchor()
      self.scheduleSample()
    }
  }

  private func restoreAnchor() {
    guard let anchor, let scroll, let frame = rowFrames().first(where: { $0.0 == anchor.id })?.1 else { return }
    var bounds = scroll.contentView.bounds
    bounds.origin.y = frame.minY - anchor.y
    let point = scroll.contentView.constrainBoundsRect(bounds).origin
    guard abs(point.y - scroll.contentView.bounds.minY) > 0.5 else { return }
    scroll.contentView.scroll(to: point)
    scroll.reflectScrolledClipView(scroll.contentView)
  }

  @objc private func boundsChanged() { recordOffset(); scheduleSample() }

  @objc private func userScrolled() {
    recordOffset()
    // A reader may move again while the request is in flight. Preserve that
    // current row, and release the saved anchor on their next scroll afterward.
    anchor = historyLoading ? visibleAnchor() : nil
    defer { movedUp = false }
    guard armed, !initialLoading, movedUp, let offset, offset < 284, let earlier else { return }
    anchor = visibleAnchor()
    earlier()
  }
}

// A native frame for the materialized rows lets us retain the partial-row
// offset too; scrolling to an ID alone aligns that row to the viewport edge.
struct TrunkRowAnchor: NSViewRepresentable {
  let id: String
  func makeNSView(context: Context) -> TrunkRowAnchorView { TrunkRowAnchorView() }
  func updateNSView(_ view: TrunkRowAnchorView, context: Context) { view.id = id }
}
final class TrunkRowAnchorView: NSView {
  var id = ""
  override func hitTest(_ point: NSPoint) -> NSView? { nil }
}
