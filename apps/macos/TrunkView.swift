import QuickLookThumbnailing
import SwiftUI

// Center panel: the Lead's words run down the column and every role it calls
// hangs under them on a short hook, as a chip that carries the role's state.
// Marks keep one size however long a role works, so a long task grows no lines
// beside its text.
private enum Geometry {
  // How far a role hangs in from the Lead's words.
  static let hang: CGFloat = 22
  static let chip: CGFloat = 26
}

// The open question's choices, drawn as a card in the thread.
struct TrunkDecision {
  let options: [QuestionOption]
  // The task's workspace, which previews are relative to.
  let root: String?
  let enabled: Bool
  let choose: (QuestionOption) -> Void
}

struct TrunkView: View {
  let items: [TrunkEntry]
  let state: ThreadStore
  let inspect: (TimelineReference) -> Void
  // The saved account name for an attempt, when the provider has several.
  var account: (Int64) -> String? = { _ in nil }
  // The effort a role ran at, by role name (nil for the Lead) and model, when the crew pins it.
  var effort: (String?, String) -> Effort? = { _, _ in nil }
  @Environment(\.trunkColumn) private var column
  // Loads the page before the first one shown; nil once the start is shown.
  var earlier: ((Int) -> Void)? = nil
  // Opening must finish before scrolling can request earlier items.
  var initialLoading = false
  var historyLoading = false
  var decision: TrunkDecision? = nil
  // Another request for the user (approval, stop check, limit), drawn at the
  // end of the thread in the same card as a question.
  var turn: AnyView? = nil
  // A request waits for the user. The Lead waits on the role it called, so the
  // role at work is the one that asked.
  var waiting = false
  var canAskRole = false
  var askRole: ((Int64, String) -> Void)? = nil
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
  // Product decision: side margins are 10% of the width (28–240pt); the column stops at 1100pt.
  nonisolated static func margin(for width: CGFloat) -> CGFloat { min(240, max(28, width * 0.1)) }
  nonisolated static func column(for width: CGFloat) -> CGFloat { min(1100, max(0, width - 2 * margin(for: width))) }

