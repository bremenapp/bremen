import QuickLookThumbnailing
import SwiftUI

// Center panel: one flat conversation. The user's words on the right; the Lead's
// on the left under its tile and name, and the work it hands to each role one
// step below, where that role's progress and report stay.

struct TrunkView: View {
  let items: [TrunkEntry]
  let state: ThreadStore
  let inspect: (TimelineReference) -> Void
  @Environment(\.trunkColumn) private var column
  // Loads the page before the first one shown; nil once the start is shown.
  var earlier: ((Int) -> Void)? = nil
  // Opening must finish before scrolling can request earlier items.
  var initialLoading = false
  var historyLoading = false
  // A request waits for the user, on the sheet.
  var waiting = false
  // What the finished work produced, under the last message.
  var result: AnyView? = nil
  // Rows are laid out eagerly, so the thread's real heights decide where it scrolls.
  @State private var position = ScrollPosition(edge: .bottom)
  @State private var atEnd = true
  @State private var atStart = false
  // The window's height: a thread shorter than it is laid out at its bottom.
  @State private var viewport: CGFloat = 0
  // Hidden until the opened thread has reached its first place: it grows over
  // a few layout passes, and each would otherwise show at another position.
  @State private var placed = false
  // An automatic page that fills a short thread shows no loader.
  @State private var filling = false
  @State private var memory = ScrollMemory()
  @State private var window = ThreadScroll.Window()
  @Namespace private var rowsSpace
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  // The received items that are laid out.
  private var shown: ArraySlice<TrunkEntry> { items.suffix(window.count) }
  // A Lead run that ended before it wrote anything has only its name to show.
  private func unshown(_ entry: TrunkEntry) -> Bool {
    if case .lead(let lead) = entry.value { return !lead.live && lead.blocks.isEmpty }
    return false
  }

  private var scrollStatus: String {
    if initialLoading { return "Loading history." }
    if items.isEmpty { return "No history yet." }
    let loaded = "\(items.count) of \(state.total) history items loaded."
    if historyLoading { return "Loading earlier history. \(loaded)" }
    if atEnd { return "Latest history. \(loaded)" }
    if atStart {
      let more = earlier != nil || items.count > shown.count
      return "\(more ? "Start of loaded history. Earlier history is available." : "Start of history.") \(loaded)"
    }
    return loaded
  }

  private func requestEarlier(automatically: Bool) {
    guard !initialLoading && !historyLoading, let first = shown.first?.id, first != memory.first,
      earlier != nil || items.count > shown.count else { return }
    memory.first = first
    if !memory.follow.following, let row = memory.firstRow, row.id == first, let frame = memory.frame {
      memory.prepend = .init(id: first, row: row.y, offset: frame.offset)
    }
    // Items already received are shown first; only then is the host asked.
    if window.reveal(received: items.count, automatically: automatically) { return }
    filling = automatically
    earlier?(ThreadScroll.Window.page)
  }
  private func scrolled(to new: ThreadScroll.Frame) {
    let scrolling = memory.phase == .interacting || memory.phase == .decelerating
    memory.prepend?.observe(offset: new.offset, scrolling: scrolling)
    if let old = memory.frame, old.container != new.container, let top = memory.heldTop {
      // A gap reserved for the old viewport must not hide every row after a
      // resize. Keep any part already read past; resizing never resumes follow.
      memory.release()
      let target = max(0, new.offset - top)
      memory.prepend?.rebase(offset: target)
      position.scrollTo(y: target)
    }
    memory.frame = new
    // The floor left after a collapse is not the end of the actual rows.
    // Only release it where bottom alignment leaves those rows in place.
    let end = memory.atEnd(new)
    switch memory.follow.update(new, scrolling: scrolling && (memory.heldTop == nil || end)) {
    // An explicit offset: a request for the bottom edge sometimes waited for the
    // next layout pass, and with none coming it never landed.
    case .end: position.scrollTo(y: max(0, new.content - new.container))
    case nil: break
    }
    let start = new.offset < ThreadScroll.nearStart
    if atEnd != end { atEnd = end }
    if atStart != start { atStart = start }
    if viewport != new.container { viewport = new.container }
    if scrolling, memory.heldTop != nil {
      if memory.follow.following { memory.release() }
      else { memory.heldOffset = max(0, new.offset) }
    }
    if !placed && !initialLoading && memory.follow.settled { placed = true }
    // Back at the end, rows read back no longer need laying out.
    if end && memory.follow.following && !historyLoading {
      var settled = window
      if settled.settle() { window = settled }
    }
    // Leaving the start lets a page that never arrived be asked for again.
    if !start && !historyLoading { memory.first = nil }
    // Wait until what joined above is in place: until then the offset is stale.
    if memory.prepend != nil { return }
    // Fill a thread shorter than the window; otherwise wait for the reader.
    if new.content <= new.container { requestEarlier(automatically: true) }
    else if scrolling && start { requestEarlier(automatically: false) }
  }
  // The role at work, or the Lead while it works on its own.
  private var live: LiveChip.Part? {
    for item in items.reversed() {
      switch item.value {
      case .branch(let branch):
        if let reply = branch.replyAttempts.last(where: { $0.state == .now }) {
          return .init(symbol: reply.symbol, name: reply.role, start: reply.startedMs, waits: waiting)
        }
        if branch.state == .now {
          return .init(symbol: branch.symbol, name: branch.role, start: branch.startedMs, waits: waiting)
        }
      case .lead(let lead) where lead.live:
        return .init(symbol: .compass, name: "Lead", start: lead.startedMs, waits: waiting)
      default: continue
      }
    }
    return nil
  }
  // At once rather than animated: a role at work keeps adding rows, and a move
  // still on its way would land short of an end that has moved on.
  private func backToLatest() {
    guard let frame = memory.frame else { return }
    memory.prepend = nil
    memory.release()
    memory.follow.jump()
    position.scrollTo(y: max(0, frame.content - frame.container))
  }
  // Product decision: the column is 680pt with margins of at least 28pt, or 18pt
  // beside a diff, when the conversation is narrower than 560pt.
  nonisolated static func margin(for width: CGFloat) -> CGFloat { max(width < 560 ? 18 : 28, (width - 680) / 2) }
  nonisolated static func column(for width: CGFloat) -> CGFloat { min(680, max(0, width - 2 * margin(for: width))) }

