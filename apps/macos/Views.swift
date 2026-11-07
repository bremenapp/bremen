import AppKit
import Combine
import SwiftUI

struct WorkspaceView: View {
  enum Screen { case work, newTask, settings, teams }
  let model: AppModel
  var modal: ModalCenter
  var commands = WorkspaceCommands()
  @State private var screen = Screen.work
  @State private var paneOpen = false
  @State private var reading = false
  // The role conversation in the center column, by its thread entry.
  @State private var roleOpen: String?
  @State private var windowWidth = CGFloat.infinity
  @State private var islandWidth: CGFloat = 0

  var body: some View {
    HStack(spacing: 0) {
      Sidebar(model: model, settingsOpen: screen == .settings, teamsOpen: screen == .teams,
        newTaskOpen: screen == .newTask || (screen == .work && model.selected == nil), newTask: startNewTask,
        openSettings: { screen = .settings }, openTeams: { screen = .teams }, opened: { screen = .work },
        newTaskIn: { path in startNewTask(); model.selectProject(path) },
        newChat: { startNewTask(); model.selectNoFolder(); model.newChoice = nil })
      Group {
        if let failure = model.startupFailure {
          VStack(alignment: .leading, spacing: 16) {
            Text("Couldn't open app data").font(Typeface.text(24, .semibold))
            Text(failure).font(Typeface.text(14)).textSelection(.enabled)
            Button("Try again") { model.open() }.buttonStyle(CardButton(primary: true))
          }.padding(32).frame(maxWidth: .infinity, maxHeight: .infinity).onPaper()
        } else if screen == .teams {
          TeamsScreen(model: model).onPaper()
        } else if screen == .settings {
          SettingsScreen(model: model).onPaper()
        } else if screen == .newTask || model.selected == nil {
          NewTaskScreen(model: model, connect: { screen = .settings }) { screen = .work }.onPaper()
        } else if let id = model.selected {
          TaskScreen(model: model, id: id, paneOpen: $paneOpen, reading: $reading, roleOpen: $roleOpen)
        }
      }.padding(EdgeInsets(top: Elevation.margin, leading: 0, bottom: Elevation.margin, trailing: Elevation.margin))
    }
    .background(Palette.paper).ignoresSafeArea(.container, edges: .top)
    .overlay(alignment: .top) {
      IslandView(model: model, quiet: taskShown)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { islandWidth = $0 }
        .padding(.top, 11)
    }
    .ignoresSafeArea(.container, edges: .top)
    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { windowWidth = $0 }
    .environment(\.islandEdge, (windowWidth - islandWidth) / 2 - IslandView.clearance)
    .modalHost(modal).focusEffectDisabled(!KeyboardFocus.shared.visible)
    .onReceive(commands.newTask) { startNewTask() }
    .onReceive(commands.openSettings) { screen = .settings }
    .onReceive(commands.openTeams) { screen = .teams }
    .onReceive(commands.togglePane) { withAnimation(Motion.ease) { paneOpen.toggle() } }
    .onChange(of: model.selectionRevision) { _, _ in screen = .work; roleOpen = nil; reading = false; model.refreshPlan() }
    .onChange(of: model.control?.workflow_revision) { _, _ in model.refreshPlan() }
    .onChange(of: screen) { _, _ in updateDisplayed() }
    .onChange(of: model.selected, initial: true) { _, _ in updateDisplayed() }
    .onChange(of: paneOpen) { _, open in if !open { reading = false } }
    .onDisappear { model.displayedTask = nil }
    .onChange(of: model.showDetail) { _, shown in
      if shown {
        modal.present(onDismiss: { model.showDetail = false }) {
          DetailCard(title: model.detailTitle, text: model.detail, changes: model.detailChanges, close: modal.dismiss)
        }
      }
    }
  }
  private var taskShown: Bool { screen == .work && model.selected != nil }
  private func startNewTask() {
    guard !model.closing else { return }
    model.startNewDraft()
    screen = .newTask
  }
  private func updateDisplayed() { model.displayedTask = screen == .work ? model.selected : nil }
}

