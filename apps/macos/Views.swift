import AppKit
import Combine
import SwiftUI

struct WorkspaceView: View {
  @ObservedObject var model: AppModel
  @State private var newTask = false
  @State private var crewOpen = false
  @State private var showingTrash = false
  @State private var settingsOpen = false
  // Owned by the app so quitting can ask over this window too.
  @ObservedObject var modal: ModalCenter
  // ⌘N and ⌘K come from the menu bar, so they work on every screen and with
  // the sidebar hidden.
  var commands = WorkspaceCommands()
  // The changes pane opens by itself once a task has changed files; a user's
  // own toggle for a task wins.
  @State private var paneChoice: [Int64: Bool] = [:]
  @State private var paneTab: PaneTab = .changes
  @AppStorage("paneWidth") private var paneWidth = Double(ReviewPane.defaultWidth)
  // First run is shown while no provider was connected and the user has not
  // started yet; existing setups skip it.
  @AppStorage("onboarded") private var onboarded = false
  @AppStorage("sidebarHidden") private var sidebarHidden = false
  @State private var width: CGFloat = 1280
  @State private var searchRequested = false
  @State private var fullScreen = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var onboarding = false
  @Namespace private var flights

  var body: some View {
    Group {
      if onboarding {
        OnboardingScreen(model: model) {
          onboarded = true
          onboarding = false
        }
        .onPaper().padding(Elevation.margin)
      } else {
        workspace
      }
    }
    .background(Palette.paper)
    .ignoresSafeArea(.container, edges: .top)
    .onAppear(perform: decideOnboarding)
    .onChange(of: model.home?.clients.isEmpty) { _, _ in decideOnboarding() }
    .onReceive(model.$selected) { value in
      if value != nil {
        newTask = false
        crewOpen = false
        showingTrash = false
        settingsOpen = false
      }
    }
    .onChange(of: displayedTask, initial: true) { _, value in model.displayedTask = value }
    .onDisappear { model.displayedTask = nil }
    .onChange(of: model.showDetail) { _, shown in
      guard shown else { return }
      modal.present(onDismiss: { model.showDetail = false }) {
        DetailCard(
          title: model.detailTitle, text: model.detail, changes: model.detailChanges, close: modal.dismiss)
      }
    }
    .modalHost(modal)
    .onReceive(commands.newTask) {
      if model.opened && !model.closing && !onboarding { startNewTask() }
    }
    .onReceive(commands.search) { if !onboarding { searchTasks() } }
    .onReceive(commands.openSettings) { if !onboarding { openSettings() } }
    .onReceive(NotificationCenter.default.publisher(for: NSWindow.didEnterFullScreenNotification)) { _ in
      fullScreen = true
    }
    .onReceive(NotificationCenter.default.publisher(for: NSWindow.didExitFullScreenNotification)) { _ in
      fullScreen = false
    }
    .onReceive(commands.toggleSidebar) { if !onboarding { toggleSidebar() } }
    .onReceive(commands.togglePane) {
      guard !onboarding, !newTask, !crewOpen, !showingTrash, !settingsOpen, let id = model.selected else { return }
      withAnimation(Motion.ease) { paneBinding(id).wrappedValue.toggle() }
    }
  }

  private var displayedTask: Int64? {
    onboarding || newTask || crewOpen || showingTrash || settingsOpen ? nil : model.selected
  }

  private func decideOnboarding() {
    guard !onboarded, let home = model.home else { return }
    if home.clients.isEmpty {
      onboarding = true
    } else if !onboarding {
      onboarded = true
    }
  }

  // Below this width the sidebar, a 440pt column and the changes pane no longer
  // fit together; an open pane folds the sidebar to its rail until the user asks.
  private static let column: CGFloat = 440
  private static let roomy: CGFloat = 256 + column + ReviewPane.defaultWidth + 2 * Elevation.margin
  private var sidebarShown: Bool {
    guard !sidebarHidden else { return false }
    guard width < Self.roomy, let id = model.selected, !newTask, !crewOpen, !showingTrash, !settingsOpen else {
      return true
    }
    return !paneBinding(id).wrappedValue
  }
  private func toggleSidebar() {
    withAnimation(reduceMotion ? nil : Motion.ease) {
      if sidebarShown {
        sidebarHidden = true
      } else {
        sidebarHidden = false
        // Showing it in a narrow window makes room by closing the pane.
        if width < Self.roomy, let id = model.selected { paneChoice[id] = false }
      }
    }
  }
  // Search lives in the full sidebar; asking from the rail or ⌘K opens it.
  private func searchTasks() {
    if !sidebarShown { toggleSidebar() }
    searchRequested = true
  }