  var body: some View {
    let coordinateSpace = rowsSpace
    let lastUser = shown.last { if case .user = $0.value { true } else { false } }?.id
    // Eager on purpose: lazy rows at the live end of the thread could keep
    // re-placing themselves inside one SwiftUI update while an accessibility
    // client read the window, so the app never returned to its event loop
    // (docs/product-contract.md#화면).
    // Product decision: spacing moves in 4pt steps and is wider between pieces
    // than inside them: entries 24pt apart, a Lead's blocks 16pt, a name and its
    // text 4pt. A relay under a Lead turn with no words sits at that 4pt.
    let rows = VStack(alignment: .leading, spacing: 24) {
      // Long tasks open on their latest page; scrolling near the top loads
      // the page before it, which joins above what is shown.
      if historyLoading && !filling {
        ProgressView().controlSize(.small).frame(maxWidth: .infinity, minHeight: 28)
      }
      let visible = shown.filter { !unshown($0) }
      // A Lead entry right after another keeps the one name above both.
      let continuing = Set(zip(visible, visible.dropFirst()).compactMap { $0.value.byLead && $1.value.byLead ? $1.id : nil })
      // A Lead entry followed by a relay or more of its words.
      let joined = Set(zip(visible, visible.dropFirst()).compactMap { pair -> String? in
        guard case .lead = pair.0.value else { return nil }
        if case .branch = pair.1.value { return pair.0.id }
        return pair.1.value.byLead ? pair.0.id : nil
      })
      ForEach(visible) { item in
        row(item, lastUser: lastUser, continues: continuing.contains(item.id), joined: joined.contains(item.id))
          .onGeometryChange(for: CGFloat.self) { $0.frame(in: .named(coordinateSpace)).minY } action: { y in
            if item.id == shown.first?.id { memory.firstRow = (item.id, y) }
            guard var anchor = memory.prepend, anchor.id == item.id else { return }
            let target = anchor.target(row: y)
            memory.prepend = anchor
            if memory.heldTop != nil { memory.heldOffset = target }
            position.scrollTo(y: target)
            if !historyLoading { memory.prepend = nil }
          }
      }
    }
    .coordinateSpace(name: rowsSpace)
    ScrollView {
      VStack(alignment: .leading, spacing: 8) {
        rows
        result
      }
      .frame(maxWidth: column.width, alignment: .leading)
      .padding(EdgeInsets(top: 28, leading: column.margin, bottom: 16, trailing: column.margin))
      .frame(maxWidth: .infinity, alignment: .leading)
      .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height in
        memory.natural = height
        if let frame = memory.frame { atEnd = memory.atEnd(frame) }
      }
      // A disclosure keeps the scroll offset it had when pressed: enough space
      // below the rows prevents a collapse from clamping it.
      .frame(minHeight: viewport + memory.heldOffset, alignment: .top)
      .environment(\.threadScroll, memory)
    }
    .scrollPosition($position)
    .overlay(alignment: .bottom) {
      // Away from the end while work goes on, the work floats above the message box.
      if placed && !atEnd, let live {
        LiveChip(part: live, action: backToLatest)
          .padding(.bottom, 14)
          .transition(.opacity.combined(with: .offset(y: 8)))
      }
    }
    .animation(reduceMotion ? nil : Motion.ease, value: placed && !atEnd && live != nil)
    .opacity(placed ? 1 : 0)
    .task(id: initialLoading) {
      // Never leave the thread hidden: a second after it opens even if no frame
      // settles, and three seconds while it is still opening, in case it never does.
      do { try await Task.sleep(for: .seconds(initialLoading ? 3 : 1)) } catch { return }
      placed = true
    }
    .accessibilityScrollStatus(Text(verbatim: scrollStatus))
    .onScrollGeometryChange(for: ThreadScroll.Frame.self) { geometry in
      ThreadScroll.Frame(offset: geometry.contentOffset.y, content: geometry.contentSize.height,
        container: geometry.containerSize.height)
    } action: { _, new in
      scrolled(to: new)
    }
    .onChange(of: historyLoading) { _, loading in
      if !loading {
        filling = false
        // A failed request may finish before a loader ever reaches layout.
        // Otherwise the row's final geometry removes the loader's displacement.
        if let anchor = memory.prepend,
          (!anchor.measuredChange && shown.first?.id == anchor.id) || !shown.contains(where: { $0.id == anchor.id }) {
          memory.prepend = nil
        }
      }
    }
    .onScrollPhaseChange { _, phase in
      memory.phase = phase
      guard phase == .idle, memory.prepend == nil,
        let top = memory.heldTop, top > 0, let frame = memory.frame else { return }
      // Reclaim only the top gap already scrolled past, moving the offset by
      // the same amount so the visible rows do not move.
      let removed = min(top, max(0, frame.offset))
      guard removed > 0 else { return }
      memory.heldTop = top - removed
      memory.heldOffset = max(0, frame.offset - removed)
      position.scrollTo(y: memory.heldOffset)
    }
    .background(Palette.sheet)
  }

  private func row(_ entry: TrunkEntry, lastUser: String?, continues: Bool, joined: Bool) -> some View {
    TrunkRow(
      entry: entry, state: state.row(entry.id), inspect: inspect, lastUser: lastUser == entry.id, continues: continues,
      joined: joined)
      .equatable()
  }
}

// Only reserved alignment space redraws the thread; scroll bookkeeping does not.
@Observable final class ScrollMemory {
  // The first item when the page before it was asked for.
  @ObservationIgnored var first: String?
  @ObservationIgnored var follow = ThreadScroll.Follow()
  @ObservationIgnored var frame: ThreadScroll.Frame?
  @ObservationIgnored var natural: CGFloat = 0
  @ObservationIgnored var phase = ScrollPhase.idle
  @ObservationIgnored var firstRow: (id: String, y: CGFloat)?
  @ObservationIgnored var prepend: ThreadScroll.Anchor?
  var heldTop: CGFloat?
  var heldOffset: CGFloat = 0

  func atEnd(_ frame: ThreadScroll.Frame) -> Bool {
    guard ThreadScroll.atEnd(frame) else { return false }
    guard heldTop != nil else { return true }
    return abs(frame.offset - (natural - frame.container)) <= 2
  }

  func hold() {
    follow.hold()
    guard let frame else { return }
    heldTop = 0
    heldOffset = max(0, frame.offset)
  }
  func release() {
    heldTop = nil
    heldOffset = 0
  }
}