  var body: some View {
    let coordinateSpace = rowsSpace
    let lastUser = shown.last { if case .user = $0.value { true } else { false } }?.id
    // Eager on purpose: lazy rows at the live end of the thread could keep
    // re-placing themselves inside one SwiftUI update while an accessibility
    // client read the window, so the app never returned to its event loop
    // (docs/product-contract.md#화면).
    let rows = VStack(alignment: .leading, spacing: 16) {
      // Long tasks open on their latest page; scrolling near the top loads
      // the page before it, which joins above what is shown.
      if historyLoading && !filling {
        ProgressView().controlSize(.small).frame(maxWidth: .infinity, minHeight: 28)
      }
      ForEach(Array(shown)) { item in
        row(item, lastUser: lastUser)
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
      Group {
        if let turn {
          // The response card joins the end of the thread at its full height.
          VStack(alignment: .leading, spacing: 16) {
            if !items.isEmpty || historyLoading { rows }
            TurnCard { turn }
              .fixedSize(horizontal: false, vertical: true)
              .transition(.opacity.combined(with: .offset(y: 8)))
          }
        } else {
          rows
        }
      }
      .frame(maxWidth: column.width, alignment: .leading)
      .padding(EdgeInsets(top: 16, leading: column.margin, bottom: 16, trailing: column.margin))
      .frame(maxWidth: .infinity, alignment: .leading)
      .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height in
        memory.natural = height
        if let frame = memory.frame { atEnd = memory.atEnd(frame) }
      }
      // A thread shorter than the window sits at its bottom, by the message box.
      // Not SwiftUI's alignment anchor: its content inset could outlast a short
      // thread and send a move to the end one window short.
      // A disclosure keeps the top gap it had when pressed. Enough space below
      // the rows prevents a collapse from clamping the current scroll offset.
      .padding(.top, memory.heldTop ?? 0)
      .frame(minHeight: viewport + memory.heldOffset,
        alignment: memory.heldTop == nil ? .bottom : .top)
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

  private func row(_ entry: TrunkEntry, lastUser: String?) -> some View {
    let attempt: Int64?
    let ran: Effort?
    var asks = false
    switch entry.value {
    case .lead(let lead): attempt = lead.attemptID; ran = lead.effort ?? effort(nil, lead.model)
    case .branch(let branch):
      attempt = branch.attemptID; ran = branch.effort ?? effort(branch.role, branch.model)
      asks = waiting && branch.state == .now
    default: attempt = nil; ran = nil
    }
    return TrunkRow(entry: entry, state: state.row(entry.id), inspect: inspect,
      account: attempt.flatMap(account), effort: ran, lastUser: lastUser == entry.id, asks: asks,
      canAskRole: canAskRole, askRole: askRole,
      from: entry.render.question_from,
      decision: { if case .question = entry.value { return decision }; return nil }())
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
    guard let heldTop else { return true }
    return abs(frame.offset - (heldTop + natural - frame.container)) <= 2
  }

  func hold() {
    follow.hold()
    guard let frame else { return }
    heldTop = heldTop ?? max(0, frame.container - natural)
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
extension EnvironmentValues {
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
  let account: String?
  let effort: Effort?
  let lastUser: Bool
  // This role's request waits for the user.
  let asks: Bool
  var canAskRole = false
  var askRole: ((Int64, String) -> Void)? = nil
  let from: ThreadQuestionOrigin?
  let decision: TrunkDecision?
  static func == (lhs: Self, rhs: Self) -> Bool {
    lhs.entry == rhs.entry && lhs.state === rhs.state && lhs.account == rhs.account
      && lhs.effort == rhs.effort && lhs.lastUser == rhs.lastUser && lhs.asks == rhs.asks && lhs.from == rhs.from
      && lhs.decision?.options == rhs.decision?.options && lhs.decision?.root == rhs.decision?.root
      && lhs.decision?.enabled == rhs.decision?.enabled && lhs.canAskRole == rhs.canAskRole
  }
  var body: some View {
    row.environment(\.trunkRowState, state).environment(\.trunkMarkdown, entry.markdown).environment(\.threadRender, entry.render)
  }
  @ViewBuilder private var row: some View {
    let item = entry.value
    switch item {
    case .gap(_, let text):
      HStack(spacing: 8) {
        Image(systemName: "exclamationmark.triangle").font(.system(size: 11))
        Text(text)
      }
      .font(Typeface.text(12)).foregroundStyle(Palette.fog)
      .padding(.horizontal, 10).padding(.vertical, 6)
      .overlay(
        RoundedRectangle(cornerRadius: 8).strokeBorder(
          Palette.branch, style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
      )
    case .user(let id, let text, let delivery):
      UserBubble(text: text, delivery: delivery, flight: lastUser ? UserBubble.flight(text) : "bubble-" + id)
    case .notice(_, let text):
      TrunkKnot(fill: Palette.sheet, edge: Palette.fog) {
        Text(text).font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
      }
    case .problem(_, let text):
      TrunkKnot(fill: Palette.sheet, edge: Palette.red) {
        Text(text).font(Typeface.text(12.5)).foregroundStyle(Palette.red).textSelection(.enabled)
      }
    case .question(_, let text, let author):
      DecisionView(text: text, author: author, from: from, decision: decision)
    case .lead(let lead):
      LeadView(
        lead: lead, inspect: inspect, expanded: binding(default: lead.kind != .check),
        account: account, effort: effort)
    case .branch(let branch):
      BranchView(
        branch: branch, inspect: inspect, expanded: binding(default: false),
        arrived: entry.firstRevision > 0, asks: asks, state: state, summary: entry.summary, render: entry.render, account: account, effort: effort, canAsk: canAskRole, ask: askRole)
    }
  }

  private func binding(default open: Bool) -> Binding<Bool> {
    Binding(get: { state.expanded ?? open }, set: { state.expanded = $0 })
  }
}

// A small ring before a line the thread notes on its own.
private struct TrunkKnot<Content: View>: View {
  let fill: Color
  let edge: Color
  @ViewBuilder let content: Content
  var body: some View {
    HStack(spacing: 8) {
      Circle().fill(fill).overlay(Circle().strokeBorder(edge, lineWidth: 1.5)).frame(width: 9, height: 9)
      content
    }
    .frame(maxWidth: .infinity, minHeight: 22, alignment: .leading)
  }
}

private struct LeadView: View {
  @Environment(\.threadScroll) private var scroll
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  let lead: TrunkLead
  let inspect: (TimelineReference) -> Void
  @Binding var expanded: Bool
  var account: String? = nil
  var effort: Effort? = nil

  var body: some View {
    switch lead.kind {
    case .conversation:
      // The writer line under the prose says who wrote it; no extra header.
      BlockList(blocks: lead.blocks, inspect: inspect, live: lead.live, liveLabel: lead.liveLabel)
    case .check:
      // The roles it calls hang under these words.
      BlockList(blocks: lead.blocks, inspect: inspect, live: lead.live, liveLabel: lead.liveLabel)
    case .plan, .final:
      VStack(alignment: .leading, spacing: 10) {
        Button {
          scroll?.hold()
          withAnimation(reduceMotion ? nil : Motion.ease) { expanded.toggle() }
        } label: {
          HStack(spacing: 8) {
            Chevron(open: expanded)
            RoleMark(symbol: .compass, size: 14, color: Palette.ink)
            Text("Lead").font(Typeface.text(15, .semibold)).foregroundStyle(Palette.black)
            if !lead.model.isEmpty {
              RunModel(model: lead.model, provider: lead.provider, effort: effort, account: account)
            }
            Spacer(minLength: 8)
            Elapsed(start: lead.startedMs, end: lead.endedMs, live: lead.live)
          }.frame(minHeight: 28).contentShape(Rectangle())
        }.buttonStyle(.tactile)
        if expanded && !lead.blocks.isEmpty {
          BlockList(blocks: lead.blocks, inspect: inspect, live: lead.live, liveLabel: lead.liveLabel)
        }
      }
    }
  }

}

// A role call hangs under the Lead's words on a short hook: a chip with the
// role's mark, name and time, tinted by its state, and a tail with the model and
// effort it ran on. A working role shows its latest steps as they happen; a
// finished one keeps two lines of its report and the lines it changed. The chip
// opens the Lead's instructions, the files and every step; its tip shows the
// instructions too.
struct BranchView: View {
  @Environment(\.threadScroll) private var scroll
  let branch: TrunkBranch
  let inspect: (TimelineReference) -> Void
  @Binding var expanded: Bool
  // Started while the user was watching: the role fades in on its hook.
  var arrived = false
  // Its request waits for the user: the light stops until they answer.
  var asks = false
  let state: TrunkRowState
  let summary: AttributedString?
  let render: ThreadRender
  var account: String? = nil
  var effort: Effort? = nil
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var canAsk = false
  var ask: ((Int64, String) -> Void)? = nil
  @State private var showing = false
  @State private var grown: CGFloat = 1

  private var now: Bool { branch.state == .now }
  static func questionEnabled(_ branch: TrunkBranch, atUserBoundary: Bool) -> Bool {
    atUserBoundary && branch.state != .now && !branch.replyAttempts.contains { $0.state == .now }
  }
  private var questionEnabled: Bool { Self.questionEnabled(branch, atUserBoundary: canAsk) }
  private var failed: Bool { branch.endReason == .error }
  private var tone: RoleTone { failed ? .failed : asks ? .waits : now ? .now : .done }
  private var steps: [TrunkBlock] { branch.blocks.steps }
  // The host prepares the current activity and changed-file summaries.
  private var files: [FileTouch] { render.files }
  private var work: ThreadWorkSummary { render.work["all"] ?? ThreadWorkSummary() }
  private var instructions: String? { branch.title != branch.role ? branch.title : nil }
  // Failed checks and errors stay in view even while the steps are folded.
  private var problems: [TrunkBlock] {
    steps.filter { block in
      switch block {
      case .check(let check): check.state == .failed
      case .error: true
      default: false
      }
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      header
      VStack(alignment: .leading, spacing: 5) {
        if now {
          ActivityLines(lines: render.activity, live: !asks)
        } else {
          if let summary {
            MarkdownLine(plain: summary)
          } else if let summary = branch.summary {
            Text(summary).font(Typeface.text(13.5)).foregroundStyle(failed ? Palette.red : Palette.fog)
          }
        }
        if !steps.isEmpty {
          Button(action: toggle) {
            // The same line as any folded work, over every step, report included.
            WorkLine(summary: work, open: expanded, live: false, counts: !now).contentShape(Rectangle())
          }
          .buttonStyle(.tactile)
          .accessibilityLabel(expanded ? "Hide \(branch.role)'s steps" : "Show \(branch.role)'s steps")
        }
        if !problems.isEmpty && !expanded {
          BlockList(blocks: problems, inspect: inspect, live: false).padding(.top, 2)
        }
        if expanded {
          if let instructions { InstructionLine(id: "instructions", text: instructions) }
          if !files.isEmpty { FlowChips(files: files).padding(.top, 2) }
          BlockList(blocks: branch.blocks, inspect: inspect, live: now, liveLabel: branch.liveLabel)
            .padding(.leading, 14).padding(.top, 2)
            .overlay(alignment: .leading) { Rectangle().fill(Palette.branch).frame(width: 1) }
          ForEach(branch.replies ?? [], id: \.id) { reply in
            RoleReplyView(reply: reply, inspect: inspect, render: render)
          }
          if ask != nil {
            RoleQuestionComposer(role: branch.role, text: Binding(get: { state.questionDraft }, set: { state.questionDraft = $0 }),
              enabled: questionEnabled, send: sendQuestion)
          }
        }
      }
      .padding(.leading, 4)
    }
    .padding(.leading, Geometry.hang)
    .overlay(alignment: .topLeading) {
      // From the gap above down into the chip: one size however long the role works.
      Hook().stroke(tone.hook, style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
        .frame(width: 12, height: Geometry.chip / 2 + 6)
        .offset(x: Geometry.hang - 14, y: -6)
    }
    .opacity(arrived && grown < 1 ? 0 : 1)
    .sheet(isPresented: $showing) {
      RoleConversationView(branch: branch, render: render, inspect: inspect)
    }
    .onAppear {
      guard arrived, !state.arrivalConsumed else { return }
      state.arrivalConsumed = true
      guard !reduceMotion else { return }
      grown = 0
      withAnimation(.timingCurve(0.2, 0.8, 0.2, 1, duration: Motion.slow)) { grown = 1 }
    }
  }

  private func sendQuestion() {
    let text = state.questionDraft.trimmingCharacters(in: .whitespacesAndNewlines)
    guard questionEnabled && !text.isEmpty else { return }
    ask?(branch.attemptID, text)
  }

  private func toggle() { showing = true }

  private var header: some View {
    HStack(spacing: 8) {
      Button(action: toggle) {
        // The tail tucks under the chip, so the two read as one part.
        HStack(spacing: -14) {
          RoleChip(symbol: branch.symbol, name: branch.role, tone: tone,
            start: branch.startedMs, end: branch.endedMs).zIndex(1)
          ModelTail(model: branch.model, provider: branch.provider, effort: effort, account: account)
        }
        .contentShape(Rectangle())
      }
      .buttonStyle(.tactile)
      .tip(instructions ?? "")
      // The button reads its parts (role, time, model, effort, account); the state follows.
      .accessibilityValue(tone.spoken)
      if branch.redo > 0 {
        Label("Retry \(branch.redo)", systemImage: "arrow.clockwise").labelStyle(.titleAndIcon)
          .font(Typeface.text(11)).foregroundStyle(Palette.fog).fixedSize()
      }
      Spacer(minLength: 10)
      if !now { Changed(files: files) }
    }
    .frame(minHeight: Geometry.chip)
  }
}

// Direct questions stay inside the expanded branch, below its saved answers.
struct RoleQuestionComposer: View {
  let role: String
  @Binding var text: String
  let enabled: Bool
  let send: () -> Void
  var body: some View {
    HStack(spacing: 8) {
      TextField("Ask \(role)…", text: $text)
        .textFieldStyle(.plain).onSubmit(send)
        .accessibilityLabel("Ask \(role)")
      Button("Ask", action: send).buttonStyle(.tactile)
        .disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
    }
    .font(Typeface.text(13)).padding(.leading, 14).padding(.vertical, 6)
    .disabled(!enabled).opacity(enabled ? 1 : 0.4)
  }
}

private struct RoleReplyView: View {
  let reply: RoleReply
  let inspect: (TimelineReference) -> Void
  let render: ThreadRender
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      InstructionLine(id: "reply-\(reply.id)-instructions", text: reply.question)
      ForEach(reply.attempts, id: \.attemptID) { attempt in
        HStack(spacing: 6) {
          RoleChip(symbol: attempt.symbol, name: attempt.role,
            tone: attempt.endReason == .error ? .failed : attempt.state == .now ? .now : .done,
            start: attempt.startedMs, end: attempt.endedMs)
          ModelTail(model: attempt.model, provider: attempt.provider, effort: attempt.effort, account: nil)
        }
        BlockList(blocks: attempt.blocks, inspect: inspect, live: attempt.state == .now, liveLabel: attempt.liveLabel)
          .environment(\.threadRender, render.replies?[String(attempt.attemptID)] ?? ThreadRender())
      }
    }
    .padding(.leading, 14).padding(.top, 6)
  }
}

// The total lines a role changed, from the files it reported.
private struct Changed: View {
  let files: [FileTouch]
  var body: some View {
    let add = files.compactMap(\.additions).reduce(0, +)
    let del = files.compactMap(\.deletions).reduce(0, +)
    HStack(spacing: 6) {
      if add > 0 { Text("+\(add)").foregroundStyle(Palette.added) }
      if del > 0 { Text("−\(del)").foregroundStyle(Palette.red) }
    }
    .font(Typeface.text(12)).monospacedDigit()
  }
}

// What the Lead asked the role to do, hanging off its name.
private struct InstructionLine: View {
  let id: String
  let text: String
  @Environment(\.trunkRowState) private var state
  @Environment(\.threadScroll) private var scroll
  private var open: Bool { state?.opened.contains(id) == true }
  var body: some View {
    HStack(alignment: .firstTextBaseline, spacing: 7) {
      Elbow().stroke(Palette.branch, style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
        .frame(width: 9, height: 9).offset(y: -2)
      VStack(alignment: .leading, spacing: 4) {
        Button(action: toggle) {
          HStack(spacing: 6) {
            Chevron(open: open)
            Text("Instructions")
          }.font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        }
        .buttonStyle(.tactile)
        .accessibilityLabel(open ? "Hide instructions" : "Show full instructions")
        Text(text).font(Typeface.text(13)).foregroundStyle(Palette.ink.opacity(0.85))
          .lineLimit(open ? nil : 2).fixedSize(horizontal: false, vertical: true)
          .textSelection(.enabled)
      }
    }
  }

  private func toggle() {
    scroll?.hold()
    if open { state?.opened.remove(id) } else { state?.opened.insert(id) }
  }
}

// The bend from a role's name down to what it was asked.
private struct Elbow: Shape {
  func path(in rect: CGRect) -> Path {
    var p = Path()
    p.move(to: CGPoint(x: rect.minX, y: rect.minY))
    p.addLine(to: CGPoint(x: rect.minX, y: rect.maxY - 4))
    p.addQuadCurve(to: CGPoint(x: rect.minX + 4, y: rect.maxY), control: CGPoint(x: rect.minX, y: rect.maxY))
    p.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY))
    return p
  }
}

// Markdown read as one plain paragraph, cut at two lines.
private struct MarkdownLine: View {
  let plain: AttributedString
  var body: some View {
    Text(plain).font(Typeface.text(13.5)).lineSpacing(3).foregroundStyle(Palette.ink)
      .lineLimit(2).textSelection(.enabled).frame(maxWidth: 640, alignment: .leading)
  }
}

// A working role's latest steps, one line each, newest last with a brass caret.
private struct ActivityLines: View {
  let lines: [ThreadActivityLine]
  let live: Bool
  var body: some View {
    let lines = lines
    VStack(alignment: .leading, spacing: 4) {
      ForEach(lines) { line in
        HStack(alignment: .firstTextBaseline, spacing: 8) {
          // A failure warns; the step under way is lit by the light passing over it.
          if line.failed {
            Image(systemName: "exclamationmark.triangle.fill").font(.system(size: 9.5)).foregroundStyle(Palette.red)
          }
          if live && line.id == lines.last?.id {
            SweepText(runs: [
              .init(text: line.verb.isEmpty ? "" : line.verb + "  ", color: Palette.ink),
              .init(text: line.text, mono: line.mono, color: line.failed ? Palette.red : Palette.fog),
            ])
          } else {
            if !line.verb.isEmpty {
              Text(line.verb).font(Typeface.text(12.5)).foregroundStyle(line.failed ? Palette.red : Palette.ink)
            }
            Text(line.text).font(line.mono ? Typeface.mono(11.5) : Typeface.text(12.5))
              .foregroundStyle(line.failed ? Palette.red : Palette.fog).lineLimit(1).truncationMode(.middle)
          }
          if let add = line.additions, add > 0 { Text("+\(add)").font(Typeface.mono(11.5)).foregroundStyle(Palette.added) }
          if let del = line.deletions, del > 0 { Text("−\(del)").font(Typeface.mono(11.5)).foregroundStyle(Palette.red) }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(line.verb.isEmpty ? line.text : "\(line.verb) \(line.text)")
      }
      if lines.isEmpty && live {
        SweepText(runs: [.init(text: "Starting")])
      }
    }
    .animation(Motion.ease, value: lines.map(\.id))
  }
}

// A role's state: grey once done, brass while it works, red when its run failed.
// Red means the run itself failed, not that the role found a problem; failed
// steps show on the work line.
enum RoleTone {
  case done, now, waits, failed
  var fill: AnyShapeStyle {
    switch self {
    case .done, .waits: AnyShapeStyle(Palette.soft)
    case .now: AnyShapeStyle(LinearGradient(colors: [Palette.brass, Palette.brassFill], startPoint: .leading, endPoint: .trailing))
    case .failed: AnyShapeStyle(Palette.red)
    }
  }
  var text: Color {
    switch self {
    case .done, .waits: Palette.black
    case .now: Palette.onBrass
    case .failed: .white
    }
  }
  var time: Color {
    switch self {
    case .done: Palette.fog
    case .now, .waits: Palette.black
    case .failed: Palette.red
    }
  }
  var hook: Color {
    switch self {
    case .done: Palette.branch
    case .now: Palette.brassFill
    case .waits: Palette.Turn.edge.opacity(0.55)
    case .failed: Palette.red.opacity(0.45)
    }
  }
  var spoken: String {
    switch self {
    case .done: "done"
    case .now: "working"
    case .waits: "waiting for you"
    case .failed: "failed"
    }
  }
}

// The role's mark, name and time on one pill; a working one has light passing over it.
private struct RoleChip: View {
  let symbol: RoleSymbol
  let name: String
  let tone: RoleTone
  let start: Int64?
  let end: Int64?
  var body: some View {
    HStack(spacing: 6) {
      if tone == .waits { TurnDot(size: 9) }
      RoleMark(symbol: symbol, size: 12, color: tone.text)
      Text(name).font(Typeface.text(14, .semibold)).foregroundStyle(tone.text).lineLimit(1).fixedSize()
      Elapsed(start: start, end: end, live: tone == .now || tone == .waits, tint: tone.time, minWidth: 0)
        .padding(.horizontal, 7).frame(height: 18)
        .background(Capsule().fill(Palette.sheet))
    }
    .padding(.leading, 9).padding(.trailing, 4)
    .frame(height: Geometry.chip)
    .background {
      Capsule().fill(tone.fill)
      if tone == .now { ChipSheen().clipShape(Capsule()) }
    }
    .layoutPriority(1)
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
      HStack(spacing: -14) {
        RoleChip(symbol: part.symbol, name: part.name, tone: part.waits ? .waits : .now, start: part.start, end: nil)
          .zIndex(1)
        Text("Back to latest").font(Typeface.text(12.5)).foregroundStyle(Palette.ink).fixedSize()
          .padding(.leading, 23).padding(.trailing, 11)
          .frame(height: Geometry.chip)
      }
      // The shadow belongs to the capsule, not to the chip and words inside it.
      .background(Capsule().fill(Palette.sheet).elevation(.floating))
      .overlay(Capsule().strokeBorder(Palette.rule, lineWidth: 1))
      .contentShape(Capsule())
    }
    .buttonStyle(.tactile)
    .accessibilityElement(children: .combine)
    .accessibilityLabel("Back to latest, \(part.name) \(part.waits ? RoleTone.waits.spoken : RoleTone.now.spoken)")
  }
}

// The model and effort a role ran on, as a thin tail behind its chip.
private struct ModelTail: View {
  let model: String
  let provider: String
  let effort: Effort?
  let account: String?
  var body: some View {
    HStack(spacing: 5) {
      ProviderMark(provider: provider, size: 7)
      Text(model).foregroundStyle(Palette.ink).lineLimit(1).truncationMode(.middle)
      if let effort { Text(EffortLabel.text(effort)).foregroundStyle(Palette.fog).fixedSize() }
      if let account { Text(account).foregroundStyle(Palette.fog).lineLimit(1) }
    }
    .font(Typeface.text(12.5))
    .padding(.leading, 23).padding(.trailing, 10)
    .frame(height: Geometry.chip)
    .overlay(Capsule().strokeBorder(Palette.selection, lineWidth: 1))
  }
}

// What the thread calls an effort: its level, or the picker's words when the model sets it.
enum EffortLabel {
  static func text(_ effort: Effort) -> String {
    switch effort {
    case .level(let value): value
    case .modelDefined: "Set by model"
    }
  }
}

// The bend from the gap above a role down into its chip.
private struct Hook: Shape {
  func path(in rect: CGRect) -> Path {
    var p = Path()
    p.move(to: CGPoint(x: rect.minX, y: rect.minY))
    p.addLine(to: CGPoint(x: rect.minX, y: rect.maxY - 7))
    p.addQuadCurve(to: CGPoint(x: rect.minX + 7, y: rect.maxY), control: CGPoint(x: rect.minX, y: rect.maxY))
    p.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY))
    return p
  }
}

// Light passing over a working chip. Core Animation moves it, as with SweepText,
// so a working role costs no SwiftUI frames; with Reduce Motion it stays away.
private struct ChipSheen: NSViewRepresentable {
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  func makeNSView(context: Context) -> SheenView { SheenView() }
  func updateNSView(_ view: SheenView, context: Context) {
    guard view.moving == reduceMotion else { return }
    view.moving = !reduceMotion
    view.animate()
  }

