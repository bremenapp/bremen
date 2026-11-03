import AppKit
import SwiftUI

// Task window frame: the sidebar on the paper, then the center and the panel as sheets.

// MARK: Sidebar

struct Sidebar: View {
  let model: AppModel
  @Environment(ModalCenter.self) private var modal
  var settingsOpen = false
  var teamsOpen = false
  var newTaskOpen = false
  let newTask: () -> Void
  let openSettings: () -> Void
  let openTeams: () -> Void
  var opened: () -> Void = {}
  var newTaskIn: (String) -> Void = { _ in }
  var newChat: () -> Void = {}
  @AppStorage("seenActivity") private var seenData = Data()
  @AppStorage("foldedGroups") private var foldedData = Data()
  @State private var usageOpen = false

  // Product decision: a fixed 232pt sidebar with 10pt sides; no collapse or search.
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack {
        Spacer()
        Button(action: openSettings) {
          Image(systemName: "gearshape").font(.system(size: 13)).frame(width: 28, height: 28)
            .foregroundStyle(settingsOpen ? Palette.ink : Palette.quiet)
            .background { if settingsOpen { RoundedRectangle(cornerRadius: 7).fill(Palette.selection) } }
            .contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.ghost, radius: 7)).tip("Settings, ⌘,").accessibilityLabel("Settings")
      }
      .frame(height: Toolbar.lights).background(TitlebarBackground()).padding(.bottom, 2)
      NavRow(glyph: .plus, title: "New task", key: "⌘N", selected: newTaskOpen, action: newTask).disabled(!model.opened || model.closing)
      NavRow(glyph: .people, title: "Teams", selected: teamsOpen, action: openTeams)
      ScrollView {
        LazyVStack(alignment: .leading, spacing: 0) {
          ForEach(projects, id: \.self) { project in
            group(model.internalProjectName(project), id: project, new: "New task in " + model.internalProjectName(project),
              add: { newTaskIn(project) }, rows: model.taskRows.filter { !model.isChat($0.id) && $0.project == project })
          }
          group("Chats", id: "chats", new: "New chat", add: newChat, rows: model.taskRows.filter { model.isChat($0.id) })
          if model.home?.next_before != nil || model.older.more {
            Button("Show older tasks") { model.loadOlderTasks() }
              .buttonStyle(.tactile(.ghost)).font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(10)
          }
        }
        .padding(.bottom, 12)
      }
      .scrollIndicators(.never)
      if !model.activeUsage.isEmpty {
        Rectangle().fill(Palette.rule).frame(height: 1)
        Button { usageOpen.toggle() } label: { UsageMeters(model: model).contentShape(Rectangle()) }
          .buttonStyle(.tactile(.row, radius: 8))
          .popover(isPresented: $usageOpen, arrowEdge: .trailing) { UsagePopover(model: model) }
      }
    }
    .padding(.horizontal, 10).frame(width: 232).background(Palette.paper)
  }
  private var projects: [String] {
    var result: [String] = []
    for row in model.taskRows where !model.isChat(row.id) && !result.contains(row.project) { result.append(row.project) }
    return result
  }
  private var folded: Set<String> { (try? JSONDecoder().decode(Set<String>.self, from: foldedData)) ?? [] }
  @ViewBuilder private func group(_ name: String, id: String, new: String, add: @escaping () -> Void, rows: [TaskRow]) -> some View {
    let closed = folded.contains(id)
    GroupHeader(name: name, folded: closed, newLabel: new, new: add) {
      var next = folded
      if closed { next.remove(id) } else { next.insert(id) }
      foldedData = (try? JSONEncoder().encode(next)) ?? Data()
    }
    if !closed { ForEach(rows) { row($0) } }
  }
  private func row(_ task: TaskRow) -> some View {
    TaskRowView(task: task, selected: model.selected == task.id, unread: unread(task)) {
      var seen = (try? JSONDecoder().decode([String: Int64].self, from: seenData)) ?? [:]
      seen[String(task.id)] = task.last_activity_ms ?? 0
      seenData = (try? JSONEncoder().encode(seen)) ?? Data()
      opened()
      model.openTask(task.id, prepare: !task.prepared)
    } moveToTrash: {
      modal.confirmTrash(task.id, model: model)
    } rename: { model.renameTask(task.id, title: $0) } archive: { model.archiveTask(task.id) }
      .disabled(model.closing || model.busy)
  }
  private func unread(_ task: TaskRow) -> Bool {
    guard model.selected != task.id, task.status?.kind == .done else { return false }
    let seen = (try? JSONDecoder().decode([String: Int64].self, from: seenData)) ?? [:]
    return (task.last_activity_ms ?? 0) > (seen[String(task.id)] ?? 0)
  }
}

private struct NavRow: View {
  let glyph: Glyph.Kind
  let title: String
  var key: String? = nil
  var selected = false
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      HStack(spacing: 9) {
        Glyph(kind: glyph).foregroundStyle(Palette.quiet)
        Text(title).font(Typeface.text(13, selected ? .medium : .regular)).foregroundStyle(Palette.ink)
        Spacer()
        if let key { Text(key).font(Typeface.text(11.5)).foregroundStyle(Palette.fog) }
      }
      .padding(.horizontal, 10).frame(height: 30)
      .background { if selected { RoundedRectangle(cornerRadius: 7).fill(Palette.selection) } }
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 7))
    .accessibilityAddTraits(selected ? .isSelected : [])
  }
}

