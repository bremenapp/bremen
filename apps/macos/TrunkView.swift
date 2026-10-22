import SwiftUI

// Center panel: the Lead is a thick ink trunk at x = 12; other roles branch out
// at x = 43 and return. Geometry follows the canvas.
private enum Geometry {
  static let trunkX: CGFloat = 12
  static let leadInset: CGFloat = 36
  static let branchX: CGFloat = 43
  static let branchInset: CGFloat = 66
  // Role nodes sit quietly on the lines; the text beside them carries the weight.
  static let node: CGFloat = 20
}

struct TrunkView: View {
  let items: [TrunkItem]
  let inspect: (TimelineReference) -> Void
  // The saved account name for an attempt, when the provider has several.
  var account: (Int64) -> String? = { _ in nil }
  // The effort a role ran at, by role name (nil for the Lead) and model, when the crew pins it.
  var effort: (String?, String) -> Effort? = { _, _ in nil }
  // The trunk and the message box share one column. Its side margins grow
  // with the centre (a tenth of it each, 28–240pt), so the trunk keeps its
  // place on the left at any size; the column stops at 1100pt for reading,
  // and a wider centre leaves the rest on the right.
  var column: CGFloat = 720
  var margin: CGFloat = 28
  // Loads the page before the first one shown; nil once the start is shown.
  var earlier: (() -> Void)? = nil
  // The first sequence shown; it moves when an earlier page joins.
  var earliest: Int64 = 0
  static func margin(for width: CGFloat) -> CGFloat { min(240, max(28, width * 0.1)) }
  static func column(for width: CGFloat) -> CGFloat { min(1100, max(0, width - 2 * margin(for: width))) }
  @State private var toggled: Set<String> = []
  // The top of the thread is in or near view, so earlier history should load.
  @State private var nearTop = false
  // Items already shown when the task opened, including history pages that
  // arrive just after it. Only items added later animate in.
  @State private var known: Set<String> = []
  @State private var baselineUntil: Date?

  var body: some View {
    // The trunk starts at the Lead's first node: the request that opens a task
    // sits above it, and a task with only that request draws no line yet.
    let opening = items.prefix { item in
      switch item {
      case .user, .gap: true
      default: false
      }
    }
    let rest = items.dropFirst(opening.count)
    let lastUser = items.last { if case .user = $0 { true } else { false } }?.id
    ScrollView {
      VStack(alignment: .leading, spacing: 16) {
        // Long tasks open on their latest page; scrolling near the top loads
        // the page before it, which joins above what is shown.
        if let earlier {
          ProgressView().controlSize(.small).frame(maxWidth: .infinity, minHeight: 28)
            .onGeometryChange(for: Bool.self) { $0.frame(in: .scrollView).maxY > -240 } action: { near in
              nearTop = near
              if near { earlier() }
            }
        }
        ForEach(Array(opening)) { item in row(item, lastUser: lastUser) }
        if !rest.isEmpty {
          VStack(alignment: .leading, spacing: 16) {
            ForEach(Array(rest)) { item in row(item, lastUser: lastUser) }
          }
          .background(alignment: .topLeading) {
            Rectangle().fill(Palette.branch).frame(width: 1.5)
              .padding(.leading, Geometry.trunkX - 0.75)
          }
        }
      }
      .frame(maxWidth: column, alignment: .leading)
      .padding(EdgeInsets(top: 16, leading: margin, bottom: 16, trailing: margin))
      .frame(maxWidth: .infinity, alignment: .leading)
    }
    .defaultScrollAnchor(.bottom)
    .background(Palette.sheet)
    // A page that arrives while the top is still in view asks for the next.
    .onChange(of: earliest) { _, _ in if nearTop { earlier?() } }
    .onChange(of: items.map(\.id), initial: true) { _, ids in
      guard !ids.isEmpty else { return }
      let now = Date()
      if baselineUntil == nil { baselineUntil = now.addingTimeInterval(1) }
      if let until = baselineUntil, now < until { known.formUnion(ids) }
    }
  }