struct TrunkColumn: Equatable {
  var width: CGFloat = 720
  var margin: CGFloat = 28
  init() {}
  init(_ available: CGFloat) {
    margin = TrunkView.margin(for: available)
    width = TrunkView.column(for: available)
  }
}
private struct TrunkColumnKey: EnvironmentKey { static let defaultValue = TrunkColumn() }
private struct TrunkRowStateKey: EnvironmentKey { static let defaultValue: TrunkRowState? = nil }
private struct ThreadRenderKey: EnvironmentKey { static let defaultValue = ThreadRender() }
private struct TrunkMarkdownKey: EnvironmentKey { static let defaultValue: [String: ParsedMarkdown] = [:] }
private struct ThreadScrollKey: EnvironmentKey { static let defaultValue: ScrollMemory? = nil }
private struct OpenRoleKey: EnvironmentKey { static let defaultValue: (String) -> Void = { _ in } }
private struct DoneShownKey: EnvironmentKey { static let defaultValue = false }
private struct ThreadChatKey: EnvironmentKey { static let defaultValue = false }
extension EnvironmentValues {
  // Opens a role's conversation in the center column, by its thread entry.
  var openRole: (String) -> Void {
    get { self[OpenRoleKey.self] } set { self[OpenRoleKey.self] = newValue }
  }
  // The finished task's file card shows, and its header says the task is complete.
  var doneShown: Bool {
    get { self[DoneShownKey.self] } set { self[DoneShownKey.self] = newValue }
  }
  // In a chat the answer is signed by its model; there is no Lead.
  var threadChat: Bool {
    get { self[ThreadChatKey.self] } set { self[ThreadChatKey.self] = newValue }
  }
  // The thread's scroll bookkeeping, so a row the reader opens or closes keeps
  // the view in place. One object for the thread's life: rows never redraw for it.
  var threadScroll: ScrollMemory? {
    get { self[ThreadScrollKey.self] } set { self[ThreadScrollKey.self] = newValue }
  }
  var threadRender: ThreadRender {
    get { self[ThreadRenderKey.self] } set { self[ThreadRenderKey.self] = newValue }
  }
  var trunkColumn: TrunkColumn {
    get { self[TrunkColumnKey.self] } set { self[TrunkColumnKey.self] = newValue }
  }
  var trunkRowState: TrunkRowState? {
    get { self[TrunkRowStateKey.self] } set { self[TrunkRowStateKey.self] = newValue }
  }
  var trunkMarkdown: [String: ParsedMarkdown] {
    get { self[TrunkMarkdownKey.self] } set { self[TrunkMarkdownKey.self] = newValue }
  }
}

struct TrunkRow: View, @MainActor Equatable {
  let entry: TrunkEntry
  let state: TrunkRowState
  let inspect: (TimelineReference) -> Void
  let lastUser: Bool
  let continues: Bool
  let joined: Bool
  static func == (lhs: Self, rhs: Self) -> Bool {
    lhs.entry == rhs.entry && lhs.state === rhs.state && lhs.lastUser == rhs.lastUser && lhs.continues == rhs.continues
      && lhs.joined == rhs.joined
  }
  var body: some View {
    row.environment(\.trunkRowState, state).environment(\.trunkMarkdown, entry.markdown).environment(\.threadRender, entry.render)
  }
  @ViewBuilder private var row: some View {
    switch entry.value {
    case .gap(_, let text):
      HStack(spacing: 8) {
        Image(systemName: "exclamationmark.triangle").font(.system(size: 11))
        Text(text)
      }
      .font(Typeface.text(12)).foregroundStyle(Palette.fog)
    case .user(let id, let text, let delivery):
      UserBubble(text: text, delivery: delivery, flight: lastUser ? UserBubble.flight(text) : "bubble-" + id)
    case .notice(_, let text):
      Text(text).font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(.leading, 40)
    case .problem(_, let text):
      Text(text).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled).padding(.leading, 40)
    case .question(_, let text, _):
      let words = MarkdownText(text: text, size: 13.5, lineSpacing: 4, parsed: entry.markdown[text]).textSelection(.enabled)
      if continues { words.continuing() } else { AuthorRow(symbol: .compass, name: "Lead") { words } }
    case .lead(let lead):
      LeadView(lead: lead, inspect: inspect, continues: continues, joined: joined)
    case .branch(let branch):
      BranchView(id: entry.id, branch: branch, summary: entry.summary)
    }
  }
}