// A project or Chats: fold its rows, or start another one in it.
private struct GroupHeader: View {
  let name: String
  let folded: Bool
  let newLabel: String
  let new: () -> Void
  let fold: () -> Void
  @State private var hovering = false
  var body: some View {
    HStack(spacing: 5) {
      Button(action: fold) {
        HStack(spacing: 5) {
          Image(systemName: "chevron.down").font(.system(size: 8, weight: .bold)).foregroundStyle(Palette.fog)
            .rotationEffect(.degrees(folded ? -90 : 0))
          Text(name).font(Typeface.text(12, .medium)).foregroundStyle(Palette.quiet).lineLimit(1)
          Spacer(minLength: 0)
        }
        .frame(height: 22).contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .accessibilityLabel("\(name), " + (folded ? "collapsed" : "expanded"))
      Button(action: new) {
        Image(systemName: "plus").font(.system(size: 11, weight: .medium)).frame(width: 22, height: 22)
      }
      .buttonStyle(.tactile(.ghost, radius: 6)).foregroundStyle(Palette.fog).tip(newLabel).accessibilityLabel(newLabel)
      .opacity(hovering ? 1 : 0).allowsHitTesting(hovering)
    }
    .padding(.leading, 10).padding(.trailing, 4).padding(.top, 12).padding(.bottom, 3)
    .onHover { hovering = $0 }
  }
}

// One line: the task's name and its one mark. Bold means an unread finish.
struct TaskRowView: View {
  let task: TaskRow
  let selected: Bool
  let unread: Bool
  let open: () -> Void
  // The row's actions, in one system menu on right-click or the end of the row.
  var moveToTrash: (() -> Void)? = nil
  var rename: ((String) -> Void)? = nil
  var archive: (() -> Void)? = nil
  @State private var hovering = false
  @State private var renaming = false
  @State private var name = ""
  var body: some View {
    Button(action: open) {
      HStack(spacing: 8) {
        StatusIcon(status: task.status).frame(width: 12, height: 12)
        // A request line stands in, faded, until Lead names the task.
        Text(Self.title(task)).font(Typeface.text(13, unread ? .semibold : selected ? .medium : .regular))
          .foregroundStyle(task.title == nil ? Palette.fog : Palette.ink)
          .lineLimit(1).truncationMode(.tail)
        Spacer(minLength: 0)
        // Room for the menu, which sits outside the row's button.
        if menuShown { Color.clear.frame(width: 18, height: 18) }
      }
      .padding(.leading, 8).padding(.trailing, 10).frame(height: 30)
      .background { if selected { RoundedRectangle(cornerRadius: 7).fill(Palette.selection) } }
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 7))
    .accessibilityLabel("\(Self.title(task)), \(StatusIcon.label(task.status))\(unread ? ", unread" : "")")
    .overlay(alignment: .trailing) {
      if moveToTrash != nil {
        Menu { menu } label: {
          Image(systemName: "ellipsis").font(.system(size: 11)).frame(width: 22, height: 22)
        }
        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        .foregroundStyle(Palette.fog).padding(.trailing, 6)
        .opacity(menuShown ? 1 : 0).allowsHitTesting(menuShown)
        .accessibilityLabel("\(Self.title(task)) menu")
      }
    }
    .contextMenu { menu }
    .onHover { hovering = $0 }
    .alert("Rename task", isPresented: $renaming) {
      TextField("Name", text: $name)
      Button("Cancel", role: .cancel) {}
      Button("Save") { rename?(name) }
    }
  }
  @ViewBuilder private var menu: some View {
    if rename != nil { Button("Rename") { name = task.name; renaming = true } }
    if let archive { Button("Archive", action: archive) }
    if let moveToTrash { Button("Move to Trash", role: .destructive, action: moveToTrash) }
  }
  private var menuShown: Bool { hovering && moveToTrash != nil }

  static func title(_ task: TaskRow) -> String { task.name }
}

// GitHub's pull request marks, so a number reads as a pull request and its state
// shows by shape as well as color: open, merged (a branch joining) and closed (a cross).
struct PullRequestGlyph: View {
  let state: TaskPullRequest.State?
  var size: CGFloat = 11
  var body: some View {
    Outline(state: state).stroke(style: StrokeStyle(lineWidth: 1.1, lineCap: .round, lineJoin: .round))
      .foregroundStyle(tone).frame(width: size, height: size)
  }
  // GitHub's colors, except closed: red means a problem in Bremen, and a closed pull
  // request is not one.
  private var tone: Color {
    switch state {
    case .open: Palette.added
    case .merged: Palette.merged
    case .closed, nil: Palette.fog
    }
  }
  private struct Outline: Shape {
    let state: TaskPullRequest.State?
    func path(in rect: CGRect) -> Path {
      let u = rect.width / 11
      func pt(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: rect.minX + x * u, y: rect.minY + y * u) }
      var p = Path()
      func ring(_ x: CGFloat, _ y: CGFloat) {
        p.addEllipse(in: CGRect(x: rect.minX + (x - 1.5) * u, y: rect.minY + (y - 1.5) * u, width: 3 * u, height: 3 * u))
      }
      switch state {
      case .merged:
        ring(2.8, 2.3)
        ring(2.8, 8.7)
        ring(8.2, 6.2)
        p.move(to: pt(2.8, 3.8))
        p.addLine(to: pt(2.8, 7.2))
        p.move(to: pt(2.8, 3.8))
        p.addQuadCurve(to: pt(6.7, 6.2), control: pt(2.8, 6.2))
      case .closed:
        ring(2.8, 2.3)
        ring(2.8, 8.7)
        ring(8.2, 8.7)
        p.move(to: pt(2.8, 3.8))
        p.addLine(to: pt(2.8, 7.2))
        p.move(to: pt(6.8, 1.4))
        p.addLine(to: pt(9.6, 4.2))
        p.move(to: pt(9.6, 1.4))
        p.addLine(to: pt(6.8, 4.2))
      case .open, nil:
        ring(2.8, 2.3)
        ring(2.8, 8.7)
        ring(8.2, 8.7)
        p.move(to: pt(2.8, 3.8))
        p.addLine(to: pt(2.8, 7.2))
        p.move(to: pt(8.2, 7.2))
        p.addLine(to: pt(8.2, 4.4))
        p.addQuadCurve(to: pt(6.2, 2.3), control: pt(8.2, 2.3))
        p.addLine(to: pt(5.2, 2.3))
        p.move(to: pt(6.4, 1.1))
        p.addLine(to: pt(5.2, 2.3))
        p.addLine(to: pt(6.4, 3.5))
      }
      return p
    }
  }
}

