import AppKit
import Combine
import SwiftUI

struct WorkspaceView: View {
  let model: AppModel
  var modal: ModalCenter
  var commands = WorkspaceCommands()
  @State private var newTask = false
  @State private var settings: SettingsPage?
  @State private var paneOpen = false
  @State private var planOpen = true
  @State private var searchRequested = false
  @State private var islandSeen: Set<Int64> = []

  var body: some View {
    HStack(spacing: 0) {
      Sidebar(model: model, settingsOpen: settings != nil, settingsPage: settings ?? .providers,
        searchRequested: $searchRequested, newTask: startNewTask,
        openSettings: { settings = $0; newTask = false }, opened: { newTask = false; settings = nil },
        newTaskIn: { path in startNewTask(); model.selectProject(path) },
        newChat: { startNewTask(); model.selectNoFolder(); model.newChoice = nil })
      Group {
        if let failure = model.startupFailure {
          VStack(alignment: .leading, spacing: 16) {
            Text("Couldn't open app data").font(Typeface.text(24, .semibold))
            Text(failure).font(Typeface.text(13)).textSelection(.enabled)
            Button("Try again") { model.open() }.buttonStyle(CardButton(primary: true))
          }.padding(32).frame(maxWidth: .infinity, maxHeight: .infinity).onPaper()
        } else if settings == .roles {
          TeamsScreen(model: model).onPaper()
        } else if let settings {
          SettingsScreen(model: model, page: settings).onPaper()
        } else if newTask || model.selected == nil {
          NewTaskScreen(model: model, connect: { settings = .providers }, editCrews: { settings = .roles }) {
            newTask = false
          }.onPaper()
        } else if let id = model.selected {
          task(id)
        }
      }.padding(EdgeInsets(top: Elevation.margin, leading: 0, bottom: Elevation.margin, trailing: Elevation.margin))
    }.background(Palette.paper).ignoresSafeArea(.container, edges: .top)
      .modalHost(modal).focusEffectDisabled(!KeyboardFocus.shared.visible)
      .onReceive(commands.newTask) { startNewTask() }
      .onReceive(commands.openSettings) { settings = .providers; newTask = false }
      .onReceive(commands.togglePane) { paneOpen.toggle() }
      .onChange(of: model.selectionRevision) { _, _ in newTask = false; settings = nil; model.refreshPlan() }
      .onChange(of: model.control?.workflow_revision) { _, _ in model.refreshPlan() }
      .onChange(of: newTask) { _, _ in updateDisplayed() }
      .onChange(of: settings) { _, _ in updateDisplayed() }
      .onChange(of: model.selected, initial: true) { _, _ in updateDisplayed() }
      .onDisappear { model.displayedTask = nil }
      .onChange(of: model.showDetail) { _, shown in
        if shown { modal.present(onDismiss: { model.showDetail = false }) {
          DetailCard(title: model.detailTitle, text: model.detail, changes: model.detailChanges, close: modal.dismiss)
        } }
      }
  }
  private func startNewTask() {
    guard !model.closing else { return }
    model.startNewDraft(); newTask = true; settings = nil
  }
  private func updateDisplayed() { model.displayedTask = newTask || settings != nil ? nil : model.selected }
  private func task(_ id: Int64) -> some View {
    HStack(spacing: Elevation.margin) {
      GeometryReader { proxy in
        VStack(spacing: 0) {
          TaskHeader(model: model, paneOpen: $paneOpen,
            title: model.taskRows.first { $0.id == id }?.name ?? "",
            project: model.isChat(id) ? "" : model.internalProjectName(model.workspace?.project ?? ""),
            moveToTrash: { modal.confirmTrash(id, model: model) })
            .overlay { island }
          TaskThread(model: model)
          ResultChips(model: model)
          TaskComposer(model: model, id: id)
        }.environment(\.trunkColumn, TrunkColumn(proxy.size.width))
      }.frame(minWidth: 380).onPaper(clip: false)
      if paneOpen { panel.frame(width: 340).onPaper() }
    }
  }
  private var islandRows: [TaskNotificationState] {
    (model.home?.notification_tasks ?? []).filter {
      $0.id != model.selected && ($0.status?.kind == .responseNeeded || $0.status?.kind == .stopped
        || ($0.status?.kind == .done && !islandSeen.contains($0.id)))
    }
  }
  @ViewBuilder private var island: some View {
    if let first = islandRows.first {
      Button {
        islandSeen.insert(first.id)
        model.openNotificationTask(first.id)
      } label: {
        HStack(spacing: 8) {
          ProductMark().fill(Palette.onBrand).frame(width: 14, height: 14)
          Text(first.title ?? first.request.taskTitle).lineLimit(1)
          if islandRows.count > 1 { Text("+\(islandRows.count - 1)") }
        }.font(Typeface.text(11.5, .medium)).foregroundStyle(Palette.onBrand)
          .padding(.horizontal, 12).frame(height: 28).background(Capsule().fill(Palette.brand))
      }.buttonStyle(.plain).frame(maxWidth: 260)
    }
  }
  private var panel: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack {
        Button("Plan") { planOpen = true }.foregroundStyle(planOpen ? Palette.black : Palette.fog)
        Button("Changes") { planOpen = false }.foregroundStyle(planOpen ? Palette.fog : Palette.black)
        Spacer()
        Button { paneOpen = false } label: { Image(systemName: "sidebar.right") }
      }.buttonStyle(.tactile(.ghost)).font(Typeface.text(12.5, .medium))
        .padding(.horizontal, 16).frame(height: Toolbar.height)
      if planOpen {
        PlanPanel(model: model)
      } else {
        HStack {
          Text(model.workspace?.branch ?? "").font(Typeface.mono(11)).lineLimit(1)
          Spacer()
          WorkspaceOpenMenu(path: model.workspace?.path)
        }.padding(14)
        ChangesPane(changes: model.changes, error: model.changesError, inspect: model.diff)
      }
    }
  }
}