// A message: the tile, the name beside it, and the words under the name.
struct AuthorRow<Name: View, Content: View>: View {
  @ViewBuilder let tile: Name
  let name: String
  // A short line beside the name, such as how long the author thought: on a line
  // of its own it would leave the rest of that line empty.
  var accessory: AnyView? = nil
  @ViewBuilder let content: Content
  var body: some View {
    HStack(alignment: .top, spacing: 12) {
      tile.frame(width: 28, height: 28)
      VStack(alignment: .leading, spacing: 0) {
        HStack(spacing: 10) {
          Text(name).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
          accessory
        }
        .frame(height: 28)
        content.padding(.top, 3).padding(.bottom, 1).frame(maxWidth: .infinity, alignment: .leading)
      }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
  }
}
extension View {
  // The words of a message that continues the one above, under its name.
  func continuing() -> some View { padding(.leading, 40).padding(.top, -8).frame(maxWidth: .infinity, alignment: .leading) }
}
extension TrunkItem {
  var byLead: Bool {
    switch self {
    case .lead, .question: true
    default: false
    }
  }
}
extension AuthorRow where Name == RoleTile {
  init(symbol: RoleSymbol, name: String, accessory: AnyView? = nil, @ViewBuilder content: () -> Content) {
    self.init(tile: { RoleTile(symbol: symbol, size: 28) }, name: name, accessory: accessory, content: content)
  }
}

private struct LeadView: View {
  let lead: TrunkLead
  let inspect: (TimelineReference) -> Void
  let continues: Bool
  // The next entry is a relay or more of the Lead's words, which join this turn.
  let joined: Bool
  @Environment(\.threadChat) private var chat
  @Environment(\.trunkRowState) private var state
  @Environment(\.threadRender) private var render
  @Environment(\.doneShown) private var doneShown
  var body: some View {
    if continues {
      list(.all).continuing()
    } else if chat {
      AuthorRow(tile: { ProviderMark(provider: lead.provider, size: 7) }, name: ModelIdentity.title(lead.model), accessory: leadIn) {
        list(below)
      }
      .padding(.bottom, pulled)
    } else {
      AuthorRow(symbol: .compass, name: "Lead", accessory: leadIn) { list(below) }.padding(.bottom, pulled)
    }
  }
  private var below: BlockList.Part { leadIn == nil ? .all : .afterLeadIn }
  // A turn with no words under its name keeps what joins it at the name-to-text
  // gap rather than an entry apart.
  private var pulled: CGFloat {
    guard joined else { return 0 }
    let shown = BlockList.shown(
      lead.blocks, part: below, live: lead.live, opened: state?.opened ?? [], render: render, doneShown: doneShown)
    return shown.isEmpty ? -16 : 0
  }
  // Thinking or work before the first words folds onto the name line.
  private var leadIn: AnyView? { BlockList.leadsIn(lead.blocks) ? AnyView(list(.leadIn)) : nil }
  private func list(_ part: BlockList.Part) -> BlockList {
    BlockList(blocks: lead.blocks, inspect: inspect, live: lead.live, liveLabel: lead.liveLabel, part: part)
  }
}

// Work the Lead handed to a role, under the Lead's words and one step below
// them: the role's name runs into what it was asked, wrapping rather than cut,
// then what it is doing or its report. The name opens the role's conversation.
// Product decision: the request shows its first line, up to three lines wrapped;
// the report folds after two lines and opens in place.
struct BranchView: View {
  static let askLines = 3
  static let reportLines = 2
  let id: String
  let branch: TrunkBranch
  let summary: AttributedString?
  @Environment(\.openRole) private var open
  @Environment(\.threadRender) private var render
  private var failed: Bool { branch.endReason == .error }
  // The Lead's instructions; the core falls back to the role's name without them.
  private var ask: String? {
    let first = branch.title.split(separator: "\n", omittingEmptySubsequences: true).first.map(String.init)
    return first == branch.role ? nil : first
  }
  // What the role is doing: its running tool, else its latest step, so a role
  // that edits in an instant still says what it did last.
  private var doing: String {
    if let label = branch.liveLabel { return label }
    guard let line = render.activity.last(where: { !["Thought", "Wrote", "Output"].contains($0.verb) }) else { return "Working" }
    if line.verb == "Thinking" { return "Thinking" }
    return "\(line.verb) \(line.verb == "Edited" ? (line.text as NSString).lastPathComponent : line.text)"
  }
  var body: some View {
    HStack(alignment: .top, spacing: 10) {
      RoleTile(symbol: branch.symbol, size: 22)
        .onTapGesture { open(id) }.accessibilityHidden(true)
      VStack(alignment: .leading, spacing: 4) {
        Button { open(id) } label: {
          Text("\(Text(branch.role).font(Typeface.text(14, .medium)).foregroundColor(Palette.ink))\(Text(ask.map { "  " + $0 } ?? "").font(Typeface.text(14)).foregroundColor(Palette.fog))")
            .lineSpacing(3).lineLimit(Self.askLines).fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityHint("Opens \(branch.role)'s conversation")
        progress
      }
      .padding(.top, 2)
    }
    .continuing()
  }
  @ViewBuilder private var progress: some View {
    if branch.state == .now {
      HStack(spacing: 8) {
        Spinner(size: 10, color: Palette.fog)
        Text(doing).font(Typeface.text(14)).foregroundStyle(Palette.quiet).lineLimit(1).truncationMode(.middle)
        if let started = branch.startedMs {
          TimelineView(.periodic(from: .now, by: 1)) { context in
            Text(Clock.format(Int64(context.date.timeIntervalSince1970 * 1000) - started))
              .font(Typeface.text(12)).monospacedDigit().foregroundStyle(Palette.fog)
          }
        }
      }
      .frame(height: 24)
    } else if let summary, !failed {
      Folded(lines: Self.reportLines) {
        Text(summary.weighted(13)).font(Typeface.text(14)).lineSpacing(4).foregroundStyle(Palette.ink).textSelection(.enabled)
      }
    } else if let text = branch.summary {
      Folded(lines: Self.reportLines) {
        Text(text).font(Typeface.text(14)).lineSpacing(4).foregroundStyle(failed ? Palette.red : Palette.ink).textSelection(.enabled)
      }
    }
  }
}

// The work in progress while the reader is further back: its chip with a tail
// that says what a click does.
private struct LiveChip: View {
  struct Part {
    let symbol: RoleSymbol
    let name: String
    let start: Int64?
    let waits: Bool
  }
  let part: Part
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      HStack(spacing: 8) {
        RoleTile(symbol: part.symbol, size: 20)
        Text(part.name).font(Typeface.text(12, .medium)).foregroundStyle(Palette.ink)
        Text("Back to latest").font(Typeface.text(12)).foregroundStyle(Palette.quiet)
      }
      .padding(.leading, 5).padding(.trailing, 12).frame(height: 30)
      .background(Capsule().fill(Palette.card).elevation(.floating))
      .overlay(Capsule().strokeBorder(Palette.rule, lineWidth: 1))
      .contentShape(Capsule())
    }
    .buttonStyle(.tactile)
    .accessibilityElement(children: .combine)
    .accessibilityLabel("Back to latest, \(part.name)")
  }
}