// A task: the conversation, and the panel beside it. Its own view, so typing and
// thread updates redraw this rather than the window.
private struct TaskScreen: View {
  let model: AppModel
  let id: Int64
  @Binding var paneOpen: Bool
  @Binding var reading: Bool
  @Binding var roleOpen: String?
  // The changed file whose diff the panel shows.
  @State private var file: String?
  @State private var callFile: FileChange?
  private var role: TrunkEntry? { model.trunk.first { $0.id == roleOpen } }
  private func open(_ path: String?) {
    withAnimation(Motion.ease) {
      callFile = nil
      file = path
      reading = path != nil
      paneOpen = true
    }
  }
  var body: some View {
    let chat = model.isChat(id)
    HStack(spacing: Elevation.margin) {
      GeometryReader { proxy in
        VStack(spacing: 0) {
          TaskHeader(paneOpen: chat ? .constant(true) : $paneOpen, title: model.taskRows.first { $0.id == id }?.name ?? "") {}
          if let role, case .branch(let branch) = role.value {
            RoleConversationView(model: model, branch: branch, render: role.render, openFile: { selected in
              withAnimation(Motion.ease) { callFile = selected; file = nil; reading = true; paneOpen = true }
            }) { roleOpen = nil }
          } else {
            TaskThread(model: model, chat: chat, openFile: open) { roleOpen = $0 }
          }
          // Give the waiting sheet room to grow before the thread takes the rest.
          TaskComposer(model: model, showsStrip: role == nil)
            .layoutPriority(model.waitsForUser ? 1 : 0)
        }
        .environment(\.trunkColumn, TrunkColumn(proxy.size.width))
      }
      .frame(minWidth: 380).onPaper(clip: false)
      if paneOpen && !chat {
        TaskPanel(model: model, reading: $reading, file: $file, callFile: $callFile, close: { withAnimation(Motion.ease) { paneOpen = false } })
          .frame(width: reading ? ReviewPane.readingWidth : ReviewPane.defaultWidth).onPaper()
      }
    }
    // A diff belongs to its task and closes with the panel, however it closes.
    .onChange(of: id) { _, _ in file = nil; callFile = nil }
    .onChange(of: paneOpen) { _, open in if !open { file = nil; callFile = nil } }
  }
}

// Product decision: a chat's model and Make a task sit in its message box, as the
// New task card holds its team and folder, so the header keeps only the title and
// nothing reaches under the island when the window narrows.
struct ChatActions: View {
  let model: AppModel
  private var capabilities: [ModelCapability] {
    (model.crews?.models ?? []).filter { $0.model.provider != "antigravity" }
  }
  private var folders: [ChoiceSection] {
    [
      ChoiceSection(choices: (model.home?.projects ?? []).map { path in
        Choice(id: path, title: model.projectName(path)) { model.promoteChat(project: path) }
      }),
      ChoiceSection(choices: [Choice(id: "pick", title: "Choose folder…") {
        if let path = model.askForFolder() { model.promoteChat(project: path) }
      }]),
    ]
  }
  var body: some View {
    HStack(spacing: 14) {
      Chooser(width: 260, filterPrompt: "Filter models", sections: {
        ModelChoices.sections(capabilities, checked: model.chatSettings?.model) { model.setChatModel($0.model) }
      }) {
        HStack(spacing: 7) {
          if let chosen = model.chatSettings?.model {
            ProviderMark(provider: chosen.provider, size: 6)
            Text(chosen.title).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink).lineLimit(1)
          }
          Image(systemName: "chevron.down").font(.system(size: 8, weight: .regular)).foregroundStyle(Palette.quiet)
        }
        .padding(.horizontal, 11).frame(height: 30).background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
      }
      .disabled(model.control?.running == true)
      .accessibilityLabel("Model, " + (model.chatSettings?.model.title ?? ""))
      Chooser(width: 260, sections: { folders }) {
        HStack(spacing: 6) {
          Text("Make a task").font(Typeface.text(14)).foregroundStyle(Palette.quiet).lineLimit(1)
          Image(systemName: "chevron.down").font(.system(size: 8, weight: .regular)).foregroundStyle(Palette.quiet)
        }
      }
    }
    .task(id: model.selected) {
      model.loadCrews()
      model.loadChatSettings()
    }
  }
}