  private func arrived(_ id: String) -> Bool {
    guard let until = baselineUntil else { return false }
    return Date() >= until && !known.contains(id)
  }

  @ViewBuilder private func row(_ item: TrunkItem, lastUser: String?) -> some View {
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
      .padding(.leading, Geometry.leadInset)
    case .user(let id, let text, let delivery):
      UserBubble(text: text, delivery: delivery, flight: id == lastUser ? UserBubble.flight(text) : "bubble-" + id)
    case .notice(_, let text):
      TrunkKnot(fill: Palette.sheet, edge: Palette.fog) {
        Text(text).font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
      }
    case .problem(_, let text):
      TrunkKnot(fill: Palette.sheet, edge: Palette.red) {
        Text(text).font(Typeface.text(12.5)).foregroundStyle(Palette.red).textSelection(.enabled)
      }
    case .question(_, let text, let author):
      TrunkKnot(fill: Palette.Turn.fill, edge: Palette.Turn.edge, alignTop: true) {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
          Text("Question").font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
          VStack(alignment: .leading, spacing: 4) {
            Text(text).font(Typeface.text(13)).foregroundStyle(Palette.black)
              .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
            if let author { AuthorLine(author: author) }
          }
        }
      }
    case .lead(let lead):
      LeadView(
        lead: lead, inspect: inspect, expanded: binding(item.id, default: lead.kind != .check),
        account: account(lead.attemptID), effort: effort(nil, lead.model))
    case .branch(let branch):
      BranchView(
        branch: branch, inspect: inspect, expanded: binding(item.id, default: !branch.foldedByDefault),
        arrived: arrived(item.id), account: account(branch.attemptID), effort: effort(branch.role, branch.model))
    }
  }

  private func binding(_ id: String, default open: Bool) -> Binding<Bool> {
    Binding(
      get: { toggled.contains(id) ? !open : open },
      set: { value in
        if value == open { toggled.remove(id) } else { toggled.insert(id) }
      })
  }
}

// A small node on the trunk with content to its right.
private struct TrunkKnot<Content: View>: View {
  let fill: Color
  let edge: Color
  var alignTop = false
  @ViewBuilder let content: Content
  var body: some View {
    content
      .frame(maxWidth: .infinity, alignment: .leading)
      .padding(.leading, Geometry.leadInset)
      .frame(minHeight: 22)
      .overlay(alignment: alignTop ? .topLeading : .leading) {
        Circle().fill(fill).overlay(Circle().strokeBorder(edge, lineWidth: 1.5))
          .frame(width: 11, height: 11)
          .offset(x: Geometry.trunkX - 5.5, y: alignTop ? 4 : 0)
      }
  }
}

// The Lead's mark on the trunk: a thin ring, so the lines stay behind the text.
private struct LeadNode: View {
  var body: some View {
    Circle().fill(Palette.sheet)
      .overlay(Circle().strokeBorder(Palette.branch, lineWidth: 1.2))
      .overlay(RoleMark(symbol: .compass, size: 11, color: Palette.ink))
      .frame(width: Geometry.node, height: Geometry.node)
  }
}

private struct LeadView: View {
  let lead: TrunkLead
  let inspect: (TimelineReference) -> Void
  @Binding var expanded: Bool
  var account: String? = nil
  var effort: Effort? = nil