  final class SheenView: MotionView {
    var moving = true
    private let band = CAGradientLayer()
    override func setUp() {
      band.startPoint = CGPoint(x: 0, y: 0.5)
      band.endPoint = CGPoint(x: 1, y: 0.5)
      layer?.masksToBounds = true
      layer?.addSublayer(band)
    }
    override func layout() {
      super.layout()
      still { band.frame = CGRect(x: -bounds.width, y: 0, width: bounds.width * 0.6, height: bounds.height) }
      animate()
    }
    override func paint() {
      let light = CGColor(gray: 1, alpha: 0.45)
      still { band.colors = [light.copy(alpha: 0)!, light, light.copy(alpha: 0)!] }
    }
    override func animate() {
      band.removeAllAnimations()
      band.isHidden = !moving
      guard moving, window != nil, bounds.width > 0 else { return }
      let pass = CABasicAnimation(keyPath: "position.x")
      pass.fromValue = -bounds.width * 0.3
      pass.toValue = bounds.width * 1.3
      pass.duration = 2.2
      pass.repeatCount = .infinity
      band.add(pass, forKey: "pass")
    }
  }
}

// The user's turn: the role it came from, then the question with its choices.
// When a choice comes with a file, the files sit side by side; a click opens one
// at full size in the panel, and the line under it chooses.
private struct DecisionView: View {
  let text: String
  let author: ProseAuthor?
  // The role whose report raised the question, when one came right before it.
  let from: ThreadQuestionOrigin?
  let decision: TrunkDecision?
  private var options: [QuestionOption] { decision?.options ?? [] }
  private var previews: Bool { options.contains { $0.preview != nil } }
  @State private var width: CGFloat = 600
  // Looking is not answering: a click selects (and opens the file), and only
  // Choose sends. The layout can reflow under the pointer when the panel opens.
  @Environment(\.trunkRowState) private var rowState
  @Environment(\.trunkMarkdown) private var markdown
  private var selected: Int? {
    get { rowState?.selectedChoice }
    nonmutating set { rowState?.selectedChoice = newValue }
  }
  // All in one row when they fit at 120pt or more, four as two by two; otherwise
  // one per row, so a row never ends with a lone choice.
  private var columns: Int {
    let fit = Int((width + 12) / 132)
    if options.count <= min(3, fit) { return options.count }
    if options.count == 4 && fit >= 2 { return 2 }
    return 1
  }