// One icon per task, grouped by what the user has to do.
struct StatusIcon: View {
  let status: TaskStatus?
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  // A state change swaps the light with a short spring; the first render and
  // unchanged polls do not animate.
  var body: some View {
    ZStack {
      glyph.id(key).transition(.mark)
    }
    .animation(reduceMotion ? nil : Motion.spring, value: key)
  }
  private var key: String { Self.key(status) }
  static func key(_ status: TaskStatus?) -> String {
    "\(String(describing: status?.kind))|\(String(describing: status?.reason))"
  }
  // Three states: an arc while work moves, one dot when the task needs the user,
  // whether a question, an approval, a failure or a stop, and nothing otherwise.
  @ViewBuilder private var glyph: some View {
    switch status?.kind {
    case .running, .stopping: Spinner(size: 10.5, color: Palette.quiet)
    case .responseNeeded, .stopped, .waiting: TurnDot()
    default: Color.clear.frame(width: 7, height: 7)
    }
  }
  static func label(_ status: TaskStatus?) -> String {
    switch (status?.kind, status?.reason) {
    case (.running, _): "Running"
    case (.stopping, _): "Stopping"
    case (.responseNeeded, .question): "Question"
    case (.responseNeeded, .limit): "Limit choice"
    case (.responseNeeded, .workspaceChanged): "Files changed"
    case (.responseNeeded, .queued): "Ready to run"
    case (.responseNeeded, .stopConfirmation), (.responseNeeded, .recovery): "Stop check"
    case (.responseNeeded, _): "Needs response"
    case (.waiting, _): "Waiting for reset"
    case (.stopped, .error): "Error"
    case (.stopped, _): "Stopped"
    case (.done, .pullRequestOpen): "Done, PR open"
    case (.done, _): "Done"
    default: "Unknown status"
    }
  }
}

// MARK: Usage

enum UsageWindowLabel {
  // Short labels everywhere: 5h, 7d, and the model for a model's own window (Fable 7d).
  static func text(_ window: ProviderUsage.Window) -> String {
    let span = text(minutes: window.duration_minutes, fallback: window.window)
    return window.scope.map { "\($0) \(span)" } ?? span
  }
  static func text(minutes: Int64?, fallback: String) -> String {
    // Claude reports its usage credits as a window without a duration.
    guard let minutes, minutes > 0 else { return fallback == "extra_usage" ? "Credits" : fallback }
    return minutes % 1440 == 0 ? "\(minutes / 1440)d" : "\(max(1, minutes / 60))h"
  }
}

extension ProviderUsage {
  var key: String { provider + "/" + account }
}

// Formatters are built once; rows and cards call these on every redraw.
enum Stamp {
  private static let today = formatter("HH:mm")
  private static let week = formatter("E HH:mm")
  static let day = formatter("MMM d")

  static func time(_ ms: Int64) -> String {
    let date = Date(timeIntervalSince1970: Double(ms) / 1000)
    return (Calendar.current.isDateInToday(date) ? today : week).string(from: date)
  }
  private static func formatter(_ format: String) -> DateFormatter {
    let formatter = DateFormatter()
    formatter.locale = Locale(identifier: "en_US")
    formatter.dateFormat = format
    return formatter
  }
}

extension AppModel {
  // The name a project goes by: the user's, else its folder's.
  func projectName(_ path: String) -> String {
    home?.project_preferences[path]?.display_name ?? (path as NSString).lastPathComponent
  }
  // The saved ceiling for a provider window, from the policy snapshot.
  // A window's saved cap; ceilings are kept per account, and older ones carry none.
  func cap(provider: String, account: String? = nil, window: String) -> Double? {
    home?.policy.windows.first {
      $0.provider == provider && $0.window == window
        && (account == nil || $0.account == nil || $0.account == account)
    }?.percent
  }
  // Connected accounts of a usage provider (openai, anthropic, google).
  func accounts(of provider: String) -> [ClientConfiguration] {
    (home?.clients ?? []).filter { ProviderDirectory.usage($0.provider) == provider && $0.account != nil }
  }
  // The name a user gave an account; the CLI's own login has none.
  func accountLabel(provider: String, account: String) -> String {
    home?.clients.first { ProviderDirectory.usage($0.provider) == provider && $0.account == account }?.label
      ?? "Default"
  }
  // With one account, a provider's name is enough; with more, the account name says which.
  func usageName(_ usage: ProviderUsage) -> String {
    accounts(of: usage.provider).count > 1
      ? accountLabel(provider: usage.provider, account: usage.account) : ProviderDirectory.name(usage.provider)
  }
}

struct AccountWindow {
  let window: String
  let label: String
  let used: Double?
  // The saved cap; a model's own window has none.
  let cap: Double?
}

