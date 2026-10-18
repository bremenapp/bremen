import SwiftUI

// Center panel: the Lead is a thick ink trunk at x = 12; other roles branch out
// at x = 43 and return. Geometry follows the canvas (board 3, kit board 5).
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
  var usage: TaskUsageReport?
  // The saved account name for an attempt, when the provider has several.
  var account: (Int64) -> String? = { _ in nil }
  // The trunk and the message box share one centred column that fills the
  // centre less its margins, up to 1100pt.
  var column: CGFloat = 720
  static func column(for width: CGFloat) -> CGFloat { min(1100, max(480, width - 64)) }
  @State private var toggled: Set<String> = []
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
        ForEach(Array(opening)) { item in row(item, lastUser: lastUser) }
        if !rest.isEmpty {
          VStack(alignment: .leading, spacing: 16) {
            ForEach(Array(rest)) { item in row(item, lastUser: lastUser) }
          }
          .background(alignment: .topLeading) {
            Rectangle().fill(Palette.trunk).frame(width: 2)
              .padding(.leading, Geometry.trunkX - 1)
          }
        }
      }
      .frame(maxWidth: column, alignment: .leading)
      .padding(EdgeInsets(top: 16, leading: 28, bottom: 16, trailing: 28))
      .frame(maxWidth: .infinity)
    }
    .defaultScrollAnchor(.bottom)
    .background(Palette.sheet)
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
      TrunkKnot(fill: Palette.sheet, edge: Palette.faint) {
        Text(text).font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
      }
    case .problem(_, let text):
      TrunkKnot(fill: Palette.sheet, edge: Palette.red) {
        Text(text).font(Typeface.text(12.5)).foregroundStyle(Palette.red).textSelection(.enabled)
      }
    case .question(_, let text, let author):
      TrunkKnot(fill: Palette.black, edge: Palette.black, alignTop: true) {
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
      LeadView(lead: lead, inspect: inspect, usage: usage, expanded: binding(item.id, default: lead.kind != .check))
    case .branch(let branch):
      BranchView(
        branch: branch, inspect: inspect, expanded: binding(item.id, default: !branch.foldedByDefault),
        arrived: arrived(item.id), account: account(branch.attemptID))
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
        Circle().fill(fill).overlay(Circle().strokeBorder(edge, lineWidth: 2.5))
          .frame(width: 14, height: 14)
          .offset(x: Geometry.trunkX - 7, y: alignTop ? 3 : 0)
      }
  }
}

private struct LeadNode: View {
  var checked = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var body: some View {
    Circle().fill(Palette.sheet)
      .overlay(Circle().strokeBorder(Palette.trunk, lineWidth: 2))
      .overlay(RoleMark(symbol: .compass, size: 11, weight: 1.7, color: Palette.trunk))
      .overlay(alignment: .bottomTrailing) {
        if checked {
          DoneBadge().offset(x: 4, y: 4).transition(.scale(scale: 0.2).combined(with: .opacity))
        }
      }
      .frame(width: Geometry.node, height: Geometry.node)
      .animation(reduceMotion ? nil : Motion.spring, value: checked)
  }
}

private struct DoneBadge: View {
  var body: some View {
    Circle().fill(Palette.sheet)
      .overlay(Circle().strokeBorder(Palette.fog, lineWidth: 1.2))
      .overlay(
        Image(systemName: "checkmark").font(.system(size: 5, weight: .heavy))
          .foregroundStyle(Palette.fog)
      )
      .frame(width: 10, height: 10)
      .background(Circle().fill(Palette.sheet).frame(width: 13, height: 13))
  }
}

private struct LeadView: View {
  let lead: TrunkLead
  let inspect: (TimelineReference) -> Void
  let usage: TaskUsageReport?
  @Binding var expanded: Bool