  var body: some View {
    TurnCard {
      VStack(alignment: .leading, spacing: 4) {
        if let from {
          HStack(spacing: 6) {
            Text("from").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
            OriginChip(origin: from)
          }
          .padding(.bottom, 6)
          .accessibilityElement(children: .combine)
        }
        // A short question is the card's heading; a long one reads as a paragraph, so
        // ten bold lines do not crowd out the choices.
        if text.count <= TrunkItem.questionHeadingLength {
          Text(text).font(Typeface.text(15, .semibold)).foregroundStyle(Palette.black)
            .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
        } else {
          MarkdownText(text: text, size: 14, lineSpacing: 4, parsed: markdown[text]).foregroundStyle(Palette.black)
            .textSelection(.enabled)
        }
        if let author { AuthorLine(author: author) }
        if let decision, !options.isEmpty {
          Group {
            if previews {
              LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 12, alignment: .top), count: columns),
                        alignment: .leading, spacing: 14) {
                ForEach(Array(options.enumerated()), id: \.offset) { index, option in
                  PreviewChoice(
                    index: index + 1, option: option, decision: decision, row: columns == 1,
                    selected: selected == index) { selected = index }
                }
              }
            } else {
              VStack(alignment: .leading, spacing: 2) {
                ForEach(Array(options.enumerated()), id: \.offset) { index, option in
                  TextChoice(index: index + 1, option: option, decision: decision, selected: selected == index) {
                    selected = index
                  }
                }
              }
            }
          }
          .padding(.top, 8)
          .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
          HStack {
            Spacer(minLength: 0)
            let choice = selected.flatMap { options.indices.contains($0) ? options[$0] : nil }
            Button {
              if let choice { decision.choose(choice) }
            } label: {
              Text(choice.map { "Choose \($0.label)" } ?? "Select a choice").font(Typeface.text(12.5, .medium))
                .lineLimit(1).foregroundStyle(choice == nil ? Palette.fog : Palette.onBrand)
                .padding(.horizontal, 12).frame(height: 30)
                .background(RoundedRectangle(cornerRadius: 8).fill(choice == nil ? Palette.soft : Palette.brand))
            }
            .buttonStyle(.tactile(.solid, radius: 8)).disabled(choice == nil || !decision.enabled)
            .flight(choice.map { UserBubble.flight($0.label) } ?? "choose")
          }
          .padding(.top, 12)
        }
      }
      .onChange(of: options, initial: true) { _, options in rowState?.receiveChoices(options) }
      .onChange(of: text) { _, _ in selected = nil }
    }
  }
}

