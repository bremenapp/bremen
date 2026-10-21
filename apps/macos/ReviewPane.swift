import AppKit
import SwiftUI

// The panel on the right: what changed, what the checks said and the
// workspace's files. The B in the window's top right corner opens it, and tabs
// across its top pick what it shows.

enum PaneTab: String, CaseIterable, Codable { case changes, checks, files }

enum ReviewPane {
  static let minWidth: CGFloat = 280
  static let maxWidth: CGFloat = 640
  static let defaultWidth: CGFloat = 320
  // An open file widens the panel to a reading width without changing the saved one.
  static let readingWidth: CGFloat = 560
  static func clamp(_ width: Double) -> CGFloat { min(max(CGFloat(width), minWidth), maxWidth) }
  static func shown(_ width: Double, reading: Bool) -> CGFloat {
    reading ? max(clamp(width), readingWidth) : clamp(width)
  }
}

// Facts the B and the panel read from the task.
@MainActor struct ReviewFacts {
  let files: [FileChange]
  let checks: [TimelineCheck]

  init(_ model: AppModel) {
    files = model.changes?.files ?? []
    var checks: [TimelineCheck] = []
    for item in model.trunk {
      guard case .branch(let branch) = item else { continue }
      for block in branch.blocks { if case .check(let check) = block { checks.append(check) } }
    }
    self.checks = checks
  }

  var added: UInt64 { files.reduce(0) { $0 + ($1.additions ?? 0) } }
  var deleted: UInt64 { files.reduce(0) { $0 + ($1.deletions ?? 0) } }
  var failed: Int { checks.filter { $0.state == .failed }.count }
}

// The Bremen B in the window's top right corner opens and closes the panel:
// at the conversation's top right while the panel is closed, at the end of
// the panel's header while it is open, so it does not move. It shows a red
// dot while a check has failed and the panel is closed. Sending a task's first
// request carries the new task screen's B to this corner under its own flight
// id, so the large mark never pairs with this one.
struct PaneDoor: View {
  static let flight = "pane-door"
  let failed: Bool
  let open: Bool
  let toggle: () -> Void
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var body: some View {
    Button(action: toggle) {
      BremenMark().fill(BremenMark.brass).frame(width: 20, height: 20).flight(Self.flight)
        .overlay(alignment: .topTrailing) {
          if failed {
            Circle().fill(Palette.red).frame(width: 6, height: 6)
              .overlay(Circle().strokeBorder(Palette.sheet, lineWidth: 1.5).padding(-1.5))
              .offset(x: 1, y: 1)
              .transition(.scale(scale: 0.2).combined(with: .opacity))
          }
        }
        .frame(width: 28, height: 28).contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.ghost, radius: 7))
    .animation(reduceMotion ? nil : Motion.spring, value: failed)
    .tip(open ? "Hide panel, ⌥⌘0" : "Show panel, ⌥⌘0")
    .accessibilityLabel(open ? "Hide Panel" : failed ? "Show Panel, a check failed" : "Show Panel")
  }
}