struct TaskThread: View {
  let model: AppModel
  var chat = false
  var openFile: (String?) -> Void = { _ in }
  let openRole: (String) -> Void
  var body: some View {
    TrunkView(items: model.trunk, state: model.thread, inspect: model.inspect,
      earlier: model.thread.hasEarlier ? { model.earlier(count: $0) } : nil,
      initialLoading: !model.thread.opened, historyLoading: model.historyLoading,
      waiting: model.waitsForUser, result: AnyView(VStack(alignment: .leading, spacing: 12) {
        ResultChips(model: model, openFile: openFile)
        WorkspaceRestoreLine(model: model)
      }))
      .environment(\.openRole, openRole).environment(\.threadChat, chat).environment(\.doneShown, model.showsChangedFiles)
      .id(model.selected)
  }
}

private struct TaskComposer: View {
  let model: AppModel
  let showsStrip: Bool
  @Environment(\.trunkColumn) private var column
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      if let error = model.error { ErrorLine(text: error, opensSettings: model.errorOpensSettings) { model.error = nil } }
      if showsStrip && !model.waitsForUser {
        ServerStrip(model: model).padding(.bottom, 2)
      }
      LeadStopRow(model: model)
      if model.waitsForUser && model.control?.limit_question?.waiting != true {
        WaitSheet(model: model).padding(.bottom, 14)
      } else {
        Composer(model: model).padding(.bottom, 2)
        UsageStrip(model: model).frame(height: 18).padding(.bottom, 8)
      }
    }
    .frame(maxWidth: column.width)
    .padding(EdgeInsets(top: 6, leading: column.margin, bottom: 6, trailing: column.margin))
    .frame(maxWidth: .infinity)
  }
}

// The island: one black shape at the window's top center. Quiet, it is the B on a
// task's screen. It grows with another task that needs the user or just finished,
// shrinks back after a finish, and a press goes to that task. Answers stay on the sheet.
// Where the quiet island starts, from the window's left edge.
private struct IslandEdgeKey: EnvironmentKey { static let defaultValue = CGFloat.infinity }
extension EnvironmentValues {
  var islandEdge: CGFloat {
    get { self[IslandEdgeKey.self] }
    set { self[IslandEdgeKey.self] = newValue }
  }
}

struct IslandView: View {
  // Product decision: the header title stops 14pt short of the island, at any width.
  static let clearance: CGFloat = 14
  let model: AppModel
  let quiet: Bool
  @State private var seen: Set<Int64> = []
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  // Product decision: a finish stays six seconds.
  private static let finishShown = Duration.seconds(6)

  private var rows: [TaskNotificationState] {
    (model.home?.notification_tasks ?? []).filter { row in
      guard row.id != model.selected else { return false }
      // A failure calls; a task the user stopped keeps only its dot in the sidebar.
      switch row.status?.kind {
      case .responseNeeded: return true
      case .stopped: return row.status?.reason == .error
      case .done: return !seen.contains(row.id)
      default: return false
      }
    }
  }
  // What needs the user comes before a finish.
  private var first: TaskNotificationState? { rows.first { $0.status?.kind != .done } ?? rows.first }

  var body: some View {
    Group {
      if let first {
        Button { open(first) } label: { pill(first) }.buttonStyle(.plain)
          .task(id: first.id) {
            guard first.status?.kind == .done else { return }
            try? await Task.sleep(for: Self.finishShown)
            if !Task.isCancelled { seen.insert(first.id) }
          }
      } else if quiet {
        ProductMark().fill(Palette.brassFill).frame(width: 15, height: 15)
          .frame(width: 52, height: 30).background(Capsule().fill(Palette.Island.fill)).accessibilityLabel("Bremen")
      }
    }
    .animation(reduceMotion ? nil : Motion.spring, value: first?.id)
  }
  private func open(_ row: TaskNotificationState) {
    seen.insert(row.id)
    model.openNotificationTask(row.id)
  }
  private func note(_ row: TaskNotificationState) -> String {
    switch (row.status?.kind, row.status?.reason) {
    case (.done, _): "Finished"
    case (.stopped, _): "Failed"
    case (_, .limit): "At its limit"
    default: (row.requesting_role?.name ?? "Lead") + " asks"
    }
  }
  private func pill(_ row: TaskNotificationState) -> some View {
    let done = row.status?.kind == .done
    return HStack(spacing: 8) {
      if done {
        Image(systemName: "checkmark").font(.system(size: 10, weight: .regular)).foregroundStyle(Palette.brassFill)
      } else {
        RoleTile(symbol: row.requesting_role?.symbol ?? .compass, size: 20, solid: true)
      }
      Text(row.title ?? row.request.taskTitle).font(Typeface.text(12, .medium)).foregroundStyle(.white).lineLimit(1)
      Text(note(row)).font(Typeface.text(12)).foregroundStyle(Palette.Island.note).fixedSize()
      if rows.count > 1 { Text("+\(rows.count - 1)").font(Typeface.text(12)).foregroundStyle(Palette.Island.note).fixedSize() }
      if !done { TurnDot(size: 6).padding(.leading, 2) }
    }
    .padding(.leading, done ? 12 : 5).padding(.trailing, 12).frame(height: 30)
    .background(Capsule().fill(Palette.Island.fill)).contentShape(Capsule()).frame(maxWidth: 420)
  }
}