private struct BlockList: View {
  @Environment(\.threadScroll) private var scroll
  let blocks: [TrunkBlock]
  let inspect: (TimelineReference) -> Void
  let live: Bool
  // What the running attempt is doing now, for its latest work line.
  var liveLabel: String? = nil
  // The lead-in is the first block when it is thinking or work: its toggle sits
  // on the name line (.leadIn) and its opened detail tops the rest (.afterLeadIn).
  enum Part { case all, leadIn, afterLeadIn }
  var part = Part.all
  static func leadsIn(_ blocks: [TrunkBlock]) -> Bool {
    switch blocks.first {
    case .thinking, .work: true
    default: false
    }
  }
  // Folded blocks the user opened: thinking and command output.
  @Environment(\.trunkRowState) private var state
  @Environment(\.trunkMarkdown) private var markdown
  @Environment(\.threadRender) private var render
  private var opened: Set<String> {
    get { state?.opened ?? [] }
    nonmutating set { state?.opened = newValue }
  }
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    if part == .leadIn, let first = blocks.first {
      toggle(first).tint(Palette.ink)
    } else {
      VStack(alignment: .leading, spacing: 16) {
        ForEach(shownBlocks) { block in
          Group {
            if part == .afterLeadIn && block.id == blocks.first?.id { detail(block) } else { view(block) }
          }
          .frame(maxWidth: .infinity, alignment: .leading)
          .transition(.opacity.combined(with: .offset(y: 6)))
        }
      }
      .tint(Palette.ink)
      // Blocks that arrive while a role works ease in; history does not move.
      .animation(live && !reduceMotion ? Motion.ease : nil, value: blocks.map(\.id))
    }
  }
  // The core's closing line for a finished task (timeline/projection.rs).
  static let doneLine = "Task complete"
  @Environment(\.doneShown) private var doneShown
  // A lead-in with nothing open below the name line takes no room, and the
  // closing line moves into the file card's header when the card shows.
  private var shownBlocks: [TrunkBlock] {
    Self.shown(blocks, part: part, live: live, opened: opened, render: render, doneShown: doneShown)
  }
  // The blocks drawn below the name line; LeadView asks too, to know when
  // nothing is.
  static func shown(
    _ blocks: [TrunkBlock], part: Part, live: Bool, opened: Set<String>, render: ThreadRender, doneShown: Bool
  ) -> [TrunkBlock] {
    // A role call draws nothing here: the relay below carries it.
    var shown = blocks.filter { if case .roleCall = $0 { false } else { true } }
    if part == .afterLeadIn, let first = shown.first, !hasDetail(first, live: live, opened: opened, render: render) {
      shown.removeFirst()
    }
    if doneShown, case .prose(_, Self.doneLine, _, _, _)? = shown.last { shown.removeLast() }
    return shown
  }
  private static func hasDetail(_ block: TrunkBlock, live: Bool, opened: Set<String>, render: ThreadRender) -> Bool {
    switch block {
    case .thinking(let id, _, _, let streaming): opened.contains(id) || (streaming && live)
    case .work(let id, _): opened.contains(id) || !(render.work[id]?.commands ?? []).isEmpty
    default: true
    }
  }

  private func lineCount(_ text: String) -> String {
    let lines = text.trimmingCharacters(in: .newlines).split(separator: "\n", omittingEmptySubsequences: false)
    return "\(lines.count) lines"
  }

  @ViewBuilder private func view(_ block: TrunkBlock) -> some View {
    switch block {
    case .prose(_, let text, let streaming, let interrupted, let author):
      VStack(alignment: .leading, spacing: 6) {
        // The caret follows the last streamed character.
        MarkdownText(text: streaming && live ? text + " ▍" : text, size: 13.5, lineSpacing: 4, keepLines: true,
          parsed: markdown[streaming && live ? text + " ▍" : text])
          .textSelection(.enabled)
        if let author { AuthorLine(author: author) }
        if interrupted { CutTag(text: "Cut off") }
      }
    case .thinking:
      VStack(alignment: .leading, spacing: 6) {
        toggle(block)
        detail(block)
      }
    case .tools(let id, let tally):
      CommandTools(id: id, tally: tally)
    case .modelChange(_, let text):
      HStack(spacing: 6) {
        Image(systemName: "arrow.left.arrow.right").font(.system(size: 11))
        Text(text).font(Typeface.text(12))
      }
      .foregroundStyle(Palette.fog)
      .padding(.horizontal, 10).padding(.vertical, 7)
      .overlay(
        RoundedRectangle(cornerRadius: 8).strokeBorder(
          Palette.branch, style: StrokeStyle(lineWidth: 1, dash: [3, 3])))
    case .status(_, let text):
      Text(text).font(Typeface.text(12)).foregroundStyle(Palette.faint)
    case .output(let id, let text, let streaming):
      VStack(alignment: .leading, spacing: 6) {
        Button {
          scroll?.hold()
          if opened.contains(id) { opened.remove(id) } else { opened.insert(id) }
        } label: {
          HStack(spacing: 6) {
            Chevron(open: opened.contains(id))
            Text("Command output")
            Text(lineCount(text)).font(Typeface.mono(11.5))
            if streaming && live { Text("Receiving") }
          }.font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(minHeight: 24)
        }.buttonStyle(.tactile)
        if opened.contains(id) {
          ScrollView(.horizontal) {
            Text(text.trimmingCharacters(in: .newlines)).font(Typeface.mono(11)).foregroundStyle(Palette.ink)
              .textSelection(.enabled).fixedSize()
          }
          .padding(9).frame(maxWidth: .infinity, alignment: .leading)
          .background(RoundedRectangle(cornerRadius: 7).fill(Palette.paper))
        }
      }
    case .error(let id, let text):
      // One red line; the rest of a long error opens on Show log.
      let lines = text.trimmingCharacters(in: .whitespacesAndNewlines).split(separator: "\n", omittingEmptySubsequences: true)
      let first = lines.first.map(String.init) ?? text
      VStack(alignment: .leading, spacing: 6) {
        HStack(spacing: 8) {
          Image(systemName: "exclamationmark.triangle").font(.system(size: 12))
          Text(first).font(Typeface.text(12)).lineLimit(2).textSelection(.enabled)
          if lines.count > 1 || first.count > 160 {
            LogToggle(open: opened.contains(id)) {
              scroll?.hold()
              if opened.contains(id) { opened.remove(id) } else { opened.insert(id) }
            }
          }
        }.foregroundStyle(Palette.red)
        if opened.contains(id) {
          Text(text).font(Typeface.mono(11)).foregroundStyle(Palette.ink).textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .padding(9).frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 7).fill(Palette.paper))
        }
      }
    case .files(_, let files):
      Text(files.map(\.name).joined(separator: ", ")).font(Typeface.mono(11.5)).foregroundStyle(Palette.quiet).lineLimit(3)
    case .check(let check):
      CheckBlock(check: check)
    case .roleCall:
      // The role's chip carries the instructions, in its tip and when opened.
      EmptyView()

    case .work:
      VStack(alignment: .leading, spacing: 8) {
        toggle(block)
        detail(block)
      }
    }
  }

  // The one line that folds a step: how long it thought, or what the work did.
  @ViewBuilder private func toggle(_ block: TrunkBlock) -> some View {
    switch block {
    case .thinking(let id, let seconds, _, let streaming):
      Button {
        scroll?.hold()
        if opened.contains(id) { opened.remove(id) } else { opened.insert(id) }
      } label: {
        HStack(spacing: 6) {
          Chevron(open: opened.contains(id) || (streaming && live))
          Text(streaming && live ? "Thinking" : seconds.map { "Thought for \(WorkLine.duration($0))" } ?? "Thought")
            .monospacedDigit()
        }.font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(minHeight: 24)
      }.buttonStyle(.tactile)
    case .work(let id, _):
      Button {
        scroll?.hold()
        if opened.contains(id) { opened.remove(id) } else { opened.insert(id) }
      } label: {
        WorkLine(summary: render.work[id] ?? ThreadWorkSummary(), open: opened.contains(id), live: live && block.id == blocks.last?.id, label: liveLabel)
      }.buttonStyle(.tactile)
    default:
      EmptyView()
    }
  }

  // What a step's toggle opens; work keeps its latest commands in sight while folded.
  @ViewBuilder private func detail(_ block: TrunkBlock) -> some View {
    switch block {
    case .thinking(let id, _, let text, let streaming):
      if opened.contains(id) || (streaming && live) {
        Text(text).font(Typeface.text(12)).lineSpacing(3).foregroundStyle(Palette.fog)
          .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
      }
    case .work(let id, let steps):
      // Reading folds away; the commands it ran stay in sight, the latest three.
      if !opened.contains(id) {
        let commands = render.work[id]?.commands ?? []
        if !commands.isEmpty {
          VStack(alignment: .leading, spacing: 3) {
            ForEach(Array(commands)) { record in
              Text(record.command ?? "a command").font(Typeface.mono(11.5)).lineLimit(1).truncationMode(.middle)
                .foregroundStyle(record.failed ? Palette.red : Palette.fog)
            }
          }
          .padding(.leading, 15).padding(.top, -4)
        }
      } else {
        VStack(alignment: .leading, spacing: 8) {
          ForEach(steps) { step in AnyView(view(step)) }
        }
        .padding(.leading, 14)
      }
    default:
      EmptyView()
    }
  }
}