struct TaskPane: View {
  static let tabFlight = "pane-tab"
  @ObservedObject var model: AppModel
  @Binding var layout: PaneLayout
  // The size each tile had when last drawn, so a menu split knows its room.
  @Binding var tileSizes: [Int: CGSize]
  @Binding var width: Double
  // Whether an open file may widen the panel; the window decides.
  let reading: Bool
  let close: () -> Void
  @State private var dragStart: Double?
  // The other tabs follow the selected one in, a beat apart.
  @State private var settled = false
  @State private var forward = true
  @State private var tileFrames: [Int: CGRect] = [:]
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    let facts = ReviewFacts(model)
    VStack(alignment: .leading, spacing: 0) {
      // Split tiles name themselves and rise to the top, so the tab row is
      // only for a lone tile.
      if layout.single {
        HStack(spacing: 2) {
          tabs(facts)
          door
        }
        .padding(.leading, 10).padding(.trailing, 12).frame(height: Toolbar.height)
      }
      // One tile fills the sheet; split tiles sit on the paper as sheets of their own.
      PaneNodeView(node: layout.root, layout: $layout) { tile in
        PaneTileFrame(
          title: title(tile), symbol: symbol(tile), id: tile.id, tab: tile.tab,
          pick: { tab in pick(tab, for: tile.id) },
          fullDiff: tile.tab == .changes && !facts.files.isEmpty ? { model.diff() } : nil,
          chrome: !layout.single,
          ownHeader: tile.tab == .files && model.previews[tile.id] != nil,
          atTop: top.contains(tile.id), door: tile.id == corner,
          focused: tile.id == layout.focused, close: { closeTile(tile.id) }, drop: { drop($0, $1, on: tile.id) }
        ) {
          content(tile, facts)
        }
      }
      .onPreferenceChange(TileFrames.self) { frames in
        tileFrames = frames
        tileSizes = frames.mapValues(\.size)
      }
      .modifier(TileClickFocus(frames: layout.single ? [:] : tileFrames) { id in layout.focus(id) })
    }
    // Split, the B sits at the end of the top right tile's header.
    .overlay(alignment: .topTrailing) {
      if !layout.single { door.padding(.trailing, 12).frame(height: Toolbar.height) }
    }
    .frame(width: ReviewPane.shown(width, reading: reading))
    .animation(reduceMotion ? nil : Motion.spring, value: reading)
    .frame(maxHeight: .infinity, alignment: .top)
    .background { if layout.single { Color.clear.onPaper(clip: false) } }
    // The gap belongs to the panel, so it slides in with it and holds the grip.
    .padding(.leading, Elevation.margin)
    .overlay(alignment: .leading) { grip }
    .onAppear {
      settled = true
      showFiles()
    }
    .onDisappear { model.filesShown = false }
    .onChange(of: layout) { _, _ in showFiles() }
  }

  @ViewBuilder private func tabs(_ facts: ReviewFacts) -> some View {
    slot(.changes, "Changes") {
      if !facts.files.isEmpty {
        Text("+\(facts.added)").foregroundStyle(layout.focusedTab == .changes ? Palette.onBrand : Palette.added)
      }
    }
    slot(.checks, "Checks") {
      if facts.failed > 0 { Circle().fill(Palette.red).frame(width: 6, height: 6) }
    }
    slot(.files, "Files") { EmptyView() }
    Spacer(minLength: 4)
    if layout.focusedTab == .changes, !facts.files.isEmpty {
      Button(action: model.diff) {
        Image(systemName: "arrow.up.left.and.arrow.down.right").font(.system(size: 11))
          .frame(width: 26, height: 26).contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
      .help("Full diff").accessibilityLabel("Full diff")
    }
  }

  private func pick(_ tab: PaneTab, for id: Int) {
    let order = PaneTab.allCases
    let current = layout.tiles.first { $0.id == id }?.tab ?? tab
    forward = (order.firstIndex(of: tab) ?? 0) > (order.firstIndex(of: current) ?? 0)
    layout.focus(id)
    withAnimation(reduceMotion ? nil : Motion.spring) { layout.setTab(tab, for: id) }
  }

  // The trailing inset matches the conversation's bar, so the B stays put.
  private var door: some View { PaneDoor(failed: false, open: true, toggle: close) }

  // Tiles along the top of the panel, and the one in its top right corner.
  private var top: Set<Int> {
    guard let edge = tileFrames.values.map(\.minY).min() else { return [] }
    return Set(tileFrames.filter { abs($0.value.minY - edge) < 1 }.keys)
  }
  private var corner: Int? {
    tileFrames.filter { top.contains($0.key) }.max { $0.value.maxX < $1.value.maxX }?.key
  }

  // The workspace list is read while any tile shows Files.
  private func showFiles() { model.filesShown = layout.tiles.contains { $0.tab == .files } }

  // A tab to the right brings its content in from the right.
  private func content(_ tile: PaneTile, _ facts: ReviewFacts) -> some View {
    ZStack(alignment: .top) {
      Group {
        switch tile.tab {
        case .changes: ChangesPane(changes: model.changes)
        case .checks: ChecksPane(checks: facts.checks)
        case .files: FilesPane(model: model, tile: tile.id).id(model.selected)
        }
      }
      .id(tile.tab)
      .transition(
        reduceMotion
          ? .identity
          : .asymmetric(insertion: .offset(x: forward ? 16 : -16).combined(with: .opacity), removal: .opacity))
    }
    .frame(maxHeight: .infinity, alignment: .top)
    .environment(\.paneSplit) { item, edge in place(item, on: tile.id, edge) }
  }

  private func title(_ tile: PaneTile) -> String {
    switch tile.tab {
    case .changes: return "Changes"
    case .checks: return "Checks"
    case .files: return model.previews[tile.id].map { ($0.name as NSString).lastPathComponent } ?? "Files"
    }
  }
  private func symbol(_ tile: PaneTile) -> String {
    switch tile.tab {
    case .changes: return "plus.forwardslash.minus"
    case .checks: return "checkmark.circle"
    case .files: return model.previews[tile.id].map { FileKind(name: $0.name).symbol } ?? "folder"
    }
  }

  private func closeTile(_ id: Int) {
    model.closeFile(tile: id)
    withAnimation(reduceMotion ? nil : Motion.spring) { layout.close(id) }
  }

  private func drop(_ item: PaneDrag, _ zone: DropZone, on target: Int) {
    if case .tile(let id) = item {
      guard case .edge(let edge) = zone else { return }
      withAnimation(reduceMotion ? nil : Motion.spring) { layout.move(id, to: target, edge) }
      return
    }
    if case .edge(let edge) = zone { place(item, on: target, edge) } else { place(item, on: target, nil) }
  }

  // A file from a row, a chip or a drop opens in a new tile on `edge` when
  // there is room, otherwise in the tile itself.
  private func place(_ item: PaneDrag, on target: Int, _ edge: PaneEdge?) {
    var tile = target
    withAnimation(reduceMotion ? nil : Motion.spring) {
      tile = layout.place(at: target, edge, size: tileSizes[target])
    }
    model.open(item, tile: tile)
  }

  // Dragging the left edge widens the panel; the width is remembered.
  private var grip: some View {
    Color.clear.frame(width: 8).contentShape(Rectangle())
      .onHover { inside in if inside { NSCursor.resizeLeftRight.push() } else { NSCursor.pop() } }
      .gesture(
        DragGesture(minimumDistance: 1, coordinateSpace: .global)
          .onChanged { value in
            let start = dragStart ?? width
            dragStart = start
            width = Double(ReviewPane.clamp(start - value.translation.width))
          }
          .onEnded { _ in dragStart = nil }
      )
      .offset(x: -4)
      .accessibilityHidden(true)
  }

  // The selected tab's capsule slides to the tab that is picked.
  private func slot<Badge: View>(
    _ value: PaneTab, _ title: String, @ViewBuilder badge: () -> Badge
  ) -> some View {
    let on = layout.focusedTab == value
    return Button {
      let order = PaneTab.allCases
      forward = (order.firstIndex(of: value) ?? 0) > (order.firstIndex(of: layout.focusedTab) ?? 0)
      withAnimation(reduceMotion ? nil : Motion.spring) { layout.focusedTab = value }
    } label: {
      HStack(spacing: 5) {
        Text(title).font(Typeface.text(12.5, on ? .medium : .regular))
        badge().font(Typeface.text(11.5)).monospacedDigit()
      }
      .foregroundStyle(on ? Palette.onBrand : Palette.fog)
      .padding(.horizontal, 10).frame(height: 28)
      .background { if on { Capsule().fill(Palette.brand).flight(TaskPane.tabFlight) } }
      .contentShape(Capsule())
      .opacity(on || settled ? 1 : 0)
      .animation(
        reduceMotion ? nil : Motion.ease.delay(0.12 + 0.04 * Double(PaneTab.allCases.firstIndex(of: value) ?? 0)),
        value: settled)
    }
    .buttonStyle(.tactile(.ghost, radius: 14))
    .accessibilityAddTraits(on ? .isSelected : [])
  }
}