// Everything that waits for the user looks the same: the only card in the
// thread with an amber border. The border says whose turn it is.
struct TurnCard<Content: View>: View {
  @ViewBuilder let content: Content
  var body: some View {
    content
      .padding(EdgeInsets(top: 14, leading: 16, bottom: 16, trailing: 16))
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(RoundedRectangle(cornerRadius: 12).fill(Palette.sheet))
      .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Palette.Turn.edge, lineWidth: 1.5))
      .accessibilityElement(children: .contain)
      .accessibilityLabel("Waiting for you")
  }
}

// The role whose report raised a question, as a small chip in its state's color.
private struct OriginChip: View {
  let origin: ThreadQuestionOrigin
  var body: some View {
    let failed = origin.failed ?? false
    HStack(spacing: 5) {
      RoleMark(symbol: origin.symbol, size: 10, color: failed ? .white : Palette.ink)
      Text(origin.role).font(Typeface.text(12, .semibold)).foregroundStyle(failed ? .white : Palette.black)
    }
    .padding(.leading, 6).padding(.trailing, 8).frame(height: 20)
    .background(Capsule().fill(failed ? Palette.red : Palette.soft))
  }
}


private struct ChoiceNumber: View {
  let index: Int
  let recommended: Bool
  var body: some View {
    Text("\(index)").font(Typeface.mono(11)).frame(width: 20, height: 20)
      .foregroundStyle(recommended ? Palette.onBrass : Palette.fog)
      .background(RoundedRectangle(cornerRadius: 6).fill(recommended ? Palette.brassFill : Palette.soft))
  }
}