// A work stretch folded to one line: what it did in total, and while it is the
// latest block of a running attempt, what it is doing now.
struct WorkLine: View {
  let summary: ThreadWorkSummary
  let open: Bool
  let live: Bool
  var label: String? = nil
  private var now: String { label ?? summary.now }
  var body: some View {
    let phrases = summary.phrases
    // The chevron stays by the first line when the words wrap.
    HStack(alignment: .firstTextBaseline, spacing: 8) {
      Chevron(open: open).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 1 }
      if live {
        // What it does now, lit by the light that marks work under way.
        SweepText(runs: [.init(text: now)], size: 12)
      } else if !counts {
        Text("All steps")
      } else if phrases.isEmpty {
        Text(summary.thought).monospacedDigit()
      } else {
        PhraseRow(phrases: phrases)
      }
    }
    .font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(minHeight: 24)
  }
  // A working role's own lines already say what it did; its toggle only opens every step.
  var counts = true
  static func duration(_ seconds: Int) -> String {
    seconds < 60 ? "\(seconds)s" : "\(seconds / 60)m \(seconds % 60)s"
  }
}

// "Explored 2 files, 1 search · Ran 1 command": words in grey, counts in ink. Only a failure
// carries a symbol, the warning, so it is seen before it is read.
struct PhraseRow: View {
  let phrases: [ToolTally.Phrase]
  // One run of text, so a narrow column wraps between words instead of cutting each
  // phrase short; two lines at most.
  var body: some View {
    phrases.enumerated().reduce(Text("")) { line, item in
      let (index, phrase) = item
      let tone: Color = switch phrase.tone {
      case .plain: Palette.fog
      case .failed: Palette.red
      case .declined: Palette.faint
      }
      // A search after files explored joins them with a comma; other kinds with a dot.
      let joint = index == 0 ? Text("") : Text(phrase.verb.isEmpty && phrase.tone == .plain ? ", " : " · ")
        .foregroundColor(Palette.faint)
      let warning = phrase.tone == .failed
        ? Text("\(Text(Image(systemName: "exclamationmark.triangle.fill")).font(.system(size: 9.5)).foregroundColor(tone)) ")
        : Text("")
      let verb = Text(phrase.verb.isEmpty ? "" : phrase.verb + " ").foregroundColor(tone)
      let count = Text("\(phrase.count)").foregroundColor(phrase.tone == .plain ? Palette.ink : tone)
      let noun = Text(" " + phrase.noun).foregroundColor(tone)
      return Text("\(line)\(joint)\(warning)\(verb)\(count)\(noun)")
    }
    .monospacedDigit().lineLimit(2).fixedSize(horizontal: false, vertical: true)
    .accessibilityLabel(phrases.map(\.text).joined(separator: ", "))
  }
}

private struct CheckBlock: View {
  @Environment(\.threadScroll) private var scroll
  let check: TimelineCheck
  // A check that fails on screen flushes red once; its edge stays, and its
  // output opens on Show log.
  @State private var flush = 0.0
  @Environment(\.trunkRowState) private var rowState
  private var log: Bool {
    get { rowState?.opened.contains("check-log-\(check.command_id)") == true }
    nonmutating set {
      if newValue { rowState?.opened.insert("check-log-\(check.command_id)") }
      else { rowState?.opened.remove("check-log-\(check.command_id)") }
    }
  }
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 9) {
        icon
        Text(([check.command.program] + check.command.args).joined(separator: " "))
          .font(Typeface.mono(12)).foregroundStyle(Palette.checkCommand).lineLimit(1)
          .truncationMode(.middle)
        Spacer(minLength: 8)
        HStack(spacing: 4) {
          if let state = stateLabel { Text(state).font(Typeface.text(12)) }
          if let ms = check.duration_ms { Text(Clock.format(ms)).font(Typeface.mono(11.5)) }
        }.foregroundStyle(check.state == .failed ? Palette.checkFailure : Palette.checkMuted)
        if check.state == .failed, !tail.isEmpty {
          LogToggle(open: log, tint: Palette.checkText) {
            scroll?.hold()
            withAnimation(reduceMotion ? nil : Motion.ease) { log.toggle() }
          }
        }
      }
      .padding(.horizontal, 14).frame(height: 38)
      if check.state == .failed, !tail.isEmpty, log {
        Text(tail).font(Typeface.mono(11)).lineSpacing(4).foregroundStyle(Palette.checkFailure)
          .textSelection(.enabled)
          .padding(EdgeInsets(top: 2, leading: 14, bottom: 12, trailing: 14))
          .transition(.opacity)
      }
    }
    .frame(maxWidth: 600, alignment: .leading)
    .background {
      LinearGradient(
        colors: [Palette.checkFailureEdge.opacity(0.22), .clear], startPoint: .leading, endPoint: .trailing
      ).opacity(flush)
    }
    .overlay(alignment: .leading) {
      if check.state == .failed {
        Rectangle().fill(Palette.checkFailureEdge).frame(width: 3).transition(.move(edge: .top))
      }
    }
    .clipShape(RoundedRectangle(cornerRadius: 10))
    .background(RoundedRectangle(cornerRadius: 10).fill(Palette.checkBackground))
    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Palette.checkEdge))
    .overlay {
      RoundedRectangle(cornerRadius: 12).strokeBorder(Palette.checkFailureEdge.opacity(0.45 * flush), lineWidth: 4)
        .padding(-4).allowsHitTesting(false)
    }
    .animation(reduceMotion ? nil : Motion.ease, value: check.state)
    // A failed check usually arrives by unfolding its branch, so a failure
    // from the last few seconds flushes on appear as well as on change.
    .onAppear {
      let now = Int64(Date().timeIntervalSince1970 * 1000)
      if let ended = check.ended_ms, now - ended < 3000 { flushIfFailed() }
    }
    .onChange(of: check.state) { _, _ in flushIfFailed() }
  }

  private func flushIfFailed() {
    guard check.state == .failed, !reduceMotion else { return }
    flush = 1
    withAnimation(.easeOut(duration: 0.6).delay(0.05)) { flush = 0 }
  }

  @ViewBuilder private var icon: some View {
    switch check.state {
    case .running: Spinner(size: 9, color: Palette.checkText)
    case .passed: Image(systemName: "checkmark").font(.system(size: 11, weight: .regular)).foregroundStyle(Palette.checkText)
    case .failed: Image(systemName: "xmark").font(.system(size: 10, weight: .regular)).foregroundStyle(Palette.checkFailure)
    case .cancelled: Image(systemName: "minus.circle").font(.system(size: 11)).foregroundStyle(Palette.checkText)
    }
  }
  // Test counts are never parsed from output; show the result and the time only.
  private var stateLabel: String? {
    switch check.state {
    case .failed: "Failed"
    case .cancelled: "Cancelled"
    case .running, .passed: nil
    }
  }
  private var tail: String {
    let text = check.stderr.text.isEmpty ? check.stdout.text : check.stderr.text
    return text.split(separator: "\n", omittingEmptySubsequences: true).suffix(6).joined(
      separator: "\n")
  }
}