// MARK: Changes

struct ChangesPane: View {
  let changes: WorkspaceChanges?
  @State private var open: Set<String> = []

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 2) {
        if let changes {
          if let branch = changes.location.branch {
            HStack(spacing: 6) {
              Image(systemName: "arrow.triangle.branch").font(.system(size: 10))
              Text(branch + (changes.location.base_branch.map { " → \($0)" } ?? ""))
                .lineLimit(1).truncationMode(.middle)
            }
            .font(Typeface.mono(11)).foregroundStyle(Palette.fog)
            .padding(.horizontal, 10).frame(maxWidth: .infinity, minHeight: 26, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 7).fill(Palette.paper))
            .padding(.bottom, 6)
          }
          if !changes.baseline_available {
            Text("No saved starting point to compare against.")
              .font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(.bottom, 6)
          }
          if changes.files.isEmpty {
            Text("No changed files").font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.top, 8)
          }
          ForEach(changes.files, id: \.display_path) { file in
            FileRow(file: file, open: open.contains(file.display_path)) {
              withAnimation(Motion.ease) {
                if open.contains(file.display_path) {
                  open.remove(file.display_path)
                } else {
                  open.insert(file.display_path)
                }
              }
            }
          }
        }
      }
      .padding(.horizontal, 10).padding(.bottom, 16)
    }
  }
}