private struct TextChoice: View {
  let index: Int
  let option: QuestionOption
  let decision: TrunkDecision
  let selected: Bool
  let select: () -> Void
  @State private var hover = false
  var body: some View {
    Button(action: select) {
      HStack(alignment: .top, spacing: 10) {
        ChoiceNumber(index: index, recommended: option.recommended)
        VStack(alignment: .leading, spacing: 2) {
          HStack(spacing: 8) {
            Text(option.label).font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
            if option.recommended {
              Text("Recommended").font(Typeface.text(11, .medium)).foregroundStyle(Palette.brass)
            }
          }
          if !option.description.isEmpty {
            Text(option.description).font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
              .fixedSize(horizontal: false, vertical: true)
          }
        }
        Spacer(minLength: 0)
      }
      .padding(.horizontal, 10).padding(.vertical, 8)
      .background(RoundedRectangle(cornerRadius: 8).fill(
        selected || hover ? Palette.selection : option.recommended ? Palette.brassFill.opacity(0.16) : .clear))
      .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(selected ? Palette.ink : .clear, lineWidth: 1.5))
      .contentShape(RoundedRectangle(cornerRadius: 8))
    }
    .buttonStyle(.plain).disabled(!decision.enabled)
    .onHover { hover = $0 }
    .keyboardShortcut(KeyEquivalent(Character("\(index)")), modifiers: .command)
    .accessibilityAddTraits(selected ? .isSelected : [])
    .accessibilityHint("Select, ⌘\(index)")
  }
}

// A choice with a file: one target that selects it and opens the file at full
// size in the panel.
private struct PreviewChoice: View {
  let index: Int
  let option: QuestionOption
  let decision: TrunkDecision
  // One per row in a narrow column: a small file beside the words.
  var row = false
  let selected: Bool
  let select: () -> Void
  @Environment(\.openFile) private var openFile
  @State private var hover = false
  var body: some View {
    let layout = row ? AnyLayout(HStackLayout(alignment: .top, spacing: 10)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 7))
    Button {
      select()
      // The outline marks the pick, so no file chip flies to the panel.
      if let path = option.preview { openFile?(FileTouch(path: path), nil) }
    } label: {
      layout {
        PreviewThumbnail(url: url)
          .aspectRatio(4 / 3, contentMode: .fit)
          .clipShape(RoundedRectangle(cornerRadius: 8))
          .overlay(
            RoundedRectangle(cornerRadius: 8).strokeBorder(
              selected ? Palette.ink : option.recommended ? Palette.brassFill : Palette.rule,
              lineWidth: selected || option.recommended ? 2 : 1))
          .overlay(alignment: .topLeading) {
            if option.recommended {
              Text("Recommended").font(Typeface.text(11, .medium)).foregroundStyle(Palette.onBrass).fixedSize()
                .padding(.horizontal, 6).frame(height: 18)
                .background(RoundedRectangle(cornerRadius: 5).fill(Palette.brassFill)).padding(6)
            }
          }
          .overlay(alignment: .topTrailing) {
            if hover && option.preview != nil && !row {
              Text("Open").font(Typeface.text(11)).foregroundStyle(Palette.ink)
                .padding(.horizontal, 6).frame(height: 18)
                .background(RoundedRectangle(cornerRadius: 5).fill(Palette.sheet.opacity(0.92)))
                .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(Palette.rule)).padding(6)
            }
          }
          .frame(width: row ? 104 : nil)
        VStack(alignment: .leading, spacing: 3) {
          HStack(spacing: 7) {
            ChoiceNumber(index: index, recommended: option.recommended)
            Text(option.label).font(Typeface.text(13, .semibold)).foregroundStyle(Palette.black).lineLimit(2)
          }
          if !option.description.isEmpty {
            Text(option.description).font(Typeface.text(12)).foregroundStyle(Palette.fog)
              .fixedSize(horizontal: false, vertical: true)
          }
          if let path = option.preview {
            Text(path).font(Typeface.mono(11)).foregroundStyle(Palette.fog).lineLimit(1).truncationMode(.middle)
          }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
      }
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain).disabled(!decision.enabled)
    .onHover { hover = $0 }
    .keyboardShortcut(KeyEquivalent(Character("\(index)")), modifiers: .command)
    .tip(option.preview ?? option.label)
    .accessibilityAddTraits(selected ? .isSelected : [])
    .accessibilityLabel(option.label).accessibilityHint("Select and open the file, ⌘\(index)")
  }
  private var url: URL? {
    guard let root = decision.root, let path = option.preview else { return nil }
    return URL(fileURLWithPath: root).appendingPathComponent(path)
  }
}

