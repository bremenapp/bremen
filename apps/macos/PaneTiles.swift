import AppKit
import SwiftUI
import UniformTypeIdentifiers

// Split view inside the panel (the canvas's Split view boards). The panel holds
// tiles cut side by side or stacked, each showing one tab. The tab row acts on
// the focused tile. Dragging a file, a file chip or a tile header onto a tile's
// edge splits that tile; dropping on its middle shows the file there. A split
// needs room for two tiles of the minimum size, which is what bounds how many
// there are.

struct PaneTile: Equatable, Identifiable, Codable {
  let id: Int
  var tab: PaneTab
}

// Side by side or stacked; saved with the layout, so not SwiftUI's Axis.
enum PaneAxis: String, Codable { case horizontal, vertical }

indirect enum PaneNode: Equatable, Codable {
  case tile(PaneTile)
  // The first child takes `fraction` of the length along the axis.
  case split(PaneAxis, fraction: Double, PaneNode, PaneNode)
}

extension PaneTab {
  var title: String {
    switch self {
    case .changes: "Changes"
    case .checks: "Checks"
    case .files: "Files"
    }
  }
}

enum PaneEdge: CaseIterable {
  case left, right, top, bottom
  var axis: PaneAxis { self == .left || self == .right ? .horizontal : .vertical }
  var leading: Bool { self == .left || self == .top }
}

struct PaneLayout: Equatable, Codable {
  static let minTile = CGSize(width: 200, height: 140)
  static let gap: CGFloat = 8

  private(set) var root: PaneNode
  private(set) var focused: Int
  private var next: Int

  init(tab: PaneTab = .changes) {
    root = .tile(PaneTile(id: 0, tab: tab))
    focused = 0
    next = 1
  }

  var tiles: [PaneTile] {
    func collect(_ node: PaneNode) -> [PaneTile] {
      switch node {
      case .tile(let tile): return [tile]
      case .split(_, _, let a, let b): return collect(a) + collect(b)
      }
    }
    return collect(root)
  }
  var single: Bool { if case .tile = root { return true } else { return false } }
  var focusedTab: PaneTab {
    get { tiles.first { $0.id == focused }?.tab ?? .changes }
    set { setTab(newValue, for: focused) }
  }

  mutating func focus(_ id: Int) { if tiles.contains(where: { $0.id == id }) { focused = id } }

  mutating func setTab(_ tab: PaneTab, for id: Int) {
    root = Self.map(root) { $0.id == id ? PaneTile(id: id, tab: tab) : $0 }
  }

  // The edges a tile of this size can be split on.
  static func edges(for size: CGSize) -> Set<PaneEdge> {
    var out: Set<PaneEdge> = []
    if size.width >= 2 * minTile.width + gap { out.formUnion([.left, .right]) }
    if size.height >= 2 * minTile.height + gap { out.formUnion([.top, .bottom]) }
    return out
  }

  /// Cuts `target` in two on `edge` and puts a new tile showing `tab` there.
  @discardableResult
  mutating func split(_ target: Int, _ edge: PaneEdge, tab: PaneTab) -> Int? {
    guard tiles.contains(where: { $0.id == target }) else { return nil }
    let id = next
    next += 1
    insert(PaneTile(id: id, tab: tab), at: target, edge)
    focused = id
    return id
  }

  /// Moves a tile next to another; a tile dropped on itself stays.
  mutating func move(_ id: Int, to target: Int, _ edge: PaneEdge) {
    guard id != target, let tile = tiles.first(where: { $0.id == id }),
      tiles.contains(where: { $0.id == target })
    else { return }
    close(id)
    insert(tile, at: target, edge)
    focused = id
  }

  /// Removes a tile; its sibling takes the space. The last tile stays.
  mutating func close(_ id: Int) {
    guard !single else { return }
    func remove(_ node: PaneNode) -> PaneNode? {
      switch node {
      case .tile(let tile): return tile.id == id ? nil : node
      case .split(let axis, let fraction, let a, let b):
        switch (remove(a), remove(b)) {
        case (nil, let rest?), (let rest?, nil): return rest
        case (let a?, let b?): return .split(axis, fraction: fraction, a, b)
        case (nil, nil): return nil
        }
      }
    }
    root = remove(root) ?? root
    if focused == id { focused = tiles.first?.id ?? 0 }
  }