// The mark is the role whose finished attempt the core proved wrote the file
// as it is now. Outside edits, deletions and older records have none.
private struct FileRow: View {
  let file: FileChange
  let open: Bool
  let toggle: () -> Void
  private var authorTip: String {
    let name = file.last_role.map { $0.name ?? $0.id }
    let count = file.modifying_attempt_ids.count
    switch (name, count) {
    case (let name?, ...1): return "Last changed by \(name)"
    case (let name?, _): return "Last changed by \(name), changed in \(count) attempts"
    case (nil, 0): return ""
    case (nil, _): return "Author unknown"
    }
  }
  private var folder: String {
    let dir = (file.display_path as NSString).deletingLastPathComponent
    return dir.isEmpty ? "" : dir + "/"
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      Button(action: toggle) {
        HStack(spacing: 8) {
          Group {
            if let symbol = file.last_role?.symbol {
              RoleMark(symbol: symbol, size: 12, color: Palette.ink)
            } else {
              Circle().fill(Palette.fog).frame(width: 3, height: 3)
            }
          }
          .frame(width: 16)
          .tip(authorTip)
          (Text(folder).foregroundColor(Palette.fog)
            + Text((file.display_path as NSString).lastPathComponent)
            .foregroundColor(file.status == .deleted ? Palette.fog : Palette.black))
            .font(Typeface.text(12.5)).strikethrough(file.status == .deleted)
            .lineLimit(1).truncationMode(.head)
          Spacer(minLength: 4)
          trailing
        }
        .padding(.horizontal, 6).frame(height: 30)
        .background(RoundedRectangle(cornerRadius: 8).fill(open ? Palette.selection : .clear))
        .contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.row, radius: 8)).help(file.display_path)
      if open {
        Group {
          if let patch = file.patch, !file.patch_omitted {
            DiffView(patch: patch)
          } else {
            Text("No preview. The file is binary or too large.").font(Typeface.text(11.5))
              .foregroundStyle(Palette.fog).padding(10)
          }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 8).fill(Palette.paper))
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .padding(.top, 2).padding(.bottom, 6)
      }
    }
  }
  @ViewBuilder private var trailing: some View {
    switch file.status {
    case .typeChanged: Text("type changed").font(Typeface.text(11)).foregroundStyle(Palette.fog)
    case .modeChanged: Text("mode changed").font(Typeface.text(11)).foregroundStyle(Palette.fog)
    default:
      HStack(spacing: 4) {
        if let add = file.additions, add > 0 { Text("+\(add)").foregroundStyle(Palette.added) }
        if let del = file.deletions, del > 0 { Text("−\(del)").foregroundStyle(Palette.red) }
      }
      .font(Typeface.text(11.5)).monospacedDigit()
    }
  }
}

// A unified diff with old and new line numbers. Hunk headers become quiet
// separators; file headers are dropped because the row already names the file.
struct DiffView: View {
  let patch: String

  private struct Line: Identifiable {
    enum Kind { case context, added, removed, hunk }
    let id: Int
    let kind: Kind
    let old: Int?
    let new: Int?
    let text: String
  }

  private var lines: [Line] {
    var out: [Line] = []
    var old = 0
    var new = 0
    let all = patch.split(separator: "\n", omittingEmptySubsequences: false)
    let last = all.count - 1
    for (index, raw) in all.enumerated() {
      let line = String(raw)
      if line.hasPrefix("@@") {
        let numbers = line.split(separator: " ").dropFirst().prefix(2).map {
          Int($0.dropFirst().split(separator: ",").first ?? "") ?? 0
        }
        old = numbers.first ?? 0
        new = numbers.dropFirst().first ?? 0
        let context = line.components(separatedBy: "@@").last?.trimmingCharacters(in: .whitespaces) ?? ""
        out.append(Line(id: index, kind: .hunk, old: nil, new: nil, text: context))
      } else if line.hasPrefix("+++") || line.hasPrefix("---") || line.hasPrefix("diff ")
        || line.hasPrefix("index ") || line.hasPrefix("\\") || line.hasPrefix("new file")
        || line.hasPrefix("deleted file") || line.hasPrefix("similarity") || line.hasPrefix("rename")
      {
        continue
      } else if line.hasPrefix("+") {
        out.append(Line(id: index, kind: .added, old: nil, new: new, text: String(line.dropFirst())))
        new += 1
      } else if line.hasPrefix("-") {
        out.append(Line(id: index, kind: .removed, old: old, new: nil, text: String(line.dropFirst())))
        old += 1
      } else {
        // Context lines start after the first hunk; a trailing newline adds none.
        guard old > 0 || new > 0, !(line.isEmpty && index == last) else { continue }
        out.append(Line(id: index, kind: .context, old: old, new: new, text: String(line.dropFirst())))
        old += 1
        new += 1
      }
    }
    return out
  }