  var body: some View {
    switch lead.kind {
    case .conversation:
      // The writer line under the prose says who wrote it; no extra header.
      BlockList(blocks: lead.blocks, inspect: inspect, live: lead.live).padding(.leading, Geometry.leadInset)
    // A finished look with nothing to say, open or hand on draws nothing.
    case .check where !lead.live && lead.handoff == nil && lead.assessment == nil && lead.blocks.isEmpty
      && lead.handoffNotes.isEmpty:
      EmptyView()
    case .check:
      VStack(alignment: .leading, spacing: 10) {
        TrunkKnot(fill: Palette.sheet, edge: Palette.fog) {
          Button {
            withAnimation(Motion.ease) { expanded.toggle() }
          } label: {
            // The Lead's look between turns is process: one quiet line that opens.
            HStack(spacing: 8) {
              Chevron(open: expanded)
              Text(reason).font(Typeface.text(12.5)).foregroundStyle(Palette.fog).lineLimit(2)
              ForEach(lead.handoffNotes) { NoteRef(line: $0) }
              if let name = lead.handoffName {
                HandoffTarget(name: name, symbol: lead.handoffSymbol, live: lead.handoffLive)
              }
            }
          }.buttonStyle(.tactile)
        }
        if expanded && !lead.blocks.isEmpty {
          BlockList(blocks: lead.blocks, inspect: inspect, live: lead.live).padding(.leading, Geometry.leadInset)
        }
      }
    case .plan, .final:
      VStack(alignment: .leading, spacing: 10) {
        Button {
          withAnimation(Motion.ease) { expanded.toggle() }
        } label: {
          HStack(spacing: 10) {
            // Its place on the trunk says whether the Lead plans or checks.
            Text("Lead").font(Typeface.text(15, .semibold)).foregroundStyle(Palette.black)
            if !lead.model.isEmpty {
              RunModel(model: lead.model, provider: lead.provider, effort: effort, account: account)
            }
            Spacer(minLength: 8)
            Elapsed(start: lead.startedMs, end: lead.endedMs, live: lead.live)
          }.frame(minHeight: 28).contentShape(Rectangle())
        }.buttonStyle(.tactile)
        if lead.kind == .final, let assessment = lead.assessment {
          ResultCard(assessment: assessment)
        } else if !expanded {
          Button {
            withAnimation(Motion.ease) { expanded.toggle() }
          } label: {
            FoldLine(text: reason).contentShape(Rectangle())
          }.buttonStyle(.tactile)
        }
        if expanded && !lead.blocks.isEmpty {
          BlockList(blocks: lead.blocks, inspect: inspect, live: lead.live)
        }
      }
      .padding(.leading, Geometry.leadInset)
      .overlay(alignment: .topLeading) {
        LeadNode().offset(x: Geometry.trunkX - Geometry.node / 2, y: 4)
      }
    }
  }

  private var reason: String {
    lead.handoff?.reason ?? lead.assessment?.summary ?? (lead.live ? "Checking" : "Checked")
  }
}

private struct HandoffTarget: View {
  let name: String
  let symbol: RoleSymbol?
  var live = false
  var body: some View {
    HStack(spacing: 5) {
      Image(systemName: "arrow.right").font(.system(size: 9, weight: .semibold))
        .foregroundStyle(Palette.fog)
      if let symbol {
        Circle().fill(Palette.sheet)
          .overlay(Circle().strokeBorder(live ? Palette.ink : Palette.branch, lineWidth: 1.2))
          .overlay(RoleMark(symbol: symbol, size: 9, color: live ? Palette.ink : Palette.fog))
          .frame(width: 16, height: 16)
      }
      Text(name).font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
    }.fixedSize()
  }
}

private struct BranchView: View {
  let branch: TrunkBranch
  let inspect: (TimelineReference) -> Void
  @Binding var expanded: Bool
  // Started while the user was watching: the branch grows out of the trunk.
  var arrived = false
  var account: String? = nil
  var effort: Effort? = nil
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var grown: CGFloat = 1
  @State private var returned: CGFloat = 1