// The system's own thumbnail of a file: images, web pages, Markdown and patches alike.
private struct PreviewThumbnail: View {
  let url: URL?
  @Environment(\.displayScale) private var scale
  @State private var image: NSImage?
  var body: some View {
    ZStack {
      Palette.paper
      if let image {
        Image(nsImage: image).resizable().aspectRatio(contentMode: .fill)
      } else {
        Image(systemName: "doc").font(.system(size: 18)).foregroundStyle(Palette.fog)
      }
    }
    .task(id: url) {
      image = nil
      guard let url else { return }
      let request = QLThumbnailGenerator.Request(
        fileAt: url, size: CGSize(width: 480, height: 360), scale: scale, representationTypes: .thumbnail)
      if let thumbnail = try? await QLThumbnailGenerator.shared.generateBestRepresentation(for: request) {
        image = thumbnail.nsImage
      }
    }
  }
}

private struct BlockList: View {
  @Environment(\.threadScroll) private var scroll
  let blocks: [TrunkBlock]
  let inspect: (TimelineReference) -> Void
  let live: Bool
  // What the running attempt is doing now, for its latest work line.
  var liveLabel: String? = nil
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
    VStack(alignment: .leading, spacing: 12) {
      ForEach(blocks) { block in
        view(block).frame(maxWidth: .infinity, alignment: .leading)
          .transition(.opacity.combined(with: .offset(y: 6)))
      }
    }
    // Blocks that arrive while a role works ease in; history does not move.
    .animation(live && !reduceMotion ? Motion.ease : nil, value: blocks.map(\.id))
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
        MarkdownText(text: streaming && live ? text + " ▍" : text, size: 14, lineSpacing: 5, keepLines: true,
          parsed: markdown[streaming && live ? text + " ▍" : text])
          .textSelection(.enabled)
        if let author { AuthorLine(author: author) }
        if interrupted { CutTag(text: "Cut off") }
      }
    case .thinking(let id, let seconds, let text, let streaming):
      VStack(alignment: .leading, spacing: 6) {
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
        if opened.contains(id) || (streaming && live) {
          Text(text).font(Typeface.text(12.5)).lineSpacing(3).foregroundStyle(Palette.fog)
            .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
        }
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
      Text(text).font(Typeface.text(11.5)).foregroundStyle(Palette.faint)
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
          Text(first).font(Typeface.text(12.5)).lineLimit(2).textSelection(.enabled)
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
      FlowChips(files: files)
    case .check(let check):
      CheckBlock(check: check)
    case .roleCall:
      // The role's chip carries the instructions, in its tip and when opened.
      EmptyView()

    case .work(let id, let steps):
      let open = opened.contains(id)
      VStack(alignment: .leading, spacing: 8) {
        Button {
          scroll?.hold()
          if open { opened.remove(id) } else { opened.insert(id) }
        } label: {
          WorkLine(summary: render.work[id] ?? ThreadWorkSummary(), open: open, live: live && block.id == blocks.last?.id, label: liveLabel)
        }.buttonStyle(.tactile)
        // Reading folds away; the commands it ran stay in sight, the latest three.
        if !open {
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
        }
        if open {
          VStack(alignment: .leading, spacing: 8) {
            ForEach(steps) { step in AnyView(view(step)) }
          }
          .padding(.leading, 14)
        }
      }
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

// A file a role touched opens in the panel's Files tab when clicked; the chip's
// place in the window lets it fly there.
struct OpenFileKey: EnvironmentKey {
  static let defaultValue: (@MainActor (FileTouch, CGRect?) -> Void)? = nil
}
extension EnvironmentValues {
  var openFile: (@MainActor (FileTouch, CGRect?) -> Void)? {
    get { self[OpenFileKey.self] }
    set { self[OpenFileKey.self] = newValue }
  }
}

private struct FlowChips: View {
  let files: [FileTouch]
  @Environment(\.openFile) private var openFile
  @Environment(\.paneSplit) private var split
  @State private var frames: [String: CGRect] = [:]
  var body: some View {
    // Wrap file chips in a flow that measures each chip at its natural width.
    FlowLayout(spacing: 6) {
      ForEach(files, id: \.path) { file in
        Button { openFile?(file, frames[file.path]) } label: {
          FileChip(file: file)
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { frames[file.path] = $0 }
        }
          .buttonStyle(.tactile(.row, radius: 7)).disabled(openFile == nil)
          .tip(file.path)
          .onDrag { PaneDrag.threadFile(file.path).provider() }
          .splitMenu(.threadFile(file.path), split: split)
      }
    }
  }
}

struct FileChip: View {
  let file: FileTouch
  var body: some View {
    HStack(spacing: 6) {
      Text(file.name).font(Typeface.mono(11.5)).foregroundStyle(Palette.black)
      if let add = file.additions, add > 0 {
        Text("+\(add)").font(Typeface.mono(11.5)).foregroundStyle(Palette.added)
      }
      if let del = file.deletions, del > 0 {
        Text("−\(del)").font(Typeface.mono(11.5)).foregroundStyle(Palette.red)
      }
    }
    .padding(.horizontal, 9).frame(height: 24)
    .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.rule))
    .contentShape(RoundedRectangle(cornerRadius: 7))
  }
}