struct UserBubble: View {
  let text: String
  let delivery: String?
  // The newest reply is where a chosen option or a delivered message lands.
  var flight = "draft"
  static func flight(_ text: String) -> String { "reply-" + text }
  // Product decision: a sent message folds after 8 lines so a long paste
  // doesn't push the thread away; Show more opens it in place.
  static let foldLines = 8
  var body: some View {
    let message = AttachedMessage(text)
    VStack(alignment: .trailing, spacing: 4) {
      VStack(alignment: .leading, spacing: 8) {
        ForEach(message.files, id: \.path) { AttachedPreview(file: $0) }
        if !message.body.isEmpty {
          Folded(lines: Self.foldLines, ground: Palette.soft) {
            Text(message.body).font(Typeface.text(14)).lineSpacing(3).foregroundStyle(Palette.ink).textSelection(.enabled)
          }
        }
      }
      .capWidth(420)
      .padding(.horizontal, 14).padding(.vertical, 9)
      .background(
        UnevenRoundedRectangle(
          topLeadingRadius: 14, bottomLeadingRadius: 14, bottomTrailingRadius: 4,
          topTrailingRadius: 14
        ).fill(Palette.soft))
      .flight(flight)
      if let delivery {
        Label(delivery, systemImage: "clock").font(Typeface.text(12)).foregroundStyle(Palette.faint)
          .labelStyle(.titleAndIcon)
      }
    }
    .frame(maxWidth: .infinity, alignment: .trailing)
  }
}

// Text folded to a number of lines when it runs longer. Folded, Show more sits
// at the end of the last line over a fade, so the toggle costs no line of its
// own; opened, Show less follows the text. An unfolded copy, measured at the
// same width, tells whether anything is folded.
struct Folded<Content: View>: View {
  let lines: Int
  // What the text sits on, for the fade under Show more.
  var ground = Palette.sheet
  @ViewBuilder let content: Content
  @State private var open = false
  @State private var shown: CGFloat = 0
  @State private var whole: CGFloat = 0
  @Environment(\.threadScroll) private var scroll
  private var folded: Bool { !open && whole > shown + 1 }
  var body: some View {
    VStack(alignment: .leading, spacing: 4) {
      content.lineLimit(open ? nil : lines)
        .onGeometryChange(for: CGFloat.self, of: \.size.height) { shown = $0 }
        .background(alignment: .topLeading) {
          content.fixedSize(horizontal: false, vertical: true).hidden()
            .onGeometryChange(for: CGFloat.self, of: \.size.height) { whole = $0 }
        }
        .overlay(alignment: .bottomTrailing) {
          if folded {
            HStack(spacing: 0) {
              LinearGradient(colors: [ground.opacity(0), ground], startPoint: .leading, endPoint: .trailing).frame(width: 28)
              toggle.padding(.leading, 2).background(ground)
            }
            .fixedSize()
          }
        }
      if open { toggle }
    }
  }
  private var toggle: some View {
    Button(open ? "Show less" : "Show more") {
      scroll?.hold()
      open.toggle()
    }
    .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .medium)).foregroundStyle(Palette.fog)
  }
}

// Wraps its content at `width` while keeping the content's own size, so a short
// message hugs its text and a long one wraps in full. `fixedSize` would measure
// the height at the unwrapped width and cut the wrapped text short.
private struct CapWidth: Layout {
  let width: CGFloat
  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    subviews.first?.sizeThatFits(ProposedViewSize(width: min(proposal.width ?? width, width), height: nil)) ?? .zero
  }
  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
    subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
  }
}

extension View {
  fileprivate func capWidth(_ width: CGFloat) -> some View { CapWidth(width: width) { self } }
}

// The model that wrote a user-facing message, shown when a conversation model
// was in use.
private struct AuthorLine: View {
  let author: ProseAuthor
  var body: some View {
    HStack(spacing: 5) {
      ProviderMark(provider: author.provider, size: 6)
      Text("\(Text(author.model).monospacedDigit()) wrote this").font(Typeface.text(12))
    }
    .foregroundStyle(Palette.fog)
    .accessibilityElement(children: .combine)
  }
}

struct CutTag: View {
  let text: String
  var body: some View {
    Text(text).font(Typeface.text(12)).foregroundStyle(Palette.fog)
      .padding(.horizontal, 7).frame(height: 20)
      .overlay(
        Capsule().strokeBorder(Palette.branch, style: StrokeStyle(lineWidth: 1, dash: [3, 2])))
  }
}

// "Show log" beside a failure that has more to say than its first line.
private struct LogToggle: View {
  let open: Bool
  var tint = Palette.ink
  let toggle: () -> Void
  var body: some View {
    Button(action: toggle) {
      ZStack(alignment: .leading) {
        Text("Show log").hidden()
        Text(open ? "Hide log" : "Show log")
      }
      .contentShape(Rectangle())
    }
      .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .medium)).foregroundStyle(tint).fixedSize()
  }
}

struct Chevron: View {
  let open: Bool
  var body: some View {
    Image(systemName: "chevron.right").font(.system(size: 9, weight: .regular))
      .foregroundStyle(Palette.fog)
      .rotationEffect(.degrees(open ? 90 : 0))
  }
}