  private var now: Bool { branch.state == .now }
  // Output is arriving right now: the only time the "now" ring loops.
  private var streaming: Bool {
    now && branch.blocks.steps.contains { block in
      switch block {
      case .prose(_, _, let streaming, _, _), .thinking(_, _, _, let streaming), .output(_, _, let streaming):
        streaming
      default: false
      }
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      Button {
        withAnimation(reduceMotion ? nil : Motion.ease) { expanded.toggle() }
      } label: {
        header.contentShape(Rectangle())
      }.buttonStyle(.tactile)
        .accessibilityLabel("\(branch.role), \(branch.title)")
        .accessibilityHint(expanded ? "Collapse" : "Expand")
      if expanded {
        BlockList(blocks: branch.blocks, inspect: inspect, live: now, spine: now ? .now : .done)
        if now, let label = branch.liveLabel {
          LiveLine(text: label)
        }
      } else if let summary = branch.summary {
        // The summary and its chevron open the branch too.
        Button {
          withAnimation(reduceMotion ? nil : Motion.ease) { expanded.toggle() }
        } label: {
          FoldLine(text: summary, problem: branch.endReason == .error, notes: branch.notes)
            .contentShape(Rectangle())
        }.buttonStyle(.tactile)
      }
    }
    .padding(.leading, Geometry.branchInset)
    .padding(.bottom, now ? 0 : 16)
    .opacity(arrived && grown < 1 ? 0 : 1)
    .background(alignment: .topLeading) {
      ZStack(alignment: .topLeading) {
        BranchLines(part: .out, open: now).trim(from: 0, to: grown)
          .stroke(style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
        if !now {
          BranchLines(part: .back, open: false).trim(from: 0, to: returned)
            .stroke(style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
        }
      }
      .foregroundStyle(Palette.branch)
      .animation(reduceMotion ? nil : Motion.ease, value: now)
    }
    .overlay(alignment: .topLeading) {
      mark.offset(x: Geometry.branchX - Geometry.node / 2, y: 3)
        .scaleEffect(arrived && grown < 1 ? 0.3 : 1, anchor: .center)
    }
    .onAppear {
      guard arrived, !reduceMotion else { return }
      grown = 0
      withAnimation(.timingCurve(0.2, 0.8, 0.2, 1, duration: Motion.slow)) { grown = 1 }
    }
    // Finishing while on screen draws the line back to the trunk.
    .onChange(of: branch.state) { old, new in
      guard old == .now, new != .now, !reduceMotion else { return }
      returned = 0
      withAnimation(.timingCurve(0.2, 0.8, 0.2, 1, duration: Motion.slow).delay(0.05)) { returned = 1 }
    }
  }

  private var header: some View {
    HStack(spacing: 8) {
      // The role is the title, followed by the model and effort it ran on.
      Text(branch.role)
        .font(Typeface.text(expanded ? 14 : 13.5, expanded ? .semibold : .medium))
        .foregroundStyle(expanded ? Palette.black : Palette.ink)
        .fixedSize()
      RunModel(model: branch.model, provider: branch.provider, effort: effort, account: account)
      if branch.redo > 0 {
        Label("Retry \(branch.redo)", systemImage: "arrow.clockwise").labelStyle(.titleAndIcon)
          .font(Typeface.text(11)).foregroundStyle(Palette.fog).fixedSize()
      }
      Spacer(minLength: 10)
      Elapsed(start: branch.startedMs, end: branch.endedMs, live: now)
    }.frame(minHeight: 26)
  }

  private var mark: some View {
    // The working role reads in text color with its turning arc; the rest stay gray.
    Circle().fill(Palette.sheet)
      .overlay(Circle().strokeBorder(Palette.branch, lineWidth: 1.2))
      .overlay(RoleMark(symbol: branch.symbol, size: 11, color: now ? Palette.ink : Palette.fog))
      .frame(width: Geometry.node, height: Geometry.node)
      .background { if streaming && !reduceMotion { NowRing() } }
      .animation(reduceMotion ? nil : Motion.spring, value: branch.state)
  }
}

// The branch drawn as two strokes so each can grow: out of the trunk and down
// the spine, then the return elbow back into the trunk.
private struct BranchLines: Shape {
  enum Part { case out, back }
  let part: Part
  // A working branch runs to the bottom; a finished one leaves room for the return.
  let open: Bool
  func path(in rect: CGRect) -> Path {
    var p = Path()
    let trunk = Geometry.trunkX
    let x = Geometry.branchX
    let bottom = rect.maxY
    switch part {
    case .out:
      p.move(to: CGPoint(x: trunk, y: -12))
      p.addQuadCurve(to: CGPoint(x: trunk + 14, y: 13), control: CGPoint(x: trunk, y: 13))
      p.addLine(to: CGPoint(x: x - 13, y: 13))
      p.move(to: CGPoint(x: x, y: 27))
      p.addLine(to: CGPoint(x: x, y: open ? bottom : bottom - 14))
    case .back:
      p.move(to: CGPoint(x: x, y: bottom - 14))
      p.addQuadCurve(to: CGPoint(x: x - 14, y: bottom), control: CGPoint(x: x, y: bottom))
      p.addLine(to: CGPoint(x: trunk, y: bottom))
    }
    return p
  }
}

private struct BlockList: View {
  enum Spine { case none, now, done }
  let blocks: [TrunkBlock]
  let inspect: (TimelineReference) -> Void
  let live: Bool
  var spine: Spine = .none
  // Folded blocks the user opened: thinking and command output.
  @State private var opened: Set<String> = []
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      ForEach(blocks) { block in
        view(block).frame(maxWidth: .infinity, alignment: .leading)
          .overlay(alignment: .topLeading) {
            // Note rows put their own marks on the spine.
            if case .notes = block {} else { dot }
          }
          .transition(.opacity.combined(with: .offset(y: 6)))
      }
    }
    // Blocks that arrive while a role works ease in; history does not move.
    .animation(live && !reduceMotion ? Motion.ease : nil, value: blocks.map(\.id))
  }