// The panel: Plan and Changes on one sheet, with the panel button at the end.
private struct TaskPanel: View {
  enum Tab { case plan, changes }
  let model: AppModel
  @Binding var reading: Bool
  @Binding var file: String?
  @Binding var callFile: FileChange?
  let close: () -> Void
  @State private var tab = Tab.changes
  private var files: [FileChange] { model.changes?.files ?? [] }
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(alignment: .bottom, spacing: 20) {
        tabButton("Plan", .plan)
        tabButton("Changes", .changes, count: files.count)
        Spacer()
        PaneButton(open: true, toggle: close).padding(.bottom, 11)
      }
      .padding(.leading, 22).padding(.trailing, 14).frame(height: Toolbar.height, alignment: .bottom)
      .background(TitlebarBackground())
      .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
      switch tab {
      case .plan: PlanPanel(model: model)
      case .changes:
        if let callFile {
          // The call patch is historical; a live workspace preview could show later edits.
          FileDiff(file: callFile, root: nil, context: "Call changes") { select(nil) }
        } else if let open = files.first(where: { $0.display_path == file }) {
          FileDiff(file: open, root: model.workspace?.retired == true ? nil : model.workspace?.path) { select(nil) }
            .id(open.display_path)
        } else {
          ChangesList(model: model) { select($0.display_path) }
        }
      }
    }
    .background(Palette.sheet)
    .onChange(of: tab) { _, tab in if tab == .plan { select(nil) } }
    .onChange(of: file, initial: true) { _, file in if file != nil { tab = .changes } }
    .onChange(of: callFile) { _, file in if file != nil { tab = .changes } }
  }
  private func select(_ path: String?) {
    callFile = nil
    file = path
    withAnimation(Motion.ease) { reading = path != nil }
  }
  private func tabButton(_ title: String, _ value: Tab, count: Int = 0) -> some View {
    let on = tab == value
    return Button { tab = value; select(nil) } label: {
      HStack(spacing: 6) {
        Text(title).font(Typeface.text(14, on ? .medium : .regular)).foregroundStyle(on ? Palette.ink : Palette.fog)
        if count > 0 { Text("\(count)").font(Typeface.text(12)).foregroundStyle(Palette.fog) }
      }
      .padding(.bottom, 16)
      .overlay(alignment: .bottom) { if on { Rectangle().fill(Palette.ink).frame(height: 1.5) } }
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .accessibilityAddTraits(on ? .isSelected : [])
  }
}

private struct PanelLabel: View {
  let text: String
  var body: some View {
    Text(text).font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(.top, 12).padding(.bottom, 4)
  }
}