  private var workspace: some View {
    GeometryReader { proxy in
      HStack(spacing: 0) {
        sidebar
        screen.padding(EdgeInsets(top: Elevation.margin, leading: 0, bottom: Elevation.margin, trailing: Elevation.margin))
      }
      // The paper above the sheets still moves the window.
      .overlay(alignment: .top) { TitlebarBackground().frame(height: Elevation.margin) }
      .environment(\.flights, flights)
      // Measure the window's offered width, before pane minimums affect layout.
      .onAppear { width = proxy.size.width }
      .onChange(of: proxy.size.width) { _, value in width = value }
    }
  }
  // The button and ⌘N share this path: always a fresh draft.
  private func startNewTask() {
    model.startNewDraft()
    newTask = true
    crewOpen = false
    showingTrash = false
    settingsOpen = false
  }
  private func openSettings() {
    settingsOpen = true
    newTask = false
    crewOpen = false
    showingTrash = false
  }
  private var sidebar: some View {
    Sidebar(
      model: model, crewOpen: crewOpen && !newTask, trashOpen: showingTrash && !newTask,
      settingsOpen: settingsOpen && !newTask,
      searchRequested: $searchRequested, newTask: startNewTask,
      openCrew: {
        crewOpen = true
        newTask = false
        showingTrash = false
        settingsOpen = false
      },
      openTrash: {
        showingTrash = true
        newTask = false
        crewOpen = false
        settingsOpen = false
      }, openSettings: openSettings,
      opened: {
        newTask = false
        crewOpen = false
        showingTrash = false
        settingsOpen = false
      }, compact: !sidebarShown, toggle: toggleSidebar,
      newTaskIn: { project in
        startNewTask()
        model.selectProject(project)
      },
      newChat: {
        startNewTask()
        model.selectNoFolder()
      }, fullScreen: fullScreen, search: searchTasks)
  }

  @ViewBuilder private var screen: some View {
    if settingsOpen && !newTask {
      SettingsScreen(model: model).onPaper()
    } else if showingTrash && !newTask {
      TrashScreen(model: model).onPaper()
    } else if crewOpen && !newTask {
      CrewScreen(model: model).onPaper()
    } else if newTask || model.selected == nil {
      NewTaskScreen(model: model, connect: openSettings) { newTask = false }.onPaper()
    } else if let id = model.selected {
      HStack(spacing: 0) {
        VStack(spacing: 0) {
          TaskHeader(
            model: model, paneOpen: paneBinding(id), title: title(id), project: project(id)
          ) {
            guard let task = model.taskRows.first(where: { $0.id == id }) else { return }
            modal.confirm(
              title: "Move the task to Trash?",
              message: model.isChat(id)
                ? "A running chat stops. It can be restored for 30 days."
                : "A running task stops. History and Sitta's worktrees can be restored for 30 days; your project folder stays as it is.",
              action: "Move to Trash"
            ) { model.trashTask(task.id) }
          }
          TrunkView(
            items: model.trunk, inspect: model.inspect, usage: model.report,
            account: { attempt in model.taskAccountLabel(attempt: attempt) },
            effort: { role, name in model.taskEffort(role: role, model: name) }, column: column(id))
            .id(id)
          VStack(alignment: .leading, spacing: 10) {
            if let error = model.error { ErrorLine(text: error) { model.error = nil } }
            if let notice = model.startNotices[id] {
              ErrorLine(text: notice, tone: Palette.fog) { model.startNotices[id] = nil }
            }
            ResponseCard(model: model)
            Composer(model: model)
          }
          .frame(maxWidth: column(id))
          .padding(EdgeInsets(top: 8, leading: 24, bottom: 14, trailing: 24))
        }
        .frame(minWidth: Self.column, maxWidth: .infinity)
        .onPaper(clip: false)
        if paneBinding(id).wrappedValue {
          TaskPane(model: model, tab: $paneTab, width: $paneWidth) {
            withAnimation(Motion.ease) { paneBinding(id).wrappedValue = false }
          }
          .transition(.move(edge: .trailing))
        }
      }
    }
  }

