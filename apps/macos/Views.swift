import AppKit
import Combine
import SwiftUI

struct WorkspaceView: View {
  @ObservedObject var model: AppModel
  @State private var newTask = false
  @State private var crewOpen = false
  @State private var showingTrash = false
  // Owned by the app so quitting can ask over this window too.
  @ObservedObject var modal: ModalCenter
  // ⌘N and ⌘K come from the menu bar, so they work on every screen and with
  // the sidebar hidden.
  var commands = WorkspaceCommands()
  // The changes pane opens by itself once a task has changed files; a user's
  // own toggle for a task wins.
  @State private var paneChoice: [Int64: Bool] = [:]
  @State private var paneTab: PaneTab = .changes
  // First run is shown while no provider was connected and the user has not
  // started yet; existing setups skip it.
  @AppStorage("onboarded") private var onboarded = false
  @AppStorage("sidebarHidden") private var sidebarHidden = false
  @State private var width: CGFloat = 1280
  @State private var searchRequested = false
  @State private var fullScreen = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var onboarding = false

  var body: some View {
    Group {
      if onboarding {
        OnboardingScreen(model: model) {
          onboarded = true
          onboarding = false
        }
      } else {
        workspace
      }
    }
    .safeAreaInset(edge: .bottom, spacing: 0) { if !onboarding { banner } }
    .background(Palette.sheet)
    .ignoresSafeArea(.container, edges: .top)
    .onAppear(perform: decideOnboarding)
    .onChange(of: model.home?.clients.isEmpty) { _, _ in decideOnboarding() }
    .onChange(of: model.selected) { _, value in
      if value != nil {
        newTask = false
        crewOpen = false
        showingTrash = false
      }
    }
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
    .onReceive(NotificationCenter.default.publisher(for: NSWindow.didEnterFullScreenNotification)) { _ in
      fullScreen = true
    }
    .onReceive(NotificationCenter.default.publisher(for: NSWindow.didExitFullScreenNotification)) { _ in
      fullScreen = false
    }
    .onReceive(commands.toggleSidebar) { if !onboarding { toggleSidebar() } }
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
  private static let roomy: CGFloat = 256 + column + 296
  private var sidebarShown: Bool {
    guard !sidebarHidden else { return false }
    guard width < Self.roomy, let id = model.selected, !newTask, !crewOpen, !showingTrash else {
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
        screen
      }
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
  }
  private var sidebar: some View {
    Sidebar(
      model: model, crewOpen: crewOpen && !newTask, trashOpen: showingTrash && !newTask,
      searchRequested: $searchRequested, newTask: startNewTask,
      openCrew: {
        crewOpen = true
        newTask = false
        showingTrash = false
      },
      openTrash: {
        showingTrash = true
        newTask = false
        crewOpen = false
      }, openLimits: { SettingsWindowController.shared.show(model, tab: .limits) },
      opened: {
        newTask = false
        crewOpen = false
        showingTrash = false
      }, compact: !sidebarShown, toggle: toggleSidebar,
      newTaskIn: { project in
        startNewTask()
        model.selectProject(project)
      }, fullScreen: fullScreen, search: searchTasks)
  }

  @ViewBuilder private var screen: some View {
    if showingTrash && !newTask {
      TrashScreen(model: model)
    } else if crewOpen && !newTask {
      CrewScreen(model: model)
    } else if newTask || model.selected == nil {
      NewTaskScreen(model: model) { newTask = false }
    } else if let id = model.selected {
      HStack(spacing: 0) {
        VStack(spacing: 0) {
          TaskHeader(
            model: model, paneOpen: paneBinding(id), paneTab: $paneTab, title: title(id), project: project(id)
          ) {
            guard let task = model.taskRows.first(where: { $0.id == id }) else { return }
            modal.confirm(
              title: "작업을 휴지통으로 이동할까요?",
              message: "실행 중인 작업은 멈춰요. 기록과 Sitta가 만든 작업 폴더는 30일 동안 복구할 수 있고, 원래 프로젝트 폴더는 그대로예요.",
              action: "휴지통으로 이동"
            ) { model.trashTask(task.id) }
          }
          TrunkView(items: model.trunk, inspect: model.inspect, usage: model.report, column: column(id))
            .id(id)
          VStack(alignment: .leading, spacing: 10) {
            if let error = model.error { ErrorLine(text: error) { model.error = nil } }
            if let notice = model.startNotices[id] {
              ErrorLine(text: notice, tone: Palette.fog) { model.startNotices[id] = nil }
            }
            if model.recommendationReadyTask == id {
              Button("역할 추천 확인") {
                model.previewRoleRecommendations(id)
                crewOpen = true
              }
            }
            ResponseCard(model: model)
            Composer(model: model)
          }
          .frame(maxWidth: column(id))
          .padding(EdgeInsets(top: 8, leading: 24, bottom: 14, trailing: 24))
        }
        .frame(minWidth: Self.column, maxWidth: .infinity)
        .background(Palette.sheet)
        if paneBinding(id).wrappedValue {
          TaskPane(model: model, tab: $paneTab)
          .transition(.move(edge: .trailing))
        }
      }
    }
  }

  @ViewBuilder private var banner: some View {
    if model.home?.clients.isEmpty == true {
      HStack {
        Text("제공사를 연결하면 작업을 시작할 수 있어요.").font(.caption)
        Spacer()
        Button("제공사 연결") { SettingsWindowController.shared.show(model) }
      }.padding(10).background(Palette.sheet)
    } else if model.cliUpdates?.rows.contains(where: { $0.offersUpdate }) == true {
      HStack {
        Text(model.cliUpdates?.rows.contains(where: \.needsAttention) == true
          ? "제공사 연결을 복구해야 합니다."
          : "제공사 업데이트가 준비됐어요.").font(.caption)
        Spacer()
        Button("업데이트 보기") { SettingsWindowController.shared.show(model) }
      }.padding(10).background(Palette.sheet)
    }
  }

  // The centre's width decides the column: the window less the sidebar and pane.
  private func column(_ id: Int64) -> CGFloat {
    let side = sidebarShown ? 256 : Sidebar.railWidth
    let pane: CGFloat = paneBinding(id).wrappedValue ? 296 : 0
    return TrunkView.column(for: width - side - pane - 48)
  }
  private func project(_ id: Int64) -> String {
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
        .buttonStyle(.tactile(.ghost)).help("닫기")
    }
    .foregroundStyle(tone)
  }
}