  /// Sets the split at `path` (false = first child, true = second) to `fraction`.
  mutating func resize(_ path: [Bool], to fraction: Double) {
    func walk(_ node: PaneNode, _ path: ArraySlice<Bool>) -> PaneNode {
      guard case .split(let axis, let old, let a, let b) = node else { return node }
      guard let step = path.first else { return .split(axis, fraction: fraction, a, b) }
      let rest = path.dropFirst()
      return step ? .split(axis, fraction: old, a, walk(b, rest)) : .split(axis, fraction: old, walk(a, rest), b)
    }
    root = walk(root, path[...])
  }

  /// Where a file goes: a new tile on `edge` when a tile of `size` has room for
  /// it, else a new tile the other way, else `target` itself, switched to Files.
  mutating func place(at target: Int, _ edge: PaneEdge?, size: CGSize?) -> Int {
    if let edge, let size {
      let room = Self.edges(for: size)
      let other: PaneEdge = edge.axis == .horizontal ? .bottom : .right
      if let chosen = room.contains(edge) ? edge : room.contains(other) ? other : nil,
        let id = split(target, chosen, tab: .files)
      {
        return id
      }
    }
    setTab(.files, for: target)
    focus(target)
    return target
  }

  // Keeps both sides of a split at least `minimum` long.
  static func clamp(_ fraction: Double, length: CGFloat, minimum: CGFloat) -> Double {
    let usable = length - gap
    guard usable > 2 * minimum else { return 0.5 }
    let low = Double(minimum / usable)
    return min(max(fraction, low), 1 - low)
  }

  private mutating func insert(_ tile: PaneTile, at target: Int, _ edge: PaneEdge) {
    func walk(_ node: PaneNode) -> PaneNode {
      switch node {
      case .tile(let current) where current.id == target:
        let added = PaneNode.tile(tile)
        return edge.leading
          ? .split(edge.axis, fraction: 0.5, added, node) : .split(edge.axis, fraction: 0.5, node, added)
      case .tile: return node
      case .split(let axis, let fraction, let a, let b): return .split(axis, fraction: fraction, walk(a), walk(b))
      }
    }
    root = walk(root)
  }

  private static func map(_ node: PaneNode, _ change: (PaneTile) -> PaneTile) -> PaneNode {
    switch node {
    case .tile(let tile): return .tile(change(tile))
    case .split(let axis, let fraction, let a, let b):
      return .split(axis, fraction: fraction, map(a, change), map(b, change))
    }
  }
}

// The panel as it was in one task: open or closed, its tiles and their open
// files. Kept per task across launches, most recent first; the oldest past
// `limit` are let go, since it is display state, not the task's record.
struct PaneMemory: Codable, Equatable {
  static let limit = 200
  struct File: Codable, Equatable {
    let path: [UInt8]
    let name: String
  }
  var task: Int64
  // A task id alone can return in a store made again; the request and folder
  // tell that task apart from an earlier one with the same id.
  var stamp: UInt64
  var open: Bool?
  var layout = PaneLayout()
  var files: [Int: File] = [:]

  // FNV-1a over the task's request and folder: stable across launches.
  static func stamp(request: String, workspace: String) -> UInt64 {
    (request + "\u{0}" + workspace).utf8.reduce(0xcbf2_9ce4_8422_2325) { ($0 ^ UInt64($1)) &* 0x100_0000_01b3 }
  }
}

// MARK: Dragging

// What can be dragged onto a tile. It travels as a private type so a drop
// on the message box or another app carries nothing.
enum PaneDrag: Codable, Equatable {
  case file(path: [UInt8], name: String)
  case threadFile(String)
  case tile(Int)

  // Declared in Info.plist; an undeclared type is not offered to drop targets.
  static let type = UTType(exportedAs: "app.bremen.pane-item")

  func provider() -> NSItemProvider {
    let provider = NSItemProvider()
    let data = (try? JSONEncoder().encode(self)) ?? Data()
    provider.registerDataRepresentation(forTypeIdentifier: Self.type.identifier, visibility: .ownProcess) {
      completion in
      completion(data, nil)
      return nil
    }
    return provider
  }
}