  // The centre's width decides the column: the window less the sidebar, pane and margins.
  private func column(_ id: Int64) -> CGFloat {
    let side = sidebarShown ? 256 : Sidebar.railWidth
    let pane: CGFloat = paneBinding(id).wrappedValue ? ReviewPane.clamp(paneWidth) + Elevation.margin : 0
    return TrunkView.column(for: width - side - pane - Elevation.margin - 48)
  }
  private func project(_ id: Int64) -> String {
    if model.isChat(id) { return "" }
    let path = model.taskRows.first { $0.id == id }?.project ?? ""
    return model.projectName(path)
  }
  private func title(_ id: Int64) -> String {
    let request = model.taskRows.first { $0.id == id }?.request ?? ""
    return request.split(separator: "\n").first.map(String.init) ?? request
  }
  private func paneBinding(_ id: Int64) -> Binding<Bool> {
    Binding(
      // In a narrow window the pane waits for the user, so opening a task
      // does not take the sidebar away.
      get: { paneChoice[id] ?? (!(model.changes?.files.isEmpty ?? true) && width >= Self.roomy) },
      set: { paneChoice[id] = $0 })
  }
}

private struct ErrorLine: View {
  let text: String
  var tone = Palette.red
  let close: () -> Void
  var body: some View {
    HStack(alignment: .top, spacing: 8) {
      Image(systemName: "exclamationmark.triangle").font(.system(size: 12))
      Text(text).font(Typeface.text(12.5)).textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
      Button(action: close) { Image(systemName: "xmark").font(.system(size: 10, weight: .semibold)) }
        .buttonStyle(.tactile(.ghost)).help("Close")
    }
    .foregroundStyle(tone)
  }
}

// Who works on the task with which model, where, and what it has used so far.
struct TaskInfo: View {
  @ObservedObject var model: AppModel
  var body: some View {
    VStack(alignment: .leading, spacing: 20) {
      if let crew = model.taskCrew {
        section(crew.name ?? "Custom crew") {
          ForEach(Array(crew.members.enumerated()), id: \.offset) { _, member in
            HStack(spacing: 8) {
              RoleMark(symbol: member.symbol, size: 13, color: member.lead ? Palette.black : Palette.ink)
              Text(member.name).font(Typeface.text(12.5, member.lead ? .semibold : .regular))
                .foregroundStyle(Palette.black).lineLimit(1)
              Spacer(minLength: 6)
              if let identity = member.model {
                ProviderMark(provider: identity.provider, size: 6)
                Text(identity.model).font(Typeface.text(11)).monospacedDigit().foregroundStyle(Palette.ink).lineLimit(1)
                if let account = model.taskAccountLabel(identity) {
                  Text("· \(account)").font(Typeface.text(11)).foregroundStyle(Palette.fog).lineLimit(1)
                }
              }
              if let effort = member.effort, case .level(let level) = effort {
                Text(level).font(Typeface.text(11)).monospacedDigit().foregroundStyle(Palette.fog)
              }
            }
            .frame(height: 24)
          }
        }
      }
      if let workspace = model.workspace, !model.isChat(model.selected) {
        section("Location") {
          HStack(spacing: 8) {
            Image(systemName: workspace.mode == .gitWorktree ? "arrow.triangle.branch" : "folder")
              .font(.system(size: 11)).foregroundStyle(Palette.fog)
            Text(workspace.mode == .gitWorktree ? (workspace.branch ?? workspace.path) : "Project folder")
              .font(Typeface.mono(11.5)).foregroundStyle(Palette.black).lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 6)
            if workspace.mode == .gitWorktree, let base = workspace.base_branch {
              Text("→ \(base)").font(Typeface.mono(11)).foregroundStyle(Palette.fog)
            }
          }
          .tip(workspace.path)
        }
      }
      if let report = model.report, !report.tokens.isEmpty {
        section("Usage") {
          TaskUsageView(report: report, account: { model.taskAccountLabel($0) }) { model.roleLabel($0).name }
        }
      }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
  }
  private func section<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(title).font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.fog)
      content()
    }
  }
}