// The right pane: what changed, and what the task runs with.
struct TaskPane: View {
  @ObservedObject var model: AppModel
  @Binding var tab: PaneTab
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 2) {
        tabButton(.changes, "변경", count: model.changes?.files.count)
        tabButton(.task, "작업", count: nil)
        Spacer()
        if tab == .changes, model.changes?.files.isEmpty == false {
          Button("전체 diff", action: model.diff).buttonStyle(.tactile(.ghost))
            .font(Typeface.text(12, .semibold)).foregroundStyle(Palette.fog)
            .help("모든 변경을 한 번에 보기")
        }
      }
      .padding(.horizontal, 12).frame(height: Toolbar.height)
      switch tab {
      case .changes: ChangesPane(changes: model.changes)
      case .task: ScrollView { TaskInfo(model: model).padding(16) }
      }
    }
    .frame(width: 296)
    .frame(maxHeight: .infinity, alignment: .top)
    .background(Palette.sheet)
    .overlay(alignment: .leading) { Rectangle().fill(Palette.rule).frame(width: 1) }
  }
  private func tabButton(_ value: PaneTab, _ title: String, count: Int?) -> some View {
    Button {
      tab = value
    } label: {
      HStack(spacing: 5) {
        Text(title).font(Typeface.text(12.5, tab == value ? .semibold : .regular))
        if let count, count > 0 { Text("\(count)").font(Typeface.mono(11)).foregroundStyle(Palette.fog) }
      }
      .foregroundStyle(tab == value ? Palette.black : Palette.fog)
      .padding(.horizontal, 10).frame(height: 28)
      .background(RoundedRectangle(cornerRadius: 8).fill(tab == value ? Palette.selection : .clear))
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.ghost, radius: 8))
    .accessibilityAddTraits(tab == value ? .isSelected : [])
  }
}