// Splitting from a menu, for the tile a file row sits in or the focused one.
struct PaneSplitKey: EnvironmentKey {
  static let defaultValue: (@MainActor (PaneDrag, PaneEdge) -> Void)? = nil
}
extension EnvironmentValues {
  var paneSplit: (@MainActor (PaneDrag, PaneEdge) -> Void)? {
    get { self[PaneSplitKey.self] }
    set { self[PaneSplitKey.self] = newValue }
  }
}

extension View {
  // "Open in Split Right" and "Open in Split Below" for a file.
  func splitMenu(_ item: PaneDrag, split: (@MainActor (PaneDrag, PaneEdge) -> Void)?) -> some View {
    contextMenu {
      if let split {
        Button("Open in Split Right") { split(item, .right) }
        Button("Open in Split Below") { split(item, .bottom) }
      }
    }
  }
}

// Where a drag over a tile would land: an allowed edge it is near, or the middle.
enum DropZone: Equatable {
  case edge(PaneEdge)
  case middle

  static func at(_ point: CGPoint, in size: CGSize, allowed: Set<PaneEdge>) -> DropZone {
    let distances: [(PaneEdge, CGFloat)] = [
      (.left, point.x / max(size.width, 1)), (.right, 1 - point.x / max(size.width, 1)),
      (.top, point.y / max(size.height, 1)), (.bottom, 1 - point.y / max(size.height, 1)),
    ]
    guard let near = distances.filter({ allowed.contains($0.0) }).min(by: { $0.1 < $1.1 }), near.1 < 0.3 else {
      return .middle
    }
    return .edge(near.0)
  }

  // The part of the tile the dropped item would take.
  func frame(in size: CGSize) -> CGRect {
    let half = CGSize(width: (size.width - PaneLayout.gap) / 2, height: (size.height - PaneLayout.gap) / 2)
    switch self {
    case .middle: return CGRect(origin: .zero, size: size)
    case .edge(.left): return CGRect(x: 0, y: 0, width: half.width, height: size.height)
    case .edge(.right): return CGRect(x: size.width - half.width, y: 0, width: half.width, height: size.height)
    case .edge(.top): return CGRect(x: 0, y: 0, width: size.width, height: half.height)
    case .edge(.bottom): return CGRect(x: 0, y: size.height - half.height, width: size.width, height: half.height)
    }
  }
}

struct TileDrop: DropDelegate {
  let size: CGSize
  let allowed: Set<PaneEdge>
  @Binding var zone: DropZone?
  let drop: @MainActor (PaneDrag, DropZone) -> Void

  func validateDrop(info: DropInfo) -> Bool { info.hasItemsConforming(to: [PaneDrag.type]) }
  func dropUpdated(info: DropInfo) -> DropProposal? {
    let next = DropZone.at(info.location, in: size, allowed: allowed)
    if zone != next { withAnimation(Motion.ease) { zone = next } }
    return DropProposal(operation: .move)
  }
  func dropExited(info: DropInfo) { withAnimation(Motion.ease) { zone = nil } }
  func performDrop(info: DropInfo) -> Bool {
    let target = zone ?? .middle
    withAnimation(Motion.ease) { zone = nil }
    guard let provider = info.itemProviders(for: [PaneDrag.type]).first else { return false }
    provider.loadDataRepresentation(forTypeIdentifier: PaneDrag.type.identifier) { data, _ in
      guard let data, let item = try? JSONDecoder().decode(PaneDrag.self, from: data) else { return }
      Task { @MainActor in drop(item, target) }
    }
    return true
  }
}

// MARK: Tiles

struct PaneNodeView<Tile: View>: View {
  let node: PaneNode
  var path: [Bool] = []
  @Binding var layout: PaneLayout
  let tile: (PaneTile) -> Tile
  @State private var dragStart: Double?

  var body: some View {
    switch node {
    case .tile(let value): tile(value)
    case .split(let axis, let fraction, let a, let b):
      GeometryReader { geo in
        let length = axis == .horizontal ? geo.size.width : geo.size.height
        let first = (length - PaneLayout.gap) * fraction
        let stack = axis == .horizontal ? AnyLayout(HStackLayout(spacing: PaneLayout.gap)) : AnyLayout(VStackLayout(spacing: PaneLayout.gap))
        stack {
          PaneNodeView(node: a, path: path + [false], layout: $layout, tile: tile)
            .frame(width: axis == .horizontal ? first : nil, height: axis == .vertical ? first : nil)
          PaneNodeView(node: b, path: path + [true], layout: $layout, tile: tile)
        }
        .overlay(alignment: .topLeading) { divider(axis, at: first, length: length, fraction: fraction) }
      }
    }
  }