extension AppModel {
  // Known spans come first; a reported cap remains visible without a duration.
  // Uncapped, duration-free meters such as usage credits stay in the popover.
  func sharedWindows(_ usage: ProviderUsage) -> [ProviderUsage.Window] {
    usage.windows.filter {
      $0.scope == nil && (($0.duration_minutes ?? 0) > 0
        || cap(provider: usage.provider, account: usage.account, window: $0.window) != nil)
    }
    .sorted { ($0.duration_minutes ?? Int64.max) < ($1.duration_minutes ?? Int64.max) }
  }
  // Every window of one account, for every screen that lists them: the shared
  // windows shortest first, then a model's own (Fable 7d), then any saved cap
  // whose window has no reading yet.
  func accountWindows(provider: String, account: String) -> [AccountWindow] {
    let usage = activeUsage.first { $0.provider == provider && $0.account == account }
    let caps = (home?.policy.windows ?? []).filter {
      $0.provider == provider && ($0.account == nil || $0.account == account)
    }
    let read = usage.map { sharedWindows($0) + $0.windows.filter { $0.scope != nil && $0.used_percent != nil } } ?? []
    return read.map { window in
      AccountWindow(
        window: window.window, label: UsageWindowLabel.text(window), used: window.used_percent,
        cap: caps.first { $0.window == window.window }?.percent)
    }
      + caps.filter { cap in !read.contains { $0.window == cap.window } }.map { cap in
        AccountWindow(
          window: cap.window, label: UsageWindowLabel.text(minutes: cap.duration_minutes, fallback: cap.window),
          used: nil, cap: cap.percent)
      }
  }
  // At its saved cap, or used up.
  func over(_ usage: ProviderUsage, _ window: ProviderUsage.Window) -> Bool {
    guard let used = window.used_percent else { return false }
    return used >= min(100, cap(provider: usage.provider, account: usage.account, window: window.window) ?? 100)
  }
}

// Each provider's shared windows as strands of one gauge, 5h over 7d, and a
// model's own window, such as Fable's weekly allowance, on a line below.
private struct UsageMeters: View {
  let model: AppModel
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      Text("Usage").font(Typeface.text(12, .medium)).foregroundStyle(Palette.fog).frame(height: 18).padding(.bottom, -1)
      ForEach(model.activeUsage, id: \.key) { usage in
        let shared = model.sharedWindows(usage)
        let own = usage.windows.filter { $0.scope != nil && $0.used_percent != nil }
        VStack(alignment: .leading, spacing: 2) {
          HStack(spacing: 7) {
            ProviderMark(provider: usage.provider, size: 7)
            Text(model.usageName(usage)).font(Typeface.text(13)).foregroundStyle(Palette.ink).lineLimit(1)
            Spacer(minLength: 4)
            ForEach(shared, id: \.window) { window in figure(window, over: model.over(usage, window)) }
          }
          .frame(height: 22)
          if !shared.isEmpty { strands(usage, shared) }
          ForEach(own, id: \.window) { window in
            HStack(spacing: 7) {
              Text(window.scope ?? "").font(Typeface.text(13)).foregroundStyle(Palette.quiet).lineLimit(1)
              Spacer(minLength: 4)
              figure(window, over: model.over(usage, window))
            }
            .frame(height: 20).padding(.leading, 14).padding(.top, 3)
            strands(usage, [window])
          }
        }
        // An old read fades instead of passing for the current value.
        .opacity(UsageAge.stale(usage.observedMS) ? 0.45 : 1)
      }
    }
    .padding(EdgeInsets(top: 16, leading: 10, bottom: 20, trailing: 10))
  }
  // "5h 32%": the window in fog, the percentage in ink, red over the cap.
  private func figure(_ window: ProviderUsage.Window, over: Bool) -> some View {
    HStack(spacing: 4) {
      Text(UsageWindowLabel.text(minutes: window.duration_minutes, fallback: window.window)).foregroundStyle(Palette.fog)
      Text(window.used_percent.map { "\(Int($0.rounded()))%" } ?? "–").rolling(window.used_percent)
        .font(Typeface.text(12, .medium)).foregroundStyle(over ? Palette.red : Palette.ink)
    }
    .font(Typeface.text(12)).monospacedDigit()
  }
  private func strands(_ usage: ProviderUsage, _ windows: [ProviderUsage.Window]) -> some View {
    UsageGauge(
      strands: windows.map { window in
        UsageGauge.Strand(
          value: window.used_percent,
          cap: model.cap(provider: usage.provider, account: usage.account, window: window.window),
          over: model.over(usage, window))
      },
      tint: Palette.provider(usage.provider)
    )
  }
}

// One gauge per provider: a row of cells per window, shortest first and
// lighter. A lit cell touching the saved cap, or of a used-up window, is red; the
// gauge glows red once when a window crosses it.
struct UsageGauge: View {
  struct Strand: Equatable {
    let value: Double?
    let cap: Double?
    let over: Bool
  }
  let strands: [Strand]
  let tint: Color
  var cells = 20
  var height: CGFloat = 5
  @State private var wash = 0.0
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    VStack(spacing: 2) {
      ForEach(Array(strands.enumerated()), id: \.offset) { index, strand in
        row(strand, light: index < strands.count - 1)
          .frame(height: index < strands.count - 1 ? max(3.5, height - 1.5) : height)
      }
    }
    .shadow(color: Palette.red.opacity(0.7 * wash), radius: 5)
    .animation(reduceMotion ? nil : Motion.ease, value: strands)
    .onChange(of: strands.contains(where: \.over)) { was, now in
      guard !was, now, !reduceMotion else { return }
      wash = 1
      withAnimation(.easeOut(duration: 0.6).delay(Motion.standard)) { wash = 0 }
    }
  }

  private func row(_ strand: Strand, light: Bool) -> some View {
    GeometryReader { g in
      let gap: CGFloat = 2
      let width = (g.size.width - gap * CGFloat(cells - 1)) / CGFloat(cells)
      let lit = Double(cells) * min(1, max(0, (strand.value ?? 0) / 100))
      HStack(spacing: gap) {
        ForEach(0..<cells, id: \.self) { i in
          // A cell partly reached lights dimly.
          let amount = min(1, max(0, lit - Double(i)))
          // Include the lit cell touching the cap, even when the cap falls
          // inside the last cell (for example, 99% on a 40-cell gauge).
          let reachedCap = strand.cap.map { Double(i) + amount >= Double(cells) * ($0 / 100) } ?? true
          let red = strand.over && ((strand.value ?? 0) >= 100 || reachedCap)
          RoundedRectangle(cornerRadius: 1.5)
            .fill(amount > 0 ? (red ? Palette.red : tint.opacity(light ? 0.5 : 1)) : Palette.gauge)
            .opacity(amount > 0 ? 0.35 + 0.65 * amount : 1)
            .frame(width: width)
        }
      }
    }
  }
}