struct PlanPanel: View {
  let model: AppModel
  private var plan: TaskPlanData? { model.taskPlan }
  private var goal: String {
    if let goal = plan?.goal, !goal.isEmpty { return goal }
    return model.taskRows.first { $0.id == model.selected }?.request ?? ""
  }
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 0) {
        PanelLabel(text: "Goal")
        Text(goal).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink).lineSpacing(3)
        if let items = plan?.items, !items.isEmpty {
          PanelLabel(text: "To-do")
          ForEach(items) { item in
            HStack(spacing: 10) {
              ZStack {
                if item.done {
                  Circle().fill(Palette.brand).frame(width: 14, height: 14)
                  Image(systemName: "checkmark").font(.system(size: 7, weight: .regular)).foregroundStyle(Palette.onBrand)
                } else if item.running == true {
                  Spinner(size: 10.5)
                } else {
                  Circle().strokeBorder(Palette.ink.opacity(0.3), lineWidth: 1.2).frame(width: 14, height: 14)
                }
              }
              .frame(width: 16)
              Text(item.text).font(Typeface.text(14, item.running == true ? .medium : .regular))
                .foregroundStyle(item.done ? Palette.fog : Palette.ink).fixedSize(horizontal: false, vertical: true)
              Spacer(minLength: 0)
              if let role = item.role { RoleTile(symbol: role.symbol, size: 22) }
            }
            .padding(.vertical, 3).frame(minHeight: 42)
            .overlay(alignment: .bottom) { Rectangle().fill(Palette.hair).frame(height: 1) }
          }
        }
        if let decisions = plan?.decision_details, !decisions.isEmpty {
          PanelLabel(text: "Decisions")
          ForEach(Array(decisions.enumerated()), id: \.offset) { _, decision in
            HStack(spacing: 10) {
              if let role = decision.source_role { RoleTile(symbol: role.symbol, size: 18) }
              Text(decision.text).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
              Spacer(minLength: 0)
            }
            .padding(.vertical, 8)
            .overlay(alignment: .bottom) { Rectangle().fill(Palette.hair).frame(height: 1) }
          }
        }
      }
      .textSelection(.enabled).padding(.horizontal, 22).padding(.top, 4).padding(.bottom, 16)
      .frame(maxWidth: .infinity, alignment: .leading)
    }
    .onAppear { model.refreshPlan() }
  }
}

private struct ChangesList: View {
  let model: AppModel
  let open: (FileChange) -> Void
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 8) {
        Glyph(kind: .branch, size: 13).foregroundStyle(Palette.quiet)
        Text(model.workspace?.branch ?? "").font(Typeface.text(12)).foregroundStyle(Palette.quiet).lineLimit(1)
        Spacer()
        WorkspaceOpenMenu(path: model.workspace?.retired == true ? nil : model.workspace?.path)
      }
      .frame(height: 42)
      .overlay(alignment: .bottom) { Rectangle().fill(Palette.hair).frame(height: 1) }
      ChangesPane(changes: model.changes, error: model.changesError, open: open)
    }
    .padding(.horizontal, 22).padding(.top, 2)
  }
}

// A page, image, Markdown or patch still in the workspace opens as itself, with
// its diff one word away; everything else opens as its diff.
private struct FileDiff: View {
  let file: FileChange
  let root: String?
  let context: String?
  let back: () -> Void
  @State private var previewing: Bool
  init(file: FileChange, root: String?, context: String? = nil, back: @escaping () -> Void) {
    self.file = file
    self.root = root
    self.context = context
    self.back = back
    _previewing = State(initialValue: Self.previewable(file, root: root))
  }
  private static func previewable(_ file: FileChange, root: String?) -> Bool {
    root != nil && file.status != .deleted && PreviewKind.of(file.display_path) != .none
  }
  private var name: String { (file.display_path as NSString).lastPathComponent }
  private var folder: String { (file.display_path as NSString).deletingLastPathComponent }
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 8) {
        Button(action: back) {
          HStack(spacing: 8) {
            Image(systemName: "chevron.left").font(.system(size: 9, weight: .regular)).foregroundStyle(Palette.fog)
            if let context { Text(context).font(Typeface.text(12)).foregroundStyle(Palette.fog) }
            Text(name).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
            Text(folder).font(Typeface.text(12)).foregroundStyle(Palette.fog).lineLimit(1)
          }
          .frame(height: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain).accessibilityLabel("Back to changes")
        Spacer()
        if Self.previewable(file, root: root) {
          Button(previewing ? "Diff" : "Preview") { withAnimation(Motion.ease) { previewing.toggle() } }
            .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .medium)).foregroundStyle(Palette.ink)
        }
        FileCounts(file: file)
      }
      .padding(.horizontal, 22).frame(height: 44)
      if previewing, let root {
        FilePreview(root: root, path: file.display_path).frame(maxWidth: .infinity, maxHeight: .infinity)
      } else {
        ScrollView {
          if let patch = file.patch, !file.patch_omitted {
            DiffView(patch: patch)
          } else {
            Text("No preview. The file is binary or too large.").font(Typeface.text(12)).foregroundStyle(Palette.fog)
              .padding(.horizontal, 22).frame(maxWidth: .infinity, alignment: .leading)
          }
        }
      }
    }
  }
}