// Who works on the task with which model, where, and what it has used so far.
private struct TaskInfo: View {
  @ObservedObject var model: AppModel
  var body: some View {
    VStack(alignment: .leading, spacing: 20) {
      if let crew = model.taskCrew {
        section(crew.name ?? "직접 고른 담당") {
          ForEach(Array(crew.members.enumerated()), id: \.offset) { _, member in
            HStack(spacing: 8) {
              RoleMark(symbol: member.symbol, size: 13, color: member.lead ? Palette.black : Palette.ink)
              Text(member.name).font(Typeface.text(12.5, member.lead ? .semibold : .regular))
                .foregroundStyle(Palette.black).lineLimit(1)
              Spacer(minLength: 6)
              if let identity = member.model {
                Circle().fill(Palette.provider(identity.provider)).frame(width: 6, height: 6)
                Text(identity.model).font(Typeface.mono(11)).foregroundStyle(Palette.ink).lineLimit(1)
              }
              if let effort = member.effort, case .level(let level) = effort {
                Text(level).font(Typeface.mono(11)).foregroundStyle(Palette.fog)
              }
            }
            .frame(height: 24)
          }
        }
      }
      if let workspace = model.workspace {
        section("작업 위치") {
          HStack(spacing: 8) {
            Image(systemName: workspace.mode == .gitWorktree ? "arrow.triangle.branch" : "folder")
              .font(.system(size: 11)).foregroundStyle(Palette.fog)
            Text(workspace.mode == .gitWorktree ? (workspace.branch ?? workspace.path) : "프로젝트 폴더")
              .font(Typeface.mono(11.5)).foregroundStyle(Palette.black).lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 6)
            if workspace.mode == .gitWorktree, let base = workspace.base_branch {
              Text("← \(base)").font(Typeface.mono(11)).foregroundStyle(Palette.fog)
            }
          }
          .tip(workspace.path)
        }
      }
      if let report = model.report, !report.tokens.isEmpty {
        section("사용량") {
          TaskUsageView(report: report) { model.roleLabel($0).name }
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
          ForEach(report.rows) { row in UsageRow(row: row, roleName: roleName) }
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
  let roleName: (String) -> String
  var body: some View {
    VStack(alignment: .leading, spacing: 3) {
      HStack(spacing: 8) {
        Circle().fill(Palette.provider(row.id.assigned.provider)).frame(width: 6, height: 6)
        Text(row.roleLabel == row.id.role ? roleName(row.id.role) : row.roleLabel)
          .font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
        Text(row.modelLabel).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink)
        if row.incomplete { CutTag(text: "미완료") }
        Spacer(minLength: 8)
        pair("호출", row.callsLabel)
        pair("입력", TaskUsageReport.count(row.input))
        pair("출력", TaskUsageReport.count(row.output))
      }
      Group {
        if let reported = row.id.reportedModel, reported != row.id.assigned.model {
          Text("배정 모델 \(row.id.assigned.model)")
        }
        Text("\(ProviderName.text(row.id.assigned.provider)) \(row.id.assigned.product), \(row.id.billing.label), effort \(row.effortLabel)")
        Text("요청한 speed \(row.id.speed?.label ?? "미보고")")
        if row.speedObservations.isEmpty { Text("실제 speed는 확인할 수 없어요") }
        ForEach(Array(row.speedObservations.enumerated()), id: \.offset) { _, observation in
          Text("적용된 speed \(observation.applied?.label ?? "확인 불가")" + (observation.reason.map { ", \($0)" } ?? ""))
          if let cost = observation.estimated_cost {
            Text("Claude usage credits, 확인된 Fast 요청 비용 \(cost.label)")
          } else if observation.billing == "claude_usage_credits" {
            Text("Claude usage credits, 비용 추정 미보고")
          }
        }
        if row.meters.isEmpty { Text("토큰과 비용 미보고") }
        ForEach(Array(row.meters.enumerated()), id: \.offset) { _, meter in
          Text("캐시 읽기 \(TaskUsageReport.count(meter.cached_input_tokens)), 캐시 생성 \(TaskUsageReport.count(meter.cache_creation_input_tokens)), 추론 \(TaskUsageReport.count(meter.reasoning_output_tokens))")
          Text("비용 \(meter.cost?.label ?? "미보고")" + (meter.is_final ? "" : ", 미완료"))
        }
      }
      .font(Typeface.text(11.5)).foregroundStyle(Palette.fog).padding(.leading, 14)
    }
  }
  private func pair(_ label: String, _ value: String) -> some View {
    HStack(spacing: 4) {
      Text(label).font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      Text(value).font(Typeface.mono(11.5)).foregroundStyle(Palette.black)
    }
  }
}

// Menu bar commands for the workspace window.
@MainActor final class WorkspaceCommands {
  let newTask = PassthroughSubject<Void, Never>()
  let search = PassthroughSubject<Void, Never>()
  let toggleSidebar = PassthroughSubject<Void, Never>()
}