// "4d 13h", "1h 48m", "12m": how long until a window resets.
enum Countdown {
  static func text(_ ms: Int64, now: Date = Date()) -> String {
    let minutes = max(0, Int((Double(ms) / 1000 - now.timeIntervalSince1970) / 60))
    if minutes >= 1440 { return "\(minutes / 1440)d \(minutes % 1440 / 60)h" }
    if minutes >= 60 { return "\(minutes / 60)h \(minutes % 60)m" }
    return minutes > 0 ? "\(minutes)m" : "<1m"
  }
}

// Every observed window per provider, with the saved ceiling and time to reset.
private struct UsagePopover: View {
  let model: AppModel
  var body: some View {
    TimelineView(.periodic(from: .now, by: 30)) { context in
      VStack(alignment: .leading, spacing: 0) {
        ForEach(model.activeUsage, id: \.key) { usage in
          provider(usage, now: context.date)
          Divider().overlay(Palette.rule)
        }
      }
    }
    .frame(width: 340)
    .background(Palette.sheet)
  }
  private func provider(_ usage: ProviderUsage, now: Date) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 7) {
        ProviderMark(provider: usage.provider, size: 7)
        let account = Text(model.accounts(of: usage.provider).count > 1
          ? " · " + model.accountLabel(provider: usage.provider, account: usage.account) : "")
          .foregroundColor(Palette.fog).fontWeight(.regular)
        Text("\(ProviderDirectory.name(usage.provider))\(account)")
          .font(Typeface.text(12.5, .semibold))
          .foregroundStyle(Palette.ink)
        if let plan = usage.plan {
          Text(plan.capitalized).font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.ink)
            .padding(.horizontal, 5).padding(.vertical, 1)
            .background(RoundedRectangle(cornerRadius: 4).fill(Palette.soft))
        }
        Spacer()
        if let seen = usage.observedMS {
          Text(UsageAge.text(seen)).font(Typeface.text(11)).foregroundStyle(Palette.fog)
            .help(model.usageReadHelp(usage))
        }
        UsageRefreshButton(model: model, usages: [usage])
      }
      // A window without a reading, such as unused credits, says nothing here.
      ForEach(usage.windows.filter { $0.used_percent != nil }, id: \.window) { window in
        let over = model.over(usage, window)
        HStack(spacing: 10) {
          Text(UsageWindowLabel.text(window)).font(Typeface.text(11.5)).foregroundStyle(Palette.ink)
            .lineLimit(1).frame(width: 52, alignment: .leading)
          UsageGauge(
            strands: [
              .init(
                value: window.used_percent,
                cap: model.cap(provider: usage.provider, account: usage.account, window: window.window),
                over: over)
            ],
            tint: Palette.provider(usage.provider), cells: 16, height: 6)
          Text(window.used_percent.map { "\(Int($0.rounded()))%" } ?? "–")
            .font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(over ? Palette.red : Palette.ink)
            .rolling(window.used_percent).frame(width: 36, alignment: .trailing)
          Text(window.resets_ms.map { "Resets in \(Countdown.text($0, now: now))" } ?? "")
            .font(Typeface.text(11)).monospacedDigit().foregroundStyle(Palette.fog)
            .frame(width: 104, alignment: .trailing)
            .tip(window.resets_ms.map { "Resets \(Stamp.time($0))" } ?? "")
        }
        .padding(.leading, 14)
        .opacity(UsageAge.stale(window.observed_ms) ? 0.45 : 1)
      }
    }
    .padding(.horizontal, 12).padding(.vertical, 11)
  }
}

// MARK: Header

// Product decision: a screen's header is 52pt, and the traffic lights and the
// sidebar's gear share the 44pt row above the sidebar's first line.
enum Toolbar {
  static let height: CGFloat = 52
  static let lights: CGFloat = 44

  // Moves the window buttons into the middle of the row. AppKit lays them out
  // again on resize and full screen, so the window delegate calls this again.
  static func placeLights(_ window: NSWindow) {
    guard !window.styleMask.contains(.fullScreen),
      let close = window.standardWindowButton(.closeButton),
      let container = close.superview?.superview
    else { return }
    var frame = container.frame
    frame.size.height = lights
    frame.origin.y = window.frame.height - frame.size.height
    container.frame = frame
    let buttons: [NSWindow.ButtonType] = [.closeButton, .miniaturizeButton, .zoomButton]
    for (index, type) in buttons.enumerated() {
      guard let button = window.standardWindowButton(type) else { continue }
      button.setFrameOrigin(
        NSPoint(x: 15 + CGFloat(index) * 20, y: ((lights - button.frame.height) / 2).rounded()))
    }
  }
}

// Only the empty background receives these events; SwiftUI controls stay above it.
struct TitlebarBackground: NSViewRepresentable {
  func makeNSView(context: Context) -> DragView { DragView() }
  func updateNSView(_ view: DragView, context: Context) {}