private struct WorkspaceOpenMenu: View {
  let path: String?
  var body: some View {
    Menu {
      Button("Finder") { open(nil) }
      Button("Editor") { open(NSWorkspace.shared.urlForApplication(toOpen: .sourceCode)) }
      Button("Terminal") { open(URL(fileURLWithPath: "/System/Applications/Utilities/Terminal.app")) }
    } label: {
      HStack(spacing: 5) {
        Text("Open").font(Typeface.text(12, .medium)).foregroundStyle(Palette.ink)
        Image(systemName: "chevron.down").font(.system(size: 7, weight: .regular)).foregroundStyle(Palette.ink)
      }
    }
    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().disabled(path == nil)
  }
  private func open(_ app: URL?) {
    guard let path else { return }
    let folder = URL(fileURLWithPath: path)
    if let app {
      NSWorkspace.shared.open([folder], withApplicationAt: app, configuration: NSWorkspace.OpenConfiguration(), completionHandler: nil)
    } else {
      NSWorkspace.shared.open(folder)
    }
  }
}

// What the work produced, under the Lead's last message: its pull requests and
// the changed files with their branch. A file opens its diff; the header opens
// Changes, where Finder and Terminal are.
extension AppModel {
  // A finished task that changed files ends on the file card.
  var showsChangedFiles: Bool {
    control?.running == false && taskRows.first { $0.id == selected }?.status?.kind == .done && !(changes?.files ?? []).isEmpty
  }
}

struct ResultChips: View {
  let model: AppModel
  var openFile: (String?) -> Void = { _ in }
  private var task: TaskRow? { model.taskRows.first { $0.id == model.selected } }
  var body: some View {
    if model.control?.running == false, task?.status?.kind == .done {
      VStack(alignment: .leading, spacing: 8) {
        if let prs = task?.pull_requests, !prs.isEmpty {
          HStack(spacing: 8) {
            ForEach(prs, id: \.url) { pr in
              if let url = URL(string: pr.url) {
                Link(destination: url) {
                  HStack(spacing: 8) {
                    PullRequestGlyph(state: pr.state, size: 12)
                    Text("#\(pr.number)").font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
                    if let title = pr.title { Text(title).font(Typeface.text(14)).foregroundStyle(Palette.added).lineLimit(1) }
                  }
                  .padding(.horizontal, 12).frame(height: 32).background(card(8))
                }
                .buttonStyle(.tactile(.row, radius: 8))
              }
            }
          }
        }
        if let files = model.changes?.files, !files.isEmpty {
          ChangedFiles(files: files, branch: model.workspace?.branch, open: openFile)
        }
      }
      .padding(.leading, 40)
    }
  }
  private func card(_ radius: CGFloat) -> some View {
    RoundedRectangle(cornerRadius: radius).fill(Palette.card).overlay(RoundedRectangle(cornerRadius: radius).strokeBorder(Palette.rule))
  }
}