private struct CommandTools: View {
  let id: String
  let tally: ToolTally
  @Environment(\.threadRender) private var render
  @Environment(\.trunkRowState) private var rowState
  @Environment(\.threadScroll) private var scroll
  private var expanded: Bool {
    get { rowState?.opened.contains(id) == true }
    nonmutating set {
      if newValue { rowState?.opened.insert(id) } else { rowState?.opened.remove(id) }
    }
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      Button {
        scroll?.hold()
        expanded.toggle()
      } label: {
        HStack(spacing: 6) {
          if !tally.records.isEmpty { Chevron(open: expanded) }
          if let phrases = render.work[id]?.phrases, !phrases.isEmpty {
            PhraseRow(phrases: phrases)
          } else {
            Text("Commands")
          }
        }
        .font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(minHeight: 24)
      }.buttonStyle(.tactile).disabled(tally.records.isEmpty)
        .accessibilityLabel(expanded ? "Hide commands" : "Show commands")
      // The commands as they ran; where they ran and their raw records stay for
      // the stop check, where they decide something.
      if expanded {
        ForEach(tally.records) { record in
          Text(record.command ?? "Unknown command").lineLimit(3)
            .font(Typeface.mono(11)).foregroundStyle(Palette.fog).textSelection(.enabled)
        }
      }
    }
  }
}


// A role's conversation in the center column: the Lead's instructions, what the
// role did, and what it said. Read only: the user talks to the Lead.
struct RoleConversationView: View {
  let model: AppModel
  let branch: TrunkBranch
  let render: ThreadRender
  var openFile: (FileChange) -> Void = { _ in }
  let back: () -> Void
  @State private var actions = true
  @Environment(\.trunkColumn) private var column
  private var words: [TrunkBlock] { branch.blocks.steps.filter { if case .prose = $0 { true } else { false } } }
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 24) {
        Button(action: back) {
          HStack(spacing: 7) {
            Image(systemName: "chevron.left").font(.system(size: 9, weight: .regular))
            Text("Lead").font(Typeface.text(14))
          }
          .foregroundStyle(Palette.quiet).contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.ghost)).accessibilityLabel("Back to Lead").padding(.bottom, -5)
        HStack(spacing: 10) {
          RoleTile(symbol: branch.symbol, size: 28)
          Text(branch.role).font(Typeface.text(16, .medium)).foregroundStyle(Palette.ink)
          ProviderMark(provider: branch.provider, size: 6).padding(.leading, 6)
          Text(branch.model).font(Typeface.text(12)).foregroundStyle(Palette.quiet).padding(.leading, -4)
          Spacer()
          if model.canRestoreFiles && model.attemptFiles.canRewind,
            model.attemptFiles.snapshots?.attempt_id == branch.attemptID,
            let checkpoint = model.attemptFiles.snapshots?.checkpoint_id {
            Button("Rewind files") {
              model.rewindFiles(attempt: branch.attemptID, role: branch.role, checkpoint: checkpoint)
              back()
            }
            .buttonStyle(.tactile(.ghost)).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
            .tip("Restore files to before this call, including later calls and your edits.")
          }
          if model.control?.running_role?.attempt_id == branch.attemptID {
            Button("Stop") { model.action(.stopRole(branch.attemptID)) }
              .buttonStyle(.tactile(.ghost)).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
          }
        }
        AuthorRow(symbol: .compass, name: "Lead") {
          Text(branch.title).font(Typeface.text(14)).lineSpacing(4).foregroundStyle(Palette.ink).textSelection(.enabled)
        }
        if !render.activity.isEmpty || !commands.isEmpty {
          VStack(alignment: .leading, spacing: 13) {
            Button {
              withAnimation(Motion.ease) { actions.toggle() }
            } label: {
              HStack(spacing: 6) {
                Text("Actions").font(Typeface.text(14))
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .regular)).rotationEffect(.degrees(actions ? 0 : -90))
              }
              .foregroundStyle(Palette.quiet).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if actions { list }
          }
          .padding(.leading, 40)
        }
        if !words.isEmpty {
          AuthorRow(symbol: branch.symbol, name: branch.role) {
            BlockList(blocks: words, inspect: model.inspect, live: branch.state == .now)
          }
        }
        AttemptFilesView(files: model.attemptFiles, open: openFile).padding(.leading, 40)
      }
      .frame(maxWidth: column.width, alignment: .leading)
      .padding(EdgeInsets(top: 29, leading: column.margin, bottom: 16, trailing: column.margin))
      .frame(maxWidth: .infinity, alignment: .leading)
    }
    .background(Palette.sheet)
    .task(id: "\(branch.attemptID):\(model.control?.session ?? ""):\(model.control?.running == true):\(model.control?.workflow_revision ?? 0)") {
      model.attemptFiles.load(model: model, attempt: branch.attemptID)
    }
  }
  private var commands: [CommandRecord] { render.work["all"]?.commands ?? [] }
  // Paths read from the task's folder, and a reply's first line reads as words, not markdown.
  private func shown(_ line: ThreadActivityLine) -> String {
    var text = line.mono ? line.text : String(ParsedMarkdown.inline(line.text).characters)
    if let root = model.workspace?.path, !root.isEmpty { text = text.replacingOccurrences(of: root.hasSuffix("/") ? root : root + "/", with: "") }
    return text
  }
  private var list: some View {
    VStack(alignment: .leading, spacing: 9) {
      ForEach(render.activity) { line in
        HStack(spacing: 12) {
          Image(systemName: "checkmark").font(.system(size: 9, weight: .regular)).foregroundStyle(Palette.quiet).frame(width: 12)
          Text("\(Text(line.verb).font(Typeface.text(14)).foregroundColor(line.failed ? Palette.red : Palette.ink)) \(Text(shown(line)).font(line.mono ? Typeface.mono(12.5) : Typeface.text(14)))")
            .foregroundStyle(Palette.ink).lineLimit(2)
        }
      }
      ForEach(commands) { record in
        HStack(spacing: 12) {
          Group {
            if record.running {
              Spinner(size: 11)
            } else {
              Image(systemName: record.failed ? "xmark" : "checkmark").font(.system(size: 9, weight: .regular))
                .foregroundStyle(record.failed ? Palette.red : Palette.quiet)
            }
          }
          .frame(width: 12)
          Text("\(Text(record.running ? "Running" : "Ran").font(Typeface.text(14))) \(Text(record.command ?? "a command").font(Typeface.mono(12.5)))")
            .foregroundStyle(Palette.ink).lineLimit(2).textSelection(.enabled)
          Spacer(minLength: 8)
          if let started = model.control?.running_commands?.first(where: { $0.attempt_id == branch.attemptID && $0.record_id == record.id })?.started_ms {
            TimelineView(.periodic(from: .now, by: 1)) { context in
              Text(Clock.format(Int64(context.date.timeIntervalSince1970 * 1000) - started))
                .font(Typeface.text(12)).monospacedDigit().foregroundStyle(Palette.fog)
            }
          }
        }
      }
    }
  }
}