  var body: some View {
    switch lead.kind {
    case .conversation:
      // The writer line under the prose says who wrote it; no extra header.
      BlockList(blocks: lead.blocks, inspect: inspect, live: lead.live).padding(.leading, Geometry.leadInset)
    case .check:
      VStack(alignment: .leading, spacing: 10) {
        TrunkKnot(fill: Palette.sheet, edge: Palette.trunk) {
          Button {
            withAnimation(Motion.ease) { expanded.toggle() }
          } label: {
            HStack(spacing: 8) {
              Text("Checked").font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
              Text(reason).font(Typeface.text(12.5)).foregroundStyle(Palette.ink).lineLimit(2)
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
            Text(lead.kind == .plan ? "Plan" : "Final check").font(Typeface.text(15, .semibold))
              .foregroundStyle(Palette.black)
            Text("Lead").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
            Spacer(minLength: 8)
            Elapsed(start: lead.startedMs, end: lead.endedMs, live: lead.live)
          }.frame(minHeight: 28).contentShape(Rectangle())
        }.buttonStyle(.tactile)
        if lead.kind == .final, let assessment = lead.assessment {
          ResultCard(assessment: assessment, usage: usage)
        } else if !expanded {
          FoldLine(text: reason)
        }
        if expanded && !lead.blocks.isEmpty {
          BlockList(blocks: lead.blocks, inspect: inspect, live: lead.live)
        }
      }
      .padding(.leading, Geometry.leadInset)
      .overlay(alignment: .topLeading) {
        LeadNode(checked: lead.endedMs != nil).offset(x: Geometry.trunkX - Geometry.node / 2, y: 4)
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
        .foregroundStyle(Palette.faint)
      if let symbol {
        Circle().fill(live ? Palette.lime : Palette.sheet)
          .overlay(Circle().strokeBorder(live ? Palette.onLime : Palette.fog, lineWidth: 1.2))
          .overlay(RoleMark(symbol: symbol, size: 9, color: live ? Palette.onLime : Palette.fog))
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
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var grown: CGFloat = 1
  @State private var returned: CGFloat = 1

  private var now: Bool { branch.state == .now }
  // Output is arriving right now: the only time the "now" ring loops.
  private var streaming: Bool {
    now && branch.blocks.contains { block in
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
        FoldLine(text: summary, problem: branch.endReason == .error, notes: branch.notes)
      }
    }
    .padding(.leading, Geometry.branchInset)
    .padding(.bottom, now ? 0 : 16)
    .opacity(arrived && grown < 1 ? 0 : 1)
    .background(alignment: .topLeading) {
      ZStack(alignment: .topLeading) {
        BranchLines(part: .out, open: now).trim(from: 0, to: grown)
          .stroke(style: StrokeStyle(lineWidth: now ? 3 : 2, lineCap: .round))
        if !now {
          BranchLines(part: .back, open: false).trim(from: 0, to: returned)
            .stroke(style: StrokeStyle(lineWidth: 2, lineCap: .round))
        }
      }
      .foregroundStyle(now ? Palette.lime : Palette.branch)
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
      Text(branch.title)
        .font(Typeface.text(expanded ? 14 : 13.5, expanded ? .semibold : .medium))
        .foregroundStyle(expanded ? Palette.black : Palette.ink)
        .lineLimit(1).truncationMode(.tail)
      Text(branch.role).font(Typeface.text(11.5)).foregroundStyle(Palette.fog).fixedSize()
      if branch.redo > 0 {
        Label("Retry \(branch.redo)", systemImage: "arrow.clockwise").labelStyle(.titleAndIcon)
          .font(Typeface.text(11)).foregroundStyle(Palette.fog).fixedSize()
      }
      Spacer(minLength: 10)
      if now { ModelPill(model: branch.model, provider: branch.provider, account: account) }
      Elapsed(start: branch.startedMs, end: branch.endedMs, live: now)
    }.frame(minHeight: 26)
  }

  private var mark: some View {
    // Only the working role stands out; finished ones fall back to the lines' tone.
    Circle().fill(now ? Palette.lime : Palette.sheet)
      .overlay(Circle().strokeBorder(now ? Palette.onLime : Palette.fog, lineWidth: 1.5))
      .overlay(RoleMark(symbol: branch.symbol, size: 11, color: now ? Palette.onLime : Palette.fog))
      .overlay(alignment: .bottomTrailing) {
        if branch.state == .done && branch.endReason == .completed {
          DoneBadge().offset(x: 4, y: 4).transition(.scale(scale: 0.2).combined(with: .opacity))
        }
      }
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
    case .now:
      Circle().fill(Palette.lime).overlay(Circle().strokeBorder(Palette.onLime, lineWidth: 1.5))
        .frame(width: 7, height: 7).offset(x: Geometry.branchX - Geometry.branchInset - 3.5, y: 6)
    case .done:
      Circle().fill(Palette.sheet).overlay(Circle().strokeBorder(Palette.branch, lineWidth: 1.5))
        .frame(width: 7, height: 7).offset(x: Geometry.branchX - Geometry.branchInset - 3.5, y: 6)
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
        (Text(text) + Text(streaming && live ? " ▍" : "").foregroundColor(Palette.black))
          .font(Typeface.text(14)).lineSpacing(5).foregroundStyle(Palette.ink)
          .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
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
      CommandTools(tally: tally, inspect: inspect)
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
    case .error(_, let text):
      HStack(spacing: 8) {
        Image(systemName: "exclamationmark.triangle").font(.system(size: 12))
        Text(text).font(Typeface.text(12.5)).textSelection(.enabled)
      }.foregroundStyle(Palette.red)
    case .files(_, let files):
      FlowChips(files: files)
    case .check(let check):
      CheckBlock(check: check)
    case .notes(_, let lines):
      NoteBlock(lines: lines, onSpine: spine != .none)
    }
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
        Circle().strokeBorder(Palette.faint, lineWidth: 1.5)
        Image(systemName: "checkmark").font(.system(size: 7, weight: .heavy)).foregroundStyle(Palette.ink)
      case .question:
        Circle().strokeBorder(Palette.ink, lineWidth: 2)
        Text("?").font(Typeface.text(10, .semibold)).foregroundStyle(Palette.ink)
      case .concern:
        Circle().strokeBorder(Palette.faint, style: StrokeStyle(lineWidth: 1.5, dash: [2, 1.6]))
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
    .help(line.text)
  }
}

private struct ToolChip: View {
  let symbol: String
  let count: Int
  let label: String
  var tone: Color = Palette.ink
  var body: some View {
    HStack(spacing: 5) {
      Image(systemName: symbol).font(.system(size: 10, weight: .medium))
      Text("\(count)").font(Typeface.text(12)).monospacedDigit().foregroundStyle(tone == Palette.ink ? Palette.ink : tone)
      Text(label).font(Typeface.text(12))
    }
    .foregroundStyle(tone == Palette.ink ? Palette.fog : tone)
    .frame(height: 22)
  }
}

private struct FlowChips: View {
  let files: [FileTouch]
  var body: some View {
    // Wrap with a simple flow: macOS 14 has no built-in flow layout.
    FlowLayout(spacing: 6) {
      ForEach(files, id: \.path) { file in
        HStack(spacing: 6) {
          Image(systemName: "pencil").font(.system(size: 10, weight: .medium))
            .foregroundStyle(Palette.ink)
          Text(file.name).font(Typeface.mono(11.5)).foregroundStyle(Palette.black)
          if let add = file.additions, add > 0 {
            Text("+\(add)").font(Typeface.mono(11.5)).foregroundStyle(Palette.added)
          }
          if let del = file.deletions, del > 0 {
            Text("−\(del)").font(Typeface.mono(11.5)).foregroundStyle(Palette.red)
          }
        }
        .padding(.leading, 7).padding(.trailing, 9).frame(height: 24)
        .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.rule))
        .help(file.path)
      }
    }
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
  // A check that fails on screen flushes red once; its edge and output stay.
  @State private var flush = 0.0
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
      }
      .padding(.horizontal, 14).frame(height: 38)
      if check.state == .failed, !tail.isEmpty {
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
    .background(RoundedRectangle(cornerRadius: 10).fill(Palette.checkBackground).elevation(.card))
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
    case .running: Circle().fill(Palette.lime).overlay(Circle().strokeBorder(Palette.onLime, lineWidth: 1.2)).frame(width: 7, height: 7)
    case .passed: Image(systemName: "checkmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(Palette.checkText)
    case .failed: Image(systemName: "exclamationmark.triangle").font(.system(size: 11)).foregroundStyle(Palette.checkFailure)
    case .cancelled: Image(systemName: "pause").font(.system(size: 10)).foregroundStyle(Palette.checkMuted)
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
  let usage: TaskUsageReport?
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(assessment.summary).font(Typeface.text(13)).foregroundStyle(Palette.black)
        .textSelection(.enabled)
      if !assessment.limitations.isEmpty {
        Text("Not checked: " + assessment.limitations.joined(separator: ", "))
          .font(Typeface.text(12)).foregroundStyle(Palette.fog)
      }
      if let usage, !usage.tokens.isEmpty { UsageLine(report: usage) }
    }
    .padding(14)
    .frame(maxWidth: .infinity, alignment: .leading)
    .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Palette.rule))
  }
}