  // Each block sits on the branch spine as a small node.
  @ViewBuilder private var dot: some View {
    switch spine {
    case .none: EmptyView()
    case .now, .done:
      Circle().fill(Palette.branch).frame(width: 5, height: 5)
        .offset(x: Geometry.branchX - Geometry.branchInset - 2.5, y: 7)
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
        MarkdownText(text: streaming && live ? text + " ▍" : text, size: 14, lineSpacing: 5, keepLines: true)
          .textSelection(.enabled)
        if let author { AuthorLine(author: author) }
        if interrupted { CutTag(text: "Cut off") }
      }
    case .thinking(let id, let seconds, let text, let streaming):
      VStack(alignment: .leading, spacing: 6) {
        Button {
          if opened.contains(id) { opened.remove(id) } else { opened.insert(id) }
        } label: {
          HStack(spacing: 6) {
            Chevron(open: opened.contains(id) || (streaming && live))
            Text("Thinking")
            if let seconds { Text("\(seconds)s").font(Typeface.text(11.5)).monospacedDigit() }
          }.font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(minHeight: 24)
        }.buttonStyle(.tactile)
        if opened.contains(id) || (streaming && live) {
          Text(text).font(Typeface.text(12.5)).lineSpacing(3).foregroundStyle(Palette.fog)
            .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
        }
      }
    case .tools(_, let tally):
      CommandTools(tally: tally)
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
      Text(text).font(Typeface.text(12)).foregroundStyle(Palette.fog)
    case .output(let id, let text, let streaming):
      VStack(alignment: .leading, spacing: 6) {
        Button {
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
              if opened.contains(id) { opened.remove(id) } else { opened.insert(id) }
            }
          }
        }.foregroundStyle(Palette.red)
        if opened.contains(id) {
          Text(text).font(Typeface.mono(11)).foregroundStyle(Palette.ink).textSelection(.enabled)
            .padding(9).frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 7).fill(Palette.paper))
        }
      }
    case .files(_, let files):
      FlowChips(files: files)
    case .check(let check):
      CheckBlock(check: check)
    case .notes(_, let lines):
      NoteBlock(lines: lines, onSpine: spine != .none)
    case .work(let id, let steps):
      let open = opened.contains(id)
      VStack(alignment: .leading, spacing: 8) {
        Button {
          if open { opened.remove(id) } else { opened.insert(id) }
        } label: {
          WorkLine(steps: steps, open: open, live: live && block.id == blocks.last?.id)
        }.buttonStyle(.tactile)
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
// latest block of a running role, that it is still going.
private struct WorkLine: View {
  let steps: [TrunkBlock]
  let open: Bool
  let live: Bool
  private var tally: ToolTally {
    steps.reduce(into: ToolTally()) { sum, step in
      guard case .tools(_, let t) = step else { return }
      sum.records += t.records
      sum.read += t.read
      sum.modified += t.modified
      sum.commands += t.commands
      sum.failed += t.failed
      sum.declined += t.declined
    }
  }
  private var seconds: Int {
    steps.reduce(0) { sum, step in
      if case .thinking(_, let s, _, _) = step { return sum + (s ?? 0) }
      return sum
    }
  }
  var body: some View {
    let tally = tally
    HStack(spacing: 12) {
      HStack(spacing: 6) {
        Chevron(open: open)
        Text(live ? "Working" : "Worked")
        if seconds > 0 { Text(Self.duration(seconds)).font(Typeface.text(11.5)).monospacedDigit() }
      }
      if tally.read > 0 { ToolChip(count: tally.read, label: "read") }
      if tally.modified > 0 { ToolChip(count: tally.modified, label: "edited") }
      if tally.commands > 0 { ToolChip(count: tally.commands, label: "run") }
      if tally.failed > 0 { ToolChip(count: tally.failed, label: "failed", tone: Palette.red) }
      if tally.declined > 0 { ToolChip(count: tally.declined, label: "denied", tone: Palette.fog) }
    }
    .font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(minHeight: 24)
  }
  static func duration(_ seconds: Int) -> String {
    seconds < 60 ? "\(seconds)s" : "\(seconds / 60)m \(seconds % 60)s"
  }
}

// What a role left at the end of its work: facts with their sources, questions
// for another role, and concerns. Marks sit where the spine dots would be.
private struct NoteBlock: View {
  let lines: [NoteLine]
  let onSpine: Bool

  var body: some View {
    VStack(alignment: .leading, spacing: 3) {
      HStack(spacing: 8) {
        Text("Notes").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        Rectangle().fill(Palette.rule).frame(height: 1)
      }.padding(.bottom, 2)
      ForEach(lines) { line in
        HStack(alignment: .top, spacing: 8) {
          if !onSpine { NoteMark(kind: line.kind) }
          row(line)
        }
        .overlay(alignment: .topLeading) {
          if onSpine {
            NoteMark(kind: line.kind).offset(x: Geometry.branchX - Geometry.branchInset - 8, y: 3)
          }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(Self.label(line))
      }
    }
  }

  private func row(_ line: NoteLine) -> some View {
    VStack(alignment: .leading, spacing: 3) {
      Text(line.text)
        .font(Typeface.text(12.5, line.kind == .question ? .medium : .regular))
        .foregroundStyle(line.kind == .question ? Palette.black : Palette.ink)
        .lineSpacing(2).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
      if !line.references.isEmpty || line.target != nil { chips(line) }
    }
  }

  private func chips(_ line: NoteLine) -> some View {
    FlowLayout(spacing: 6) {
      ForEach(line.references, id: \.self) { reference in
        Text(reference).font(Typeface.mono(10.5)).foregroundStyle(Palette.ink)
          .padding(.horizontal, 7).frame(height: 20)
          .background(RoundedRectangle(cornerRadius: 5).fill(Palette.paper))
      }
      if let target = line.target {
        HStack(spacing: 5) {
          if let symbol = line.targetSymbol {
            Circle().fill(Palette.sheet)
              .overlay(Circle().strokeBorder(Palette.ink, lineWidth: 1.6))
              .overlay(RoleMark(symbol: symbol, size: 9, color: Palette.ink))
              .frame(width: 16, height: 16)
          }
          Text(target)
          if line.passed {
            Image(systemName: "arrow.right").font(.system(size: 8, weight: .semibold))
            Text("Handoff")
          }
        }.font(Typeface.text(11.5)).foregroundStyle(Palette.fog).frame(height: 20)
      }
    }
  }

  private static func label(_ line: NoteLine) -> String {
    let kind = switch line.kind {
    case .fact: "Fact"
    case .question: "Question"
    case .concern: "Concern"
    }
    return [kind, line.text, line.target.map { "To \($0)" } ?? "", line.passed ? "Handoff" : ""]
      .filter { !$0.isEmpty }.joined(separator: ", ")
  }
}

private struct NoteMark: View {
  let kind: SharedWorkNote.Note.Kind
  var body: some View {
    ZStack {
      Circle().fill(Palette.sheet)
      switch kind {
      case .fact:
        Circle().strokeBorder(Palette.fog, lineWidth: 1.5)
        Image(systemName: "checkmark").font(.system(size: 7, weight: .heavy)).foregroundStyle(Palette.ink)
      case .question:
        Circle().strokeBorder(Palette.ink, lineWidth: 2)
        Text("?").font(Typeface.text(10, .semibold)).foregroundStyle(Palette.ink)
      case .concern:
        Circle().strokeBorder(Palette.fog, style: StrokeStyle(lineWidth: 1.5, dash: [2, 1.6]))
        Text("!").font(Typeface.text(10, .semibold)).foregroundStyle(Palette.ink)
      }
    }
    .frame(width: 16, height: 16)
    .accessibilityHidden(true)
  }
}

// A shared note the Lead put into a handoff.
private struct NoteRef: View {
  let line: NoteLine
  var body: some View {
    HStack(spacing: 5) {
      NoteMark(kind: line.kind).scaleEffect(0.875).frame(width: 14, height: 14)
      Text(line.text).font(Typeface.text(11.5)).foregroundStyle(Palette.ink).lineLimit(1)
        .frame(maxWidth: 260, alignment: .leading)
    }
    .padding(.leading, 4).padding(.trailing, 9).frame(height: 22).fixedSize()
    .overlay(Capsule().strokeBorder(Palette.rule))
    .tip(line.text)
  }
}

// A count and a word, without an icon: the role marks already use the eye and the pen.
private struct ToolChip: View {
  let count: Int
  let label: String
  var tone: Color = Palette.ink
  var body: some View {
    HStack(spacing: 4) {
      Text("\(count)").font(Typeface.text(12)).monospacedDigit().foregroundStyle(tone == Palette.ink ? Palette.ink : tone)
      Text(label).font(Typeface.text(12))
    }
    .foregroundStyle(tone == Palette.ink ? Palette.fog : tone)
    .frame(height: 22)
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
    // Wrap with a simple flow: macOS 14 has no built-in flow layout.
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
  let check: TimelineCheck
  // A check that fails on screen flushes red once; its edge stays, and its
  // output opens on Show log.
  @State private var flush = 0.0
  @State private var log = false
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
          LogToggle(open: log, tint: Palette.checkText) { withAnimation(reduceMotion ? nil : Motion.ease) { log.toggle() } }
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
        Label(delivery, systemImage: "clock").font(Typeface.text(11)).foregroundStyle(Palette.fog)
          .labelStyle(.titleAndIcon)
      }
    }
    .frame(maxWidth: .infinity, alignment: .trailing)
    .padding(.leading, 120)
  }
}