struct TaskThread: View {
  let model: AppModel
  var body: some View {
    TrunkView(items: model.trunk, state: model.thread, inspect: model.inspect,
      account: { model.taskAccountLabel(attempt: $0) }, effort: { model.taskEffort(role: $0, model: $1) },
      earlier: model.thread.hasEarlier ? { model.earlier(count: $0) } : nil,
      initialLoading: !model.thread.opened, historyLoading: model.historyLoading,
      waiting: ResponseCard.shows(model) || model.control?.question != nil,
      canAskRole: false).id(model.selected)
  }
}
private struct TaskComposer: View {
  let model: AppModel
  let id: Int64
  @Environment(\.trunkColumn) private var column
  @State private var collapsed = false
  private var question: String? { model.control?.question?.trimmingCharacters(in: .whitespacesAndNewlines) }
  private var waiting: Bool { ResponseCard.shows(model) || !(question ?? "").isEmpty }
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      if let error = model.error { ErrorLine(text: error, opensSettings: model.errorOpensSettings) { model.error = nil } }
      RoleProgressStrip(model: model)
      if waiting {
        VStack(alignment: .leading, spacing: 12) {
          Button { collapsed.toggle() } label: {
            HStack {
              Text(model.control?.pending == nil ? "Question" : "Waiting for you").font(Typeface.text(12.5, .semibold))
              Spacer()
              Image(systemName: collapsed ? "chevron.down" : "chevron.up").font(.system(size: 10))
            }
          }.buttonStyle(.plain).foregroundStyle(Palette.ink)
          if !collapsed {
            if ResponseCard.shows(model) { ResponseCard(model: model) }
            else if let question {
              Text(question).font(Typeface.text(14, .medium)).foregroundStyle(Palette.black).textSelection(.enabled)
              ForEach(model.control?.question_options ?? [], id: \.label) { option in
                Button { model.answer(option) } label: {
                  VStack(alignment: .leading, spacing: 3) {
                    Text(option.label).font(Typeface.text(13, .medium))
                    if !option.description.isEmpty { Text(option.description).font(Typeface.text(12)).foregroundStyle(Palette.fog) }
                  }.frame(maxWidth: .infinity, alignment: .leading).padding(10)
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.rule))
                }.buttonStyle(.plain).disabled(!model.canAct)
              }
              Composer(model: model)
            }
          }
        }.padding(14).inputCard(emphasis: true)
      } else {
        if model.control?.can_run == true && model.control?.running != true {
          HStack(spacing: 8) {
            TurnDot()
            Text("Lead is paused").font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
            Spacer()
            Button("Resume") { model.action(.run) }.buttonStyle(.tactile(.ghost)).font(Typeface.text(12.5, .medium))
          }.padding(.horizontal, 8)
        }
        Composer(model: model)
      }
      UsageStrip(model: model)
    }.frame(maxWidth: column.width)
      .padding(EdgeInsets(top: 8, leading: column.margin, bottom: 14, trailing: column.margin))
      .frame(maxWidth: .infinity)
      .onChange(of: model.control?.pending?.id) { _, _ in collapsed = false }
  }
}
struct PlanPanel: View {
  let model: AppModel
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        Text("Goal").font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.fog)
        Text(model.taskPlan?.goal.isEmpty == false ? model.taskPlan!.goal : model.taskRows.first { $0.id == model.selected }?.request ?? "")
          .font(Typeface.text(13)).foregroundStyle(Palette.black)
        Text("To do").font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.fog)
        ForEach(model.taskPlan?.items ?? []) { item in
          HStack(alignment: .top, spacing: 8) {
            Image(systemName: item.done ? "checkmark.circle.fill" : "circle")
            Text(item.text).strikethrough(item.done)
          }.font(Typeface.text(12.5)).foregroundStyle(item.done ? Palette.fog : Palette.ink)
        }
        Text("Decisions").font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.fog)
        ForEach(Array((model.taskPlan?.decisions ?? []).enumerated()), id: \.offset) { _, decision in
          Text(decision).font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        }
      }.frame(maxWidth: .infinity, alignment: .leading).padding(20).textSelection(.enabled)
    }.onAppear { model.refreshPlan() }
  }
}
private struct WorkspaceOpenMenu: View {
  let path: String?
  var body: some View {
    Menu("Open") {
      Button("Finder") { if let path { NSWorkspace.shared.open(URL(fileURLWithPath: path)) } }
      Button("Editor") { if let path { NSWorkspace.shared.open(URL(string: "vscode://file" + path)!) } }
      Button("Terminal") {
        if let path { NSWorkspace.shared.open([URL(fileURLWithPath: path)], withApplicationAt: URL(fileURLWithPath: "/System/Applications/Utilities/Terminal.app"), configuration: NSWorkspace.OpenConfiguration(), completionHandler: nil) }
      }
    }.menuStyle(.borderlessButton).fixedSize().font(Typeface.text(12)).disabled(path == nil)
  }
}
private struct ResultChips: View {
  let model: AppModel
  var body: some View {
    if model.control?.running == false, model.taskRows.first(where: { $0.id == model.selected })?.status?.kind == .done {
      HStack(spacing: 8) {
        ForEach(model.taskRows.first { $0.id == model.selected }?.pull_requests ?? [], id: \.url) { pr in
          if let url = URL(string: pr.url) { Link("PR #\(pr.number)", destination: url).font(Typeface.text(11.5)) }
        }
        if let branch = model.workspace?.branch { Label(branch, systemImage: "arrow.triangle.branch").font(Typeface.mono(11)) }
      }.foregroundStyle(Palette.ink).padding(.horizontal, 24).padding(.vertical, 6)
    }
  }
}
struct ErrorLine: View {
  let text: String
  var tone = Palette.red
  var opensSettings = false
  let close: () -> Void
  var body: some View {
    HStack(alignment: .top, spacing: 8) {
      Text(text).font(Typeface.text(12.5)).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
      if opensSettings { FolderAccessButton() }
      Button(action: close) { Image(systemName: "xmark").font(.system(size: 10)) }.buttonStyle(.plain)
    }.foregroundStyle(tone)
  }
}
struct UsageStrip: View {
  let model: AppModel
  var body: some View {
    let tokens = model.report?.tokens.reduce(Int64(0)) { $0 + ($1.tokens.input_tokens ?? 0) + ($1.tokens.output_tokens ?? 0) }
    HStack(spacing: 10) {
      if let tokens { Text("\(tokens.formatted()) tokens") }
    }.font(Typeface.text(11)).monospacedDigit().foregroundStyle(Palette.fog).padding(.horizontal, 6)
  }
}
final class WorkspaceCommands {
  let newTask = PassthroughSubject<Void, Never>()
  let search = PassthroughSubject<Void, Never>()
  let toggleSidebar = PassthroughSubject<Void, Never>()
  let togglePane = PassthroughSubject<Void, Never>()
  let openSettings = PassthroughSubject<Void, Never>()
}