  var body: some View {
    // Rows are at least as wide as the pane so added and removed tints reach the edge.
    GeometryReader { geo in
      ScrollView(.horizontal) {
        // Every row is laid out so the longest line sets the scroll width; the
        // view is as tall as all its rows anyway.
        VStack(alignment: .leading, spacing: 0) {
          ForEach(lines) { line in row(line) }
        }
        .frame(minWidth: geo.size.width, alignment: .leading)
        .padding(.vertical, 4)
      }
    }
    .frame(height: CGFloat(lines.count) * 18 + 8 + CGFloat(lines.filter { $0.kind == .hunk }.count) * 4)
    .font(Typeface.mono(11))
    .textSelection(.enabled)
  }

  @ViewBuilder private func row(_ line: Line) -> some View {
    if line.kind == .hunk {
      HStack(spacing: 6) {
        Image(systemName: "ellipsis").font(.system(size: 9))
        Text(line.text).lineLimit(1)
      }
      .foregroundStyle(Palette.fog)
      .padding(.leading, 12).frame(height: 22)
    } else {
      HStack(spacing: 0) {
        Text(line.old.map(String.init) ?? "").frame(width: 30, alignment: .trailing)
        Text(line.new.map(String.init) ?? "").frame(width: 30, alignment: .trailing)
        Text(line.kind == .added ? "+" : line.kind == .removed ? "−" : "").frame(width: 16)
          .foregroundStyle(line.kind == .added ? Palette.added : Palette.red)
        Text(line.text.isEmpty ? " " : line.text).foregroundStyle(Palette.ink).fixedSize()
          .padding(.trailing, 12)
      }
      .foregroundStyle(Palette.fog)
      .frame(height: 18)
      .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
      .background(
        line.kind == .added ? Palette.added.opacity(0.12)
          : line.kind == .removed ? Palette.red.opacity(0.10) : Color.clear)
    }
  }
}

// MARK: Checks

// What the checks ran, newest first. A failure shows its output tail; the full
// record stays in the thread.
private struct ChecksPane: View {
  let checks: [TimelineCheck]
  @State private var open: Set<Int64> = []
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 2) {
        if checks.isEmpty {
          Text("No checks yet").font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.top, 8)
        }
        ForEach(checks.reversed(), id: \.command_id) { check in
          CheckRow(check: check, open: open.contains(check.command_id) || (check.state == .failed && open.isEmpty)) {
            withAnimation(Motion.ease) {
              if open.contains(check.command_id) { open.remove(check.command_id) } else { open.insert(check.command_id) }
            }
          }
        }
      }
      .padding(.horizontal, 10).padding(.bottom, 16)
    }
  }
}

private struct CheckRow: View {
  let check: TimelineCheck
  let open: Bool
  let toggle: () -> Void
  private var command: String { ([check.command.program] + check.command.args).joined(separator: " ") }
  private var tail: String {
    let text = check.stderr.text.isEmpty ? check.stdout.text : check.stderr.text
    return text.split(separator: "\n").suffix(8).joined(separator: "\n")
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      Button(action: toggle) {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
          mark.frame(width: 16)
          Text(command).font(Typeface.mono(11.5)).foregroundStyle(Palette.black).lineLimit(1)
            .truncationMode(.middle)
          Spacer(minLength: 4)
          if let ms = check.duration_ms {
            Text(ms < 10_000 ? String(format: "%.1fs", Double(ms) / 1000) : Clock.format(ms))
              .font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.fog)
          }
        }
        .padding(.horizontal, 6).frame(minHeight: 30)
        .background(RoundedRectangle(cornerRadius: 8).fill(open ? Palette.selection : .clear))
        .contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.row, radius: 8))
      if open, !tail.isEmpty {
        Text(tail).font(Typeface.mono(10.5)).foregroundStyle(Palette.checkFailure).lineSpacing(3)
          .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
          .padding(10).background(RoundedRectangle(cornerRadius: 8).fill(Palette.paper))
          .padding(.leading, 24)
      }
    }
  }
  @ViewBuilder private var mark: some View {
    switch check.state {
    case .passed: Image(systemName: "checkmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(Palette.ink)
    case .failed: Image(systemName: "xmark").font(.system(size: 10, weight: .bold)).foregroundStyle(Palette.red)
    case .running: Spinner(size: 12)
    case .cancelled: Image(systemName: "minus.circle").foregroundStyle(Palette.ink)
    }
  }
}