private struct ResultCard: View {
  let assessment: TaskPlanState.Evidence.Assessment
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(assessment.summary).font(Typeface.text(13)).foregroundStyle(Palette.black)
        .textSelection(.enabled)
      if !assessment.limitations.isEmpty {
        Text("Not checked: " + assessment.limitations.joined(separator: ", "))
          .font(Typeface.text(12)).foregroundStyle(Palette.fog)
      }
    }
    .padding(14)
    .frame(maxWidth: .infinity, alignment: .leading)
    .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Palette.rule))
  }
}

private struct FoldLine: View {
  let text: String
  var problem = false
  var notes: [NoteLine] = []
  var body: some View {
    HStack(spacing: 8) {
      Text(text).lineLimit(1).truncationMode(.tail)
        .foregroundStyle(problem ? Palette.red : Palette.fog)
      if !notes.isEmpty { CountChip(text: "Notes \(notes.count)") }
      let questions = notes.filter { $0.kind == .question }.count
      if questions > 0 { CountChip(text: "Questions \(questions)", question: true) }
      Spacer(minLength: 8)
      Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
        .foregroundStyle(Palette.fog)
    }
    .font(Typeface.text(12.5))
    .padding(.top, -8)
  }
}

// The model that wrote a user-facing message, shown when a conversation model
// was in use.
private struct AuthorLine: View {
  let author: ProseAuthor
  var body: some View {
    HStack(spacing: 5) {
      ProviderMark(provider: author.provider, size: 6)
      Text(author.model).font(Typeface.text(11)).monospacedDigit() + Text(" wrote this").font(Typeface.text(11))
    }
    .foregroundStyle(Palette.fog)
    .accessibilityElement(children: .combine)
  }
}