// Usage of the task so far; the detail opens below it.
private struct TaskUsageView: View {
  let report: TaskUsageReport
  let account: (ModelIdentity) -> String?
  let roleName: (String) -> String
  @State private var expanded = false
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      Button {
        withAnimation(Motion.ease) { expanded.toggle() }
      } label: {
        HStack(spacing: 8) {
          Chevron(open: expanded)
          UsageTotals(report: report)
        }
        .contentShape(Rectangle())
      }
      .buttonStyle(.tactile)
      if expanded {
        VStack(alignment: .leading, spacing: 12) {
          Text("External service charges are not included.").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
          ForEach(report.rows) { row in UsageRow(row: row, account: account(row.id.assigned), roleName: roleName) }
        }
        .padding(.leading, 20).textSelection(.enabled)
      }
    }
    .padding(.horizontal, 12).padding(.vertical, 9)
    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Palette.rule))
  }
}

private struct UsageRow: View {
  let row: TaskUsageReport.Row
  let account: String?
  let roleName: (String) -> String
  var body: some View {
    VStack(alignment: .leading, spacing: 3) {
      HStack(spacing: 8) {
        ProviderMark(provider: row.id.assigned.provider, size: 6)
        Text(row.roleLabel == row.id.role ? roleName(row.id.role) : row.roleLabel)
          .font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
        Text(row.modelLabel).font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.ink)
        if let account { Text("· \(account)").font(Typeface.text(11.5)).foregroundStyle(Palette.fog) }
        if row.incomplete { CutTag(text: "Incomplete") }
        Spacer(minLength: 8)
        pair("Calls", row.callsLabel)
        pair("Input", TaskUsageReport.count(row.input))
        pair("Output", TaskUsageReport.count(row.output))
      }
      Group {
        if let reported = row.id.reportedModel, reported != row.id.assigned.model {
          Text("Assigned \(row.id.assigned.model)")
        }
        Text("\(ProviderName.text(row.id.assigned.provider)) \(row.id.assigned.product), \(row.id.billing.label), effort \(row.effortLabel)")
        Text("Requested speed \(row.id.speed?.label ?? "not reported")")
        if row.speedObservations.isEmpty { Text("Applied speed can't be confirmed") }
        ForEach(Array(row.speedObservations.enumerated()), id: \.offset) { _, observation in
          Text("Applied speed \(observation.applied?.label ?? "unconfirmed")" + (observation.reason.map { ", \($0)" } ?? ""))
          if let cost = observation.estimated_cost {
            Text("Claude usage credits, confirmed Fast cost \(cost.label)")
          } else if observation.billing == "claude_usage_credits" {
            Text("Claude usage credits, no cost estimate")
          }
        }
        if row.meters.isEmpty { Text("Tokens and cost not reported") }
        ForEach(Array(row.meters.enumerated()), id: \.offset) { _, meter in
          Text("Cache read \(TaskUsageReport.count(meter.cached_input_tokens)), cache write \(TaskUsageReport.count(meter.cache_creation_input_tokens)), reasoning \(TaskUsageReport.count(meter.reasoning_output_tokens))")
          Text("Cost \(meter.cost?.label ?? "not reported")" + (meter.is_final ? "" : ", incomplete"))
        }
      }
      .font(Typeface.text(11.5)).foregroundStyle(Palette.fog).padding(.leading, 14)
    }
  }
  private func pair(_ label: String, _ value: String) -> some View {
    HStack(spacing: 4) {
      Text(label).font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      Text(value).font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.black)
    }
  }
}

// Menu bar commands for the workspace window.
@MainActor final class WorkspaceCommands {
  let newTask = PassthroughSubject<Void, Never>()
  let search = PassthroughSubject<Void, Never>()
  let toggleSidebar = PassthroughSubject<Void, Never>()
  let togglePane = PassthroughSubject<Void, Never>()
  let openSettings = PassthroughSubject<Void, Never>()
}