// Product decision: up to five files show; the rest wait in Changes.
private struct ChangedFiles: View {
  let files: [FileChange]
  let branch: String?
  let open: (String?) -> Void
  private static let shown = 5
  private var added: UInt64 { files.reduce(0) { $0 + ($1.additions ?? 0) } }
  private var removed: UInt64 { files.reduce(0) { $0 + ($1.deletions ?? 0) } }
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      Button { open(nil) } label: {
        HStack(spacing: 8) {
          // The task's closing line leads the card instead of a line of its own above it.
          Image(systemName: "checkmark").font(.system(size: 10, weight: .regular)).foregroundStyle(Palette.ink)
          Text("Task complete").font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink).padding(.trailing, 4)
          Text(files.count == 1 ? "1 file changed" : "\(files.count) files changed").font(Typeface.text(12)).foregroundStyle(Palette.quiet)
          HStack(spacing: 6) {
            if added > 0 { Text("+\(added)").foregroundStyle(Palette.quiet) }
            if removed > 0 { Text("−\(removed)").foregroundStyle(Palette.fog) }
          }
          .font(Typeface.text(12)).monospacedDigit()
          Spacer(minLength: 12)
          if let branch {
            Glyph(kind: .branch, size: 12).foregroundStyle(Palette.fog)
            Text(branch).font(Typeface.text(12)).foregroundStyle(Palette.fog).lineLimit(1).truncationMode(.middle)
          }
        }
        .padding(.horizontal, 12).frame(height: 36).contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.row, radius: 10)).accessibilityHint("Opens Changes")
      ForEach(files.prefix(Self.shown), id: \.display_path) { file in
        Rectangle().fill(Palette.hair).frame(height: 1)
        Button { open(file.display_path) } label: {
          HStack(spacing: 8) {
            Text((file.display_path as NSString).lastPathComponent).font(Typeface.text(14)).foregroundStyle(Palette.ink).lineLimit(1)
            let folder = (file.display_path as NSString).deletingLastPathComponent
            if !folder.isEmpty { Text(folder).font(Typeface.text(12)).foregroundStyle(Palette.fog).lineLimit(1).truncationMode(.head) }
            Spacer(minLength: 12)
            FileCounts(file: file)
          }
          .padding(.horizontal, 12).frame(height: 32).contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.row, radius: 0)).accessibilityHint("Opens the diff")
      }
      if files.count > Self.shown {
        Rectangle().fill(Palette.hair).frame(height: 1)
        Button { open(nil) } label: {
          Text("\(files.count - Self.shown) more").font(Typeface.text(12)).foregroundStyle(Palette.quiet)
            .padding(.horizontal, 12).frame(maxWidth: .infinity, minHeight: 32, alignment: .leading).contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.row, radius: 0))
      }
    }
    .frame(maxWidth: 560)
    .background(RoundedRectangle(cornerRadius: 10).fill(Palette.card))
    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Palette.rule))
    .clipShape(RoundedRectangle(cornerRadius: 10))
  }
}

struct ErrorLine: View {
  let text: String
  var tone = Palette.red
  var opensSettings = false
  let close: () -> Void
  var body: some View {
    HStack(alignment: .top, spacing: 8) {
      Text(text).font(Typeface.text(12)).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
      if opensSettings { FolderAccessButton() }
      Button(action: close) { Image(systemName: "xmark").font(.system(size: 10)) }.buttonStyle(.plain)
    }.foregroundStyle(tone)
  }
}

// How long the task worked and how many tokens it used. Per task only; the
// sidebar holds the plan's windows.
struct UsageStrip: View {
  let model: AppModel
  private var totals: TaskUsageReport.Summary? { model.report?.totals }
  var body: some View {
    HStack {
      if let totals {
        HStack(spacing: 6) {
          Glyph(kind: .clock, size: 12)
          if totals.running {
            TimelineView(.periodic(from: .now, by: 1)) { context in
              Text(Clock.format(Int64(totals.active_ms) + Int64(context.date.timeIntervalSince1970 * 1000) - totals.measured_ms))
            }
          } else {
            Text(Clock.format(Int64(totals.active_ms)))
          }
        }
      }
      Spacer()
      if let tokens = totals?.total_tokens, tokens > 0 {
        Text(TokenCount.text(Int64(tokens)) + (totals?.tokens_incomplete == true ? "+" : "") + " tokens")
      }
    }
    .font(Typeface.text(12)).monospacedDigit().foregroundStyle(Palette.fog).padding(.horizontal, 6)
  }
}

enum TokenCount {
  static func text(_ count: Int64) -> String {
    count >= 1_000_000 ? String(format: "%.1fM", Double(count) / 1_000_000)
      : count >= 1000 ? "\(count / 1000)k" : "\(count)"
  }
}

extension AppModel {
  // The model a chat runs on.
  var chatModel: (provider: String, model: String)? {
    for entry in trunk.reversed() {
      if case .lead(let lead) = entry.value, !lead.model.isEmpty { return (lead.provider, lead.model) }
    }
    return nil
  }
}

final class WorkspaceCommands {
  let newTask = PassthroughSubject<Void, Never>()
  let togglePane = PassthroughSubject<Void, Never>()
  let openSettings = PassthroughSubject<Void, Never>()
  let openTeams = PassthroughSubject<Void, Never>()
}