  // The gap between two tiles drags to resize them.
  private func divider(_ axis: PaneAxis, at offset: CGFloat, length: CGFloat, fraction: Double) -> some View {
    let horizontal = axis == .horizontal
    let minimum = horizontal ? PaneLayout.minTile.width : PaneLayout.minTile.height
    return ZStack {
      Color.clear.contentShape(Rectangle())
      Capsule().fill(Palette.fog.opacity(0.5))
        .frame(width: horizontal ? 3 : 28, height: horizontal ? 28 : 3)
    }
    .frame(width: horizontal ? PaneLayout.gap : nil, height: horizontal ? nil : PaneLayout.gap)
    .frame(maxWidth: horizontal ? nil : .infinity, maxHeight: horizontal ? .infinity : nil)
    .offset(x: horizontal ? offset : 0, y: horizontal ? 0 : offset)
    .onHover { inside in
      if inside { (horizontal ? NSCursor.resizeLeftRight : NSCursor.resizeUpDown).push() } else { NSCursor.pop() }
    }
    .gesture(
      DragGesture(minimumDistance: 1)
        .onChanged { value in
          let start = dragStart ?? fraction
          dragStart = start
          let moved = Double((horizontal ? value.translation.width : value.translation.height) / max(length - PaneLayout.gap, 1))
          layout.resize(path, to: PaneLayout.clamp(start + moved, length: length, minimum: minimum))
        }
        .onEnded { _ in dragStart = nil }
    )
    .accessibilityHidden(true)
  }
}

// One tile when the panel is split: a sheet with a small header naming what it
// shows, dragged by that header, closed with ×. The name is a menu that picks
// what the tile shows; the panel's tab row is gone while it is split, so each
// name appears once. The focused tile, where files from the thread open, has
// an ink ring.
struct PaneTileFrame<Content: View>: View {
  let title: String
  let symbol: String
  let id: Int
  let tab: PaneTab
  let pick: @MainActor (PaneTab) -> Void
  // The Changes tile keeps the full diff the tab row offered.
  let fullDiff: (@MainActor () -> Void)?
  // A lone tile has no header, sheet or ring of its own; the panel is its sheet.
  let chrome: Bool
  // Content with its own header row, an open file, takes the tile's × and drag.
  let ownHeader: Bool
  // A tile along the top has a toolbar-high header; the one in the corner leaves
  // room at its end for the panel's B.
  let atTop: Bool
  let door: Bool
  let focused: Bool
  let close: @MainActor () -> Void
  let drop: @MainActor (PaneDrag, DropZone) -> Void
  @ViewBuilder let content: Content
  @State private var zone: DropZone?

  var body: some View {
    GeometryReader { geo in
      Group {
        if chrome { framed } else { content }
      }
      .frame(width: geo.size.width, height: geo.size.height, alignment: .top)
      .overlay(alignment: .topLeading) { zoneMark(geo.size) }
      .onDrop(
        of: [PaneDrag.type],
        delegate: TileDrop(size: geo.size, allowed: PaneLayout.edges(for: geo.size), zone: $zone, drop: drop))
      .preference(key: TileFrames.self, value: [id: geo.frame(in: .global)])
      // A drop that reshapes the tiles can leave a tile's zone behind; a
      // tile that changes size or reappears starts without one.
      .onChange(of: geo.size) { _, _ in zone = nil }
      .onAppear { zone = nil }
    }
  }

  private var framed: some View {
    VStack(spacing: 0) {
      if !ownHeader { header }
      content.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .environment(\.tileChrome, ownHeader ? TileChrome(id: id, close: close, height: headerHeight, trailing: trailing) : nil)
    }
    .background(Palette.sheet)
    .clipShape(RoundedRectangle(cornerRadius: Elevation.radius, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: Elevation.radius, style: .continuous)
        .strokeBorder(focused ? Palette.brand : Palette.rule, lineWidth: focused ? 1.5 : 0.5)
    }
    .shadow(color: .black.opacity(0.05), radius: 6, y: 2)
  }