  final class DragView: NSView {
    private var firstClick: TimeInterval?
    override var mouseDownCanMoveWindow: Bool { true }
    override func mouseDown(with event: NSEvent) {
      guard let window else { return }
      let doubleClick = event.clickCount == 2
        && firstClick.map { event.timestamp - $0 <= NSEvent.doubleClickInterval } == true
      firstClick = event.clickCount == 1 ? event.timestamp : nil
      if doubleClick {
        switch UserDefaults.standard.string(forKey: "AppleActionOnDoubleClick") {
        case "Minimize": window.miniaturize(nil)
        case "None": break
        default: window.performZoom(nil)
        }
      } else {
        window.performDrag(with: event)
      }
    }
  }
}

// The top row of a screen: its title and actions, in the traffic-light row.
struct ScreenBar<Content: View>: View {
  @ViewBuilder let content: Content
  var body: some View {
    HStack(spacing: 8) { content }
    .padding(.leading, 28).padding(.trailing, 14)
    .frame(maxWidth: .infinity, alignment: .leading).frame(height: Toolbar.height)
    .background(TitlebarBackground())
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
  }
}
extension ScreenBar where Content == EmptyView {
  init() { content = EmptyView() }
}

struct TaskHeader<Actions: View>: View {
  @Binding var paneOpen: Bool
  let title: String
  @ViewBuilder let actions: Actions
  @Environment(\.islandEdge) private var islandEdge
  @State private var left: CGFloat = 0
  var body: some View {
    ScreenBar {
      Text(title).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.ink).lineLimit(1).truncationMode(.tail)
        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minX } action: { left = $0 }
        .frame(maxWidth: max(0, islandEdge - left), alignment: .leading)
      Spacer(minLength: 8)
      actions
      // Open, the panel's header holds this button in the same window corner.
      if !paneOpen { PaneButton(open: false) { withAnimation(Motion.ease) { paneOpen = true } } }
    }
  }
}

// MARK: Composer and cards

// Only the message: who works on the task and where lives in the panel.
struct Composer: View {
  @Bindable var model: AppModel
  @FocusState private var focused: Bool
  var body: some View {
    VStack(spacing: 8) {
      if !model.queued.isEmpty {
        QueueTray(model: model).transition(.move(edge: .bottom).combined(with: .opacity))
      }
      field
    }
  }

  private var field: some View {
    VStack(alignment: .leading, spacing: 10) {
      AttachmentChips(items: model.attachments) { model.removeAttachment($0, newTask: false) }
      HStack(alignment: .bottom, spacing: 10) {
        ZStack(alignment: .topLeading) {
          // The Lead's suggested next message takes the placeholder's place; Tab fills it in.
          if let suggestion {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
              Text(suggestion).lineLimit(1).truncationMode(.tail)
              Spacer(minLength: 4)
              Text("Tab").font(Typeface.mono(10.5)).padding(.horizontal, 4)
                .overlay(RoundedRectangle(cornerRadius: 3).strokeBorder(Palette.rule))
            }
            .font(Typeface.text(13.5)).foregroundStyle(Palette.fog)
            .padding(.leading, EditorInset.leading).allowsHitTesting(false)
          } else if model.draft.isEmpty {
            Text(placeholder).font(Typeface.text(13.5)).foregroundStyle(Palette.fog)
              .padding(.leading, EditorInset.leading).allowsHitTesting(false)
          }
          TextEditor(text: $model.draft)
            .editorFind()
            .font(Typeface.text(13.5)).scrollContentBackground(.hidden).scrollIndicators(.never)
            .frame(minHeight: 20, maxHeight: 160).fixedSize(horizontal: false, vertical: true)
            .focused($focused)
            .acceptsAttachments(model)
            .sendsOnReturn($model.draft) { if sendable { model.sendMessage() } }
            .acceptsSuggestion(model.canAct ? suggestion : nil, into: $model.draft)
            .accessibilityLabel("Message")
            .accessibilityHint(suggestion.map { "Suggested: \($0). Press Tab to fill it in." } ?? "")
        }
        .padding(.vertical, 4)
        // One button: it sends what is typed and otherwise stops what can be stopped.
        if stoppable && !sendable {
          Button { model.action(.cancel) } label: { SendButton(stops: true, on: true) }
            .buttonStyle(.tactile(.solid, radius: 8)).keyboardShortcut(".", modifiers: .command)
            .disabled(!model.canAct).tip("Stop, ⌘.").accessibilityLabel("Stop")
        } else {
          Button(action: model.sendMessage) { SendButton(on: sendable) }
            .buttonStyle(.tactile(.solid, radius: 8)).keyboardShortcut(.return, modifiers: .command)
            .disabled(!sendable).tip("↩ to send, ⇧↩ for a new line").accessibilityLabel("Send")
        }
      }
    }
    .padding(EdgeInsets(top: 10, leading: 14 - EditorInset.leading, bottom: 10, trailing: 10))
    .inputCard()
    // Opening a task puts the cursor in the message box, not on a sidebar button.
    .defaultFocus($focused, true)
    .task(id: model.selected) {
      // Focus requests during the first layout pass are ignored; ask on the next turn.
      await Task.yield()
      focused = true
    }
  }
  private var sendable: Bool {
    model.canAct && (!model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !model.attachments.isEmpty)
  }
  private var stoppable: Bool { model.control?.can_cancel == true }
  private var suggestion: String? {
    guard model.draft.isEmpty, let text = model.control?.next_instruction, !text.isEmpty else { return nil }
    return text
  }
  private var placeholder: String {
    if model.isChat(model.selected), let name = model.chatSettings?.model.model ?? model.chatModel?.model { return "Message " + ModelIdentity.title(name) }
    return "Message Lead"
  }
}