private struct RoleProgressStrip: View {
  let model: AppModel
  @State private var selected: TrunkEntry?
  @State private var showing = false
  private var working: [TrunkEntry] {
    model.trunk.filter { if case .branch(let branch) = $0.value { return branch.state == .now }; return false }
  }
  var body: some View {
    VStack(spacing: 8) {
      ForEach(working) { entry in
        if case .branch(let branch) = entry.value {
          Button { selected = entry; showing = true } label: {
            HStack(spacing: 12) {
              RoleMark(symbol: branch.symbol, size: 16, color: Palette.ink)
              Text(branch.role).font(Typeface.text(12.5, .medium)).frame(width: 90, alignment: .leading)
              Text(branch.liveLabel ?? "Working").font(Typeface.text(12)).foregroundStyle(Palette.fog).lineLimit(1)
              Spacer()
              if let started = branch.startedMs {
                TimelineView(.periodic(from: .now, by: 1)) { context in
                  Text(Clock.format(Int64(context.date.timeIntervalSince1970 * 1000) - started))
                    .font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.fog)
                }
              }
            }.foregroundStyle(Palette.ink).padding(.horizontal, 6)
          }.buttonStyle(.plain)
        }
      }
    }.sheet(isPresented: $showing) {
      if let selected, case .branch(let branch) = selected.value {
        RoleConversationView(branch: branch, render: selected.render, inspect: model.inspect)
      }
    }
  }
}