// Provider token units differ, so subtotals stay per provider and are never summed.
private struct UsageLine: View {
  let report: TaskUsageReport
  var body: some View {
    UsageTotals(report: report)
      .padding(.top, 8)
      .overlay(alignment: .top) { Rectangle().fill(Palette.rule).frame(height: 1) }
  }
}

// Token totals per provider, shared by the result card and the running task.
struct UsageTotals: View {
  let report: TaskUsageReport
  var body: some View {
    HStack(spacing: 12) {
      Text("Usage").font(Typeface.text(12, .semibold)).foregroundStyle(Palette.ink)
      ForEach(report.tokens, id: \.provider) { entry in
        HStack(spacing: 5) {
          ProviderMark(provider: entry.provider, size: 6)
          Text("Input").foregroundStyle(Palette.fog)
          Text(TaskUsageReport.count(entry.tokens.input_tokens)).font(Typeface.text(11.5)).monospacedDigit()
            .rolling(entry.tokens.input_tokens.map(Double.init))
          Text("Output").foregroundStyle(Palette.fog)
          Text(TaskUsageReport.count(entry.tokens.output_tokens)).font(Typeface.text(11.5)).monospacedDigit()
            .rolling(entry.tokens.output_tokens.map(Double.init))
          if entry.tokens.incomplete { CutTag(text: "Partly unreported") }
        }
      }
      Spacer(minLength: 0)
    }
    .font(Typeface.text(12)).foregroundStyle(Palette.black)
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
        .foregroundStyle(Palette.faint)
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

private struct ModelPill: View {
  let model: String
  let provider: String
  var account: String? = nil
  var body: some View {
    HStack(spacing: 5) {
      ProviderMark(provider: provider, size: 6)
      Text(model).font(Typeface.text(10.5)).monospacedDigit().foregroundStyle(Palette.ink)
      if let account { Text("· \(account)").font(Typeface.text(10.5)).foregroundStyle(Palette.fog) }
    }
    .padding(.horizontal, 8).frame(height: 22)
    .background(Capsule().fill(Palette.paper))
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

// A lime ring that widens and fades from a role mark while output streams.
private struct NowRing: View {
  @State private var spread = false
  var body: some View {
    Circle().strokeBorder(Palette.lime, lineWidth: 2)
      .frame(width: Geometry.node, height: Geometry.node)
      .scaleEffect(spread ? 1.6 : 1)
      .opacity(spread ? 0 : 0.9)
      .onAppear {
        withAnimation(.easeOut(duration: 1.2).repeatForever(autoreverses: false)) { spread = true }
      }
      .allowsHitTesting(false)
  }
}

private struct LiveLine: View {
  let text: String
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var pulse = false
  var body: some View {
    // The pulsing node sits on the branch spine; the text aligns with the blocks.
    Text(text).font(Typeface.text(12)).foregroundStyle(Palette.fog)
      .overlay(alignment: .leading) {
        Circle().fill(Palette.lime).overlay(Circle().strokeBorder(Palette.onLime, lineWidth: 1.2))
          .frame(width: 8, height: 8)
          .scaleEffect(pulse ? 1.3 : 1)
          .offset(x: Geometry.branchX - Geometry.branchInset - 4)
      }
    .onAppear {
      guard !reduceMotion else { return }
      withAnimation(.easeOut(duration: 0.8).repeatForever()) { pulse = true }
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

struct Chevron: View {
  let open: Bool
  var body: some View {
    Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
      .foregroundStyle(Palette.faint)
      .rotationEffect(.degrees(open ? 90 : 0))
  }
}

private struct CommandTools: View {
  let tally: ToolTally
  let inspect: (TimelineReference) -> Void
  @State private var expanded = false
  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      Button { expanded.toggle() } label: {
        HStack(spacing: 12) {
          if !tally.records.isEmpty {
            Chevron(open: expanded)
            Text("Command record").font(Typeface.text(12))
          }
          if tally.read > 0 { ToolChip(symbol: "eye", count: tally.read, label: "Read") }
          if tally.modified > 0 { ToolChip(symbol: "pencil", count: tally.modified, label: "Edited") }
          if tally.commands > 0 { ToolChip(symbol: "play", count: tally.commands, label: "Commands") }
          if tally.failed > 0 {
            ToolChip(symbol: "exclamationmark.triangle", count: tally.failed, label: "Failed", tone: Palette.red)
          }
          if tally.declined > 0 {
            ToolChip(symbol: "nosign", count: tally.declined, label: "Deny", tone: Palette.fog)
          }
        }
      }.buttonStyle(.tactile).disabled(tally.records.isEmpty)
        .accessibilityLabel("Show command record")
      if expanded {
        ForEach(tally.records) { record in
          VStack(alignment: .leading, spacing: 4) {
            Text(record.command ?? "Command: unknown").lineLimit(3)
            Text("Directory: \(record.directory ?? "unknown")").lineLimit(2)
            if let reference = record.reference {
              Button("View raw") { inspect(reference) }.buttonStyle(.tactile(.ghost))
            }
          }.font(Typeface.mono(11)).foregroundStyle(Palette.fog).textSelection(.enabled)
        }
      }
    }
  }
}