private struct CountChip: View {
  let text: String
  var question = false
  var body: some View {
    HStack(spacing: 4) {
      if question {
        Text("?").font(Typeface.text(8, .semibold)).frame(width: 12, height: 12)
          .overlay(Circle().strokeBorder(Palette.ink, lineWidth: 1.4))
      }
      Text(text).font(Typeface.text(11))
    }
    .foregroundStyle(Palette.ink).padding(.horizontal, 7).frame(height: 20)
    .background(Capsule().fill(Palette.soft)).fixedSize()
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
      .foregroundStyle(live ? Palette.black : Palette.fog)
      .frame(minWidth: 32, alignment: .trailing)
  }
}

// An arc that turns around a role mark while output streams.
private struct NowRing: View {
  var body: some View {
    TurningArc(length: 0.3, lineWidth: 1.5, period: 1, color: Palette.ink, moving: true)
      .frame(width: Geometry.node + 8, height: Geometry.node + 8)
      .allowsHitTesting(false)
  }
}

private struct LiveLine: View {
  let text: String
  var body: some View {
    // The pulsing node sits on the branch spine; the text aligns with the blocks.
    Text(text).font(Typeface.text(12)).foregroundStyle(Palette.fog)
      .overlay(alignment: .leading) {
        Spinner(size: 8, pulse: true)
          .offset(x: Geometry.branchX - Geometry.branchInset - 4)
      }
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
    Button(open ? "Hide log" : "Show log", action: toggle)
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
  let tally: ToolTally
  @State private var expanded = false
  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      Button { expanded.toggle() } label: {
        HStack(spacing: 12) {
          if !tally.records.isEmpty { Chevron(open: expanded) }
          if tally.read > 0 { ToolChip(count: tally.read, label: "read") }
          if tally.modified > 0 { ToolChip(count: tally.modified, label: "edited") }
          if tally.commands > 0 { ToolChip(count: tally.commands, label: "run") }
          if tally.failed > 0 {
            ToolChip(count: tally.failed, label: "failed", tone: Palette.red)
          }
          if tally.declined > 0 {
            ToolChip(count: tally.declined, label: "denied", tone: Palette.fog)
          }
        }
      }.buttonStyle(.tactile).disabled(tally.records.isEmpty)
        .accessibilityLabel("Show commands")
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