// The square button at the end of a message box.
struct SendButton: View {
  // Otherwise it sends.
  var stops = false
  let on: Bool
  var body: some View {
    Group {
      if stops {
        RoundedRectangle(cornerRadius: 2).frame(width: 10, height: 10)
      } else {
        Image(systemName: "arrow.up").font(.system(size: 12, weight: .bold))
      }
    }
    .foregroundStyle(on ? Palette.onBrand : Palette.fog).frame(width: 28, height: 28)
    .background(RoundedRectangle(cornerRadius: 8).fill(on ? Palette.brand : Palette.soft))
  }
}


// Messages sent during work, stacked on the message box in send order. The
// Lead reads them at its next turn; then they move into the thread.
// Follow-ups waiting for the running turn. Until the core delivers one, it can
// be edited in place or dropped; the core decides when that stops being possible.
private struct QueueTray: View {
  let model: AppModel
  @State private var hovered: Int64?
  @State private var editing: Int64?
  @State private var text = ""
  @FocusState private var focused: Bool
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 6) {
        Image(systemName: "clock").font(.system(size: 10))
        Text("Queued \(model.queued.count)").font(Typeface.text(11.5, .medium)).monospacedDigit()
          .contentTransition(.numericText())
      }
      .foregroundStyle(Palette.fog)
      .accessibilityElement(children: .combine)
      ForEach(model.queued) { item in
        Group {
          if editing == item.id { field(item) } else { line(item) }
        }
        // Moves into the thread when the Lead receives it.
        .flight(UserBubble.flight(item.text))
        .transition(.move(edge: .bottom).combined(with: .opacity))
        .padding(.leading, 16)
        .overlay(alignment: .leading) {
          RoundedRectangle(cornerRadius: 1).fill(Palette.rule)
            .frame(width: 2).padding(.vertical, 2)
        }
      }
    }
    .padding(.horizontal, 14).padding(.top, 10).padding(.bottom, 18)
    .background(UnevenRoundedRectangle(topLeadingRadius: 16, topTrailingRadius: 16).fill(Palette.soft))
    .padding(.horizontal, 10).padding(.bottom, -10)
    .disabled(model.busy)
    // A message delivered while being edited leaves the queue; so does its field.
    .onChange(of: model.queued) { _, items in
      if let editing, !items.contains(where: { $0.id == editing && $0.editable }) { self.editing = nil }
    }
  }

  private func line(_ item: AppModel.QueuedMessage) -> some View {
    HStack(alignment: .top, spacing: 6) {
      Text(item.text).font(Typeface.text(13)).foregroundStyle(Palette.ink).lineLimit(2)
        .frame(maxWidth: .infinity, alignment: .leading)
      if item.editable {
        HStack(spacing: 0) {
          Button {
            text = item.text
            editing = item.id
            focused = true
            // Focus selects the whole text; an edit usually adds to it, so start at the end.
            Task {
              NSApp.sendAction(#selector(NSResponder.moveToEndOfDocument(_:)), to: nil, from: nil)
            }
          } label: {
            Image(systemName: "pencil").font(.system(size: 11)).frame(width: 22, height: 18)
          }
          .tip("Edit").accessibilityLabel("Edit queued message")
          Button { model.deleteQueued(item) } label: {
            Image(systemName: "xmark").font(.system(size: 10, weight: .medium)).frame(width: 22, height: 18)
          }
          .tip("Remove from queue").accessibilityLabel("Remove queued message")
        }
        .buttonStyle(.tactile(.ghost, radius: 6)).foregroundStyle(Palette.fog)
        .opacity(hovered == item.id ? 1 : 0)
      }
    }
    .contentShape(Rectangle())
    .onHover { inside in hovered = inside ? item.id : (hovered == item.id ? nil : hovered) }
    .accessibilityElement(children: .contain)
  }

  private func field(_ item: AppModel.QueuedMessage) -> some View {
    HStack(alignment: .center, spacing: 6) {
      TextField("Message", text: $text, axis: .vertical)
        .textFieldStyle(.plain).font(Typeface.text(13)).foregroundStyle(Palette.ink)
        .lineLimit(1...6).focused($focused)
        .onSubmit { save(item) }
        .onExitCommand { editing = nil }
        .accessibilityLabel("Queued message")
        .padding(.horizontal, 8).padding(.vertical, 5)
        .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
      Button("Cancel") { editing = nil }
        .buttonStyle(.tactile(.ghost)).font(Typeface.text(12)).foregroundStyle(Palette.fog)
      Button("Save") { save(item) }
        .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .semibold)).foregroundStyle(Palette.ink)
        .disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
    }
  }

  private func save(_ item: AppModel.QueuedMessage) {
    editing = nil
    model.editQueued(item, to: text)
  }
}