  @ViewBuilder private var header: some View {
    HStack(spacing: 6) {
      Menu {
        ForEach(PaneTab.allCases, id: \.self) { option in
          Button {
            pick(option)
          } label: {
            if option == tab { Label(option.title, systemImage: "checkmark") } else { Text(option.title) }
          }
        }
      } label: {
        HStack(spacing: 6) {
          Image(systemName: symbol).font(.system(size: 10.5)).foregroundStyle(Palette.fog)
          Text(title).font(Typeface.text(12, focused ? .medium : .regular))
            .foregroundStyle(focused ? Palette.black : Palette.fog).lineLimit(1).truncationMode(.head)
        }
      }
      // A borderless menu drops extra label images, so the system indicator shows it opens.
      .menuStyle(.borderlessButton).menuIndicator(.visible).fixedSize()
      .accessibilityLabel("\(title), change what this tile shows")
      Spacer(minLength: 4)
      if let fullDiff {
        Button(action: fullDiff) {
          Image(systemName: "arrow.up.left.and.arrow.down.right").font(.system(size: 10))
            .frame(width: 20, height: 20).contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.ghost, radius: 5)).foregroundStyle(Palette.fog)
        .help("Full diff").accessibilityLabel("Full diff")
      }
      Button(action: close) {
        Image(systemName: "xmark").font(.system(size: 9, weight: .semibold))
          .frame(width: 20, height: 20).contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.ghost, radius: 5)).foregroundStyle(Palette.fog)
      .tip("Close tile").accessibilityLabel("Close \(title)")
    }
    .padding(.leading, 10).padding(.trailing, trailing).frame(height: headerHeight)
    .contentShape(Rectangle())
    .onDrag { PaneDrag.tile(id).provider() }
    Rectangle().fill(Palette.rule).frame(height: 1)
  }

  private var headerHeight: CGFloat { atTop ? Toolbar.height : 30 }
  private var trailing: CGFloat { door ? 44 : 6 }

  @ViewBuilder private func zoneMark(_ size: CGSize) -> some View {
    if let zone {
      let rect = zone.frame(in: size).insetBy(dx: 6, dy: 6)
      RoundedRectangle(cornerRadius: 8).fill(Palette.brand.opacity(0.06))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.brand.opacity(0.35), lineWidth: 1.5))
        .frame(width: rect.width, height: rect.height)
        .offset(x: rect.minX, y: rect.minY)
        .allowsHitTesting(false)
    }
  }
}

// Where each tile is in the window, for menu splits and click focus.
struct TileFrames: PreferenceKey {
  static let defaultValue: [Int: CGRect] = [:]
  static func reduce(value: inout [Int: CGRect], nextValue: () -> [Int: CGRect]) {
    value.merge(nextValue()) { $1 }
  }
}

// A click anywhere in a tile focuses it, including on code, text and Quick
// Look, which take the click before SwiftUI sees it.
struct TileClickFocus: ViewModifier {
  let frames: [Int: CGRect]
  let focus: @MainActor (Int) -> Void
  // The monitor outlives this value, so it reads the latest frames from here.
  @MainActor private final class Latest {
    var frames: [Int: CGRect] = [:]
    var focus: @MainActor (Int) -> Void = { _ in }
  }
  @State private var latest = Latest()
  @State private var monitor: Any?
  func body(content: Content) -> some View {
    let _ = update()
    return content
      .onAppear {
        let latest = latest
        monitor = NSEvent.addLocalMonitorForEvents(matching: .leftMouseDown) { event in
          if let height = event.window?.contentView?.bounds.height {
            let point = CGPoint(x: event.locationInWindow.x, y: height - event.locationInWindow.y)
            MainActor.assumeIsolated {
              if let id = latest.frames.first(where: { $0.value.contains(point) })?.key { latest.focus(id) }
            }
          }
          return event
        }
      }
      .onDisappear {
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
      }
  }
  private func update() {
    latest.frames = frames
    latest.focus = focus
  }
}

// The tile an open file's header stands in for: it closes and drags the tile.
struct TileChrome: Sendable {
  let id: Int
  let close: @MainActor () -> Void
  let height: CGFloat
  let trailing: CGFloat
}
struct TileChromeKey: EnvironmentKey {
  static let defaultValue: TileChrome? = nil
}
extension EnvironmentValues {
  var tileChrome: TileChrome? {
    get { self[TileChromeKey.self] }
    set { self[TileChromeKey.self] = newValue }
  }
}