private struct FlowLayout: Layout {
  var spacing: CGFloat
  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    arrange(proposal.width ?? .infinity, subviews).size
  }
  func placeSubviews(
    in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()
  ) {
    for (index, point) in arrange(bounds.width, subviews).points.enumerated() {
      subviews[index].place(
        at: CGPoint(x: bounds.minX + point.x, y: bounds.minY + point.y), proposal: .unspecified)
    }
  }
  private func arrange(_ width: CGFloat, _ subviews: Subviews) -> (size: CGSize, points: [CGPoint]) {
    var points: [CGPoint] = []
    var x: CGFloat = 0
    var y: CGFloat = 0
    var line: CGFloat = 0
    var widest: CGFloat = 0
    for view in subviews {
      let size = view.sizeThatFits(.unspecified)
      if x > 0 && x + size.width > width {
        x = 0
        y += line + spacing
        line = 0
      }
      points.append(CGPoint(x: x, y: y))
      x += size.width + spacing
      line = max(line, size.height)
      widest = max(widest, x - spacing)
    }
    return (CGSize(width: widest, height: y + line), points)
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
          if let state = stateLabel { Text(state).font(Typeface.text(11.5)) }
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
    case .passed: Image(systemName: "checkmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(Palette.checkText)
    case .failed: Image(systemName: "xmark").font(.system(size: 10, weight: .bold)).foregroundStyle(Palette.checkFailure)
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
  var body: some View {
    VStack(alignment: .trailing, spacing: 4) {
      Text(text).font(Typeface.text(13.5)).lineSpacing(3).foregroundStyle(Palette.black)
        .textSelection(.enabled)
        .padding(.horizontal, 13).padding(.vertical, 9)
        .background(
          UnevenRoundedRectangle(
            topLeadingRadius: 14, bottomLeadingRadius: 14, bottomTrailingRadius: 4,
            topTrailingRadius: 14
          ).fill(Palette.paper))
        .flight(flight)
      if let delivery {
        Label(delivery, systemImage: "clock").font(Typeface.text(11)).foregroundStyle(Palette.faint)
          .labelStyle(.titleAndIcon)
      }
    }
    .frame(maxWidth: .infinity, alignment: .trailing)
    .padding(.leading, 120)
  }
}

// The model that wrote a user-facing message, shown when a conversation model
// was in use.
private struct AuthorLine: View {
  let author: ProseAuthor
  var body: some View {
    HStack(spacing: 5) {
      ProviderMark(provider: author.provider, size: 6)
      Text("\(Text(author.model).monospacedDigit()) wrote this").font(Typeface.text(11))
    }
    .foregroundStyle(Palette.fog)
    .accessibilityElement(children: .combine)
  }
}

// A role's model, effort and account, in gray after its name.
private struct RunModel: View {
  let model: String
  let provider: String
  var effort: Effort? = nil
  var account: String? = nil
  var body: some View {
    HStack(spacing: 5) {
      ProviderMark(provider: provider, size: 7)
      Text([model, EffortText.text(effort), account].compactMap { $0 }.joined(separator: " · "))
        .lineLimit(1).truncationMode(.middle)
    }
    .font(Typeface.text(12)).foregroundStyle(Palette.fog)
  }
}

private struct Elapsed: View {
  let start: Int64?
  let end: Int64?
  let live: Bool
  var tint: Color? = nil
  var minWidth: CGFloat = 32
  var body: some View {
    if let start {
      if live {
        TimelineView(.periodic(from: .now, by: 1)) { context in
          label(Int64(context.date.timeIntervalSince1970 * 1000) - start)
        }
      } else if let end {
        label(end - start)
      }
    }
  }
  private func label(_ ms: Int64) -> some View {
    Text(Clock.format(ms)).font(Typeface.text(11, live ? .medium : .regular)).monospacedDigit()
      .foregroundStyle(tint ?? (live ? Palette.black : Palette.fog))
      .frame(minWidth: minWidth, alignment: .trailing)
  }
}

struct CutTag: View {
  let text: String
  var body: some View {
    Text(text).font(Typeface.text(11)).foregroundStyle(Palette.fog)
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
    Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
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


struct RoleConversationView: View {
  let branch: TrunkBranch
  let render: ThreadRender
  let inspect: (TimelineReference) -> Void
  @Environment(\.dismiss) private var dismiss
  @State private var actions = false
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 10) {
        RoleMark(symbol: branch.symbol, size: 18, color: Palette.ink)
        Text(branch.role).font(Typeface.text(15, .semibold)).foregroundStyle(Palette.black)
        Text(branch.model).font(Typeface.text(12)).foregroundStyle(Palette.fog)
        Spacer()
        Button { dismiss() } label: { Image(systemName: "xmark") }.buttonStyle(.plain)
      }.padding(20)
      Divider().overlay(Palette.rule)
      ScrollView {
        VStack(alignment: .leading, spacing: 22) {
          Text("Lead's instructions").font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.fog)
          Text(branch.title).font(Typeface.text(13)).foregroundStyle(Palette.ink).textSelection(.enabled)
          if let status = branch.liveLabel ?? branch.summary {
            Text(status).font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
          }
          BlockList(blocks: branch.blocks.filter { if case .prose = $0 { return true }; return false }, inspect: inspect,
            live: branch.state == .now)
          DisclosureGroup("Actions", isExpanded: $actions) {
            if !render.files.isEmpty { FlowChips(files: render.files).padding(.vertical, 8) }
            BlockList(blocks: branch.blocks.filter { if case .prose = $0 { return false }; return true },
              inspect: inspect, live: branch.state == .now, liveLabel: branch.liveLabel)
          }.font(Typeface.text(12.5, .medium)).foregroundStyle(Palette.ink)
        }.padding(28).frame(maxWidth: .infinity, alignment: .leading)
      }
    }.frame(width: 720, height: 640).background(Palette.sheet)
  }
}