// A request that needs the user's answer before work continues: a stop
// confirmation the host could not verify, or a historical approval.
struct ResponseCard: View {
  let model: AppModel
  // True once this task's first snapshot has been drawn; a card that is already
  // there when a task opens appears without motion.
  @State private var settled = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    ZStack(alignment: .bottom) {
      card.id(cardKey).transition(.move(edge: .bottom).combined(with: .opacity))
    }
    .animation(settled && !reduceMotion ? Motion.spring : nil, value: cardKey)
    .onChange(of: model.control?.session, initial: true) { _, session in settled = session != nil }
  }

  // Whether something waits for the user, so the thread draws its turn card.
  static func shows(_ model: AppModel) -> Bool {
    guard let control = model.control else { return false }
    return control.pending != nil || (control.recovery != nil && control.running != true) || control.limit_question != nil || control.workspace_conflict != nil
  }

  private var cardKey: String {
    if let prompt = model.control?.pending { return "pending-\(prompt.id)" }
    if model.control?.recovery != nil && model.control?.running != true { return "recovery" }
    if let checkpoint = model.control?.workspace_conflict { return "workspace-\(checkpoint)" }
    if let question = model.control?.limit_question { return "limit-\(question.role)-\(question.resets_ms)" }
    return "none"
  }

  @ViewBuilder private var card: some View {
    if let prompt = model.control?.pending {
      if prompt.kind == "mcp_elicitation", let task = model.selected {
        ElicitationCard(detail: prompt.detail, respond: { model.action(.respondElicitation($0, $1)) },
          enabled: model.canAct, draft: model.elicitationDraft(task: task, prompt: prompt))
      } else if prompt.kind.contains("cleanup") {
        StopCard(
          detail: prompt.cleanupDescription, references: ApprovalPrompt.cleanupReferences(prompt.detail),
          inspect: model.inspect, confirm: { model.action(.respond(true)) },
          unknown: { model.action(.respond(false)) }, enabled: model.canAct)
      }
    } else if model.control?.recovery != nil && model.control?.running != true {
      StopCard(detail: ApprovalPrompt.cleanupDescription(model.control?.recovery_detail ?? .null),
        references: ApprovalPrompt.cleanupReferences(model.control?.recovery_detail ?? .null),
        inspect: model.inspect, confirm: { model.action(.recover) }, unknown: nil, enabled: model.canAct, confirmTitle: "Stop and check")
    } else if model.control?.workspace_conflict != nil {
      VStack(alignment: .leading, spacing: 10) {
        Text("Files changed outside this task").font(Typeface.text(15, .semibold)).foregroundStyle(Palette.ink)
        Text("Review the current files before continuing. Accepting them keeps your queued messages; Run sends them when you are ready.")
          .font(Typeface.text(13)).foregroundStyle(Palette.ink)
          .fixedSize(horizontal: false, vertical: true)
        Button("Use current files") { model.action(.reconcileWorkspace) }
          .buttonStyle(CardButton(primary: true)).disabled(!model.canAct || model.control?.running == true)
      }
    } else if let question = model.control?.limit_question {
      // Stop confirmation comes first; the limit question waits behind it.
      LimitCard(model: model, question: question)
    }
  }
}

private struct StopCard: View {
  @Environment(\.threadScroll) private var scroll
  let detail: String?
  let references: [TimelineReference]
  let inspect: (TimelineReference) -> Void
  let confirm: () -> Void
  let unknown: (() -> Void)?
  let enabled: Bool
  var confirmTitle = "It stopped"
  @State private var showDetail = true
  var body: some View {
    VStack(alignment: .leading, spacing: 9) {
      Text("Check that the previous run stopped").font(Typeface.text(15, .semibold)).foregroundStyle(Palette.ink)
        .tip("Files a run still writes could mix with the next one.")
      if detail != nil {
        Button {
          scroll?.hold()
          showDetail.toggle()
        } label: {
          Text(showDetail ? "Hide record" : "Show command record")
            .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
        }
        .buttonStyle(.tactile).font(Typeface.text(12)).foregroundStyle(Palette.fog)
        .disabled(!enabled)
      }
      if showDetail, let detail {
        // Short details take their own height; long ones scroll.
        Group {
          if detail.split(separator: "\n").count + references.count > 8 {
            ScrollView { commands(detail) }.frame(height: 140)
          } else {
            commands(detail)
          }
        }
        .padding(8)
        .background(RoundedRectangle(cornerRadius: 8).fill(Palette.paper))
      }
      HStack(spacing: 6) {
        Button(confirmTitle, action: confirm).buttonStyle(CardButton(primary: true))
        if let unknown { Button("Not sure", action: unknown).buttonStyle(CardButton(primary: false)) }
        Spacer()
      }
      .disabled(!enabled)
    }
  }
  private func commands(_ detail: String) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      Text(detail).font(Typeface.mono(11)).foregroundStyle(Palette.ink)
        .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
      ForEach(Array(references.enumerated()), id: \.offset) { index, reference in
        Button("Open command \(index + 1)") { inspect(reference) }
          .buttonStyle(.tactile(.ghost)).font(Typeface.text(12)).disabled(!enabled)
      }
    }
  }
}

struct CardButton: ButtonStyle {
  @Environment(\.isEnabled) private var enabled
  let primary: Bool
  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(Typeface.text(12.5, .semibold))
      .foregroundStyle(primary ? Palette.onBrand : Palette.ink)
      .padding(.horizontal, 14).frame(height: 30)
      .background(RoundedRectangle(cornerRadius: 8).fill(primary ? Palette.brand : Palette.sheet))
      .overlay(
        RoundedRectangle(cornerRadius: 8).strokeBorder(primary ? .clear : Palette.rule, lineWidth: 1)
      )
      .opacity(enabled ? (configuration.isPressed ? 0.75 : 1) : 0.4)
  }
}

// A unified diff with added and removed lines in their colors. One Text keeps
// selection across lines.
struct PatchText: View {
  let patch: String
  var body: some View {
    patch.split(separator: "\n", omittingEmptySubsequences: false).enumerated()
      .reduce(Text("")) { text, item in
        let line = item.element
        let tone: Color =
          line.hasPrefix("+++") || line.hasPrefix("---") ? Palette.fog
          : line.hasPrefix("+") ? Palette.added
          : line.hasPrefix("-") ? Palette.red
          : line.hasPrefix("@@") ? Palette.fog
          : Palette.ink
        return Text("\(text)\(item.offset == 0 ? "" : "\n")\(Text(String(line)).foregroundColor(tone))")
      }
      .font(Typeface.mono(10.5)).textSelection(.enabled).fixedSize()
  }
}
