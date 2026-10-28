import AppKit
import Combine
import SwiftUI

struct WorkspaceView: View {
  let model: AppModel
  @State private var newTask = false
  @State private var settingsOpen = false
  @State private var settingsPage: SettingsPage = .providers
  // Owned by the app so quitting can ask over this window too.
  var modal: ModalCenter
  // ⌘N and ⌘K come from the menu bar, so they work on every screen and with
  // the sidebar hidden.
  var commands = WorkspaceCommands()
  // The panel per task, kept across launches: whether the user opened or
  // closed it (otherwise it opens by itself once a task has changed files),
  // its tiles and their open files.
  @AppStorage("paneMemory") private var paneMemoryData = Data()
  @State private var memories: [PaneMemory] = []
  @State private var taskIdentity: TaskIdentity?
  @State private var pane = PaneLayout()
  @State private var restoring: [Int: PaneMemory.File] = [:]
  @State private var layoutSave: Task<Void, Never>?
  // First run is shown while no provider was connected and the user has not
  // started yet; existing setups skip it.
  @AppStorage("onboarded") private var onboarded = false
  @AppStorage("sidebarHidden") private var sidebarHidden = false
  @State private var isRoomy = true
  @State private var searchRequested = false
  @State private var fullScreen = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var onboarding = false
  @Namespace private var flights
  @State private var fileFlight: FileFlight?
  @State private var paneExpanded = false

  var body: some View {
    Group {
      if let failure = model.startupFailure {
        startupRecovery(failure)
      } else if onboarding {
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
    .modifier(OnboardingObserver(model: model, decide: decideOnboarding))
    .onChange(of: model.selectionRevision, initial: true) { _, _ in
      if model.selected != nil {
        newTask = false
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
    .onReceive(commands.openSettings) { if !onboarding { openSettings(.providers) } }
    .onReceive(NotificationCenter.default.publisher(for: NSWindow.didEnterFullScreenNotification)) { _ in
      fullScreen = true
    }
    .onReceive(NotificationCenter.default.publisher(for: NSWindow.didExitFullScreenNotification)) { _ in
      fullScreen = false
    }
    .onReceive(commands.toggleSidebar) { if !onboarding { toggleSidebar() } }
    .onReceive(commands.togglePane) {
      guard !onboarding, !newTask, !settingsOpen, let id = model.selected else { return }
      withAnimation(Motion.ease) { paneBinding(id).wrappedValue.toggle() }
    }
    // Popovers and modals inherit this.
    .focusEffectDisabled(!KeyboardFocus.shared.visible)
  }

  private func startupRecovery(_ failure: String) -> some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 16) {
        Text("Couldn’t open app data").font(Typeface.text(24, .semibold))
        Text("Quit any other Bremen instance using this data folder, then try again. If a saved file is damaged, quit Bremen, keep a copy of the data folder, and restore a known-good backup before reopening.")
          .font(Typeface.text(14)).fixedSize(horizontal: false, vertical: true)
        Text(failure).font(Typeface.mono(12)).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true)
        if let directory = model.dataDirectory {
          Text(directory.path).font(Typeface.mono(12)).textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
          HStack(spacing: 12) {
            Button(model.busy ? "Opening…" : "Try again") { model.open() }
              .buttonStyle(CardButton(primary: true)).disabled(model.busy)
            Button("Open data folder") {
              NSWorkspace.shared.open(directory)
            }.buttonStyle(CardButton(primary: false))
          }
        }
      }
      .foregroundStyle(Palette.ink).padding(32).frame(maxWidth: 680, alignment: .leading)
      .frame(maxWidth: .infinity, minHeight: 400, alignment: .center)
    }.onPaper().padding(Elevation.margin)
  }

  private var displayedTask: Int64? {
    onboarding || newTask || settingsOpen ? nil : model.selected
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
  // Product decision: the conversation column keeps at least 440pt.
  nonisolated private static let column: CGFloat = 440
  nonisolated private static let roomy: CGFloat = 256 + column + ReviewPane.defaultWidth + 2 * Elevation.margin
  private var sidebarShown: Bool {
    guard !sidebarHidden else { return false }
    guard !isRoomy, let id = model.selected, !newTask, !settingsOpen else {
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
        if !isRoomy, let id = model.selected { remember(id) { $0.open = false } }
      }
    }
  }
  // Search lives in the full sidebar; asking from the rail or ⌘K opens it.
  private func searchTasks() {
    if !sidebarShown { toggleSidebar() }
    searchRequested = true
  }

  private var workspace: some View {
    HStack(spacing: 0) {
      sidebar
      screen.padding(EdgeInsets(top: Elevation.margin, leading: 0, bottom: Elevation.margin, trailing: Elevation.margin))
    }
    // The paper above the sheets still moves the window.
    .overlay(alignment: .top) { TitlebarBackground().frame(height: Elevation.margin) }
    .modifier(FileFlightHost(request: fileFlight))
    .environment(\.flights, flights)
    // Measure the window's offered width, before pane minimums affect layout.
    .onGeometryChange(for: Bool.self) { $0.size.width >= Self.roomy } action: { isRoomy = $0 }
    .onAppear {
      memories = (try? JSONDecoder().decode([PaneMemory].self, from: paneMemoryData)) ?? []
      model.previewsChosen = { id, previews in
        remember(id) { memory in
          memory.files = previews.compactMapValues { preview in
            if case .failed = preview { return nil }
            return PaneMemory.File(path: preview.path, name: preview.name)
          }
        }
      }
      recall(model.selected)
    }
    .onChange(of: model.selected) { _, id in recall(id) }
    // The task's row, which tells it apart, can arrive after the task opens.
    .modifier(TaskIdentityObserver(model: model) { identity in
      taskIdentity = identity
      if identity != nil { recall(model.selected) }
    })
    .modifier(TaskSessionObserver(model: model, reopen: reopenFiles))
    // Resizing tiles changes the layout on every step; save once it settles.
    .onChange(of: pane) { _, layout in
      guard let id = model.selected else { return }
      layoutSave?.cancel()
      layoutSave = Task {
        try? await Task.sleep(for: .milliseconds(400))
        guard !Task.isCancelled else { return }
        remember(id) { $0.layout = layout }
      }
    }
  }
  // The button and ⌘N share this path: always a fresh draft.
  private func startNewTask() {
    model.startNewDraft()
    newTask = true
    settingsOpen = false
  }
  // Settings open as one page beside the tasks; a link names the section to show.
  private func openSettings(_ page: SettingsPage) {
    settingsPage = page
    settingsOpen = true
    newTask = false
  }
  private var sidebar: some View {
    Sidebar(
      model: model, settingsOpen: settingsOpen && !newTask, settingsPage: settingsPage,
      searchRequested: $searchRequested, newTask: startNewTask,
      openSettings: { openSettings($0) }, closeSettings: { settingsOpen = false },
      opened: {
        newTask = false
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
      SettingsScreen(model: model, page: settingsPage).onPaper()
    } else if newTask || model.selected == nil {
      NewTaskScreen(model: model, connect: { openSettings(.providers) }, editCrews: { openSettings(.roles) }) {
        newTask = false
      }.onPaper()
    } else if let id = model.selected {
      TaskWorkspace(model: model, id: id, pane: $pane,
        paneOpen: paneBinding(id), paneExpanded: $paneExpanded,
        trash: { modal.confirmTrash(id, model: model) })
        .environment(\.openFile) { file, from in
          withAnimation(reduceMotion ? nil : Motion.ease) {
            pane.focusedTab = .files
            paneBinding(id).wrappedValue = true
          }
          model.openFile(atPath: file.path, tile: pane.focused)
          if let from, !reduceMotion { fly(file, from: from, to: pane.focused) }
        }

    }
  }

  private func paneBinding(_ id: Int64) -> Binding<Bool> {
    Binding(
      // In a narrow window the pane waits for the user, so opening a task
      // does not take the sidebar away.
      get: {
        saved(id)?.open ?? (!(model.changes?.files.isEmpty ?? true) && isRoomy)
      },
      set: { value in remember(id) { $0.open = value } })
  }
  private func stamp(_ id: Int64) -> UInt64? {
    taskIdentity.flatMap { $0.id == id ? $0.stamp : nil }
  }
  private func saved(_ id: Int64) -> PaneMemory? {
    guard let stamp = stamp(id) else { return nil }
    return memories.first { $0.task == id && $0.stamp == stamp }
  }
  private func remember(_ id: Int64, _ change: (inout PaneMemory) -> Void) {
    guard let stamp = stamp(id) else { return }
    var entry = saved(id) ?? PaneMemory(task: id, stamp: stamp)
    change(&entry)
    memories.removeAll { $0.task == id }
    memories.insert(entry, at: 0)
    memories = Array(memories.prefix(PaneMemory.limit))
    if let data = try? JSONEncoder().encode(memories) { paneMemoryData = data }
  }
  private func fly(_ file: FileTouch, from: CGRect, to tile: Int) {
    fileFlight = FileFlight(file: file, from: from, tile: tile)
  }

  // Another task has its own tiles and files.
  private func recall(_ id: Int64?) {
    paneExpanded = false
    let memory = id.flatMap(saved)
    layoutSave?.cancel()
    pane = memory?.layout ?? PaneLayout(tab: pane.focusedTab)
    restoring = memory?.files ?? [:]
    reopenFiles()
  }
  // Files reopen once the task's session is there to read them.
  private func reopenFiles() {
    guard !restoring.isEmpty, model.control != nil else { return }
    let files = restoring
    restoring = [:]
    for (tile, file) in files where pane.tiles.contains(where: { $0.id == tile }) {
      model.openFile(file.path, name: file.name, tile: tile)
    }
  }
}

private struct TaskIdentity: Equatable {
  let id: Int64
  let stamp: UInt64
}
private struct TaskIdentityObserver: ViewModifier {
  let model: AppModel
  let update: (TaskIdentity?) -> Void
  func body(content: Content) -> some View {
    let identity = model.taskRows.first { $0.id == model.selected }.map {
      TaskIdentity(id: $0.id, stamp: PaneMemory.stamp(request: $0.request, workspace: $0.workspace))
    }
    content.onChange(of: identity, initial: true) { _, value in update(value) }
  }
}

// Observe session and connection changes below the structural window body.
private struct TaskSessionObserver: ViewModifier {
  let model: AppModel
  let reopen: () -> Void
  func body(content: Content) -> some View {
    content.onChange(of: model.control?.session) { _, _ in reopen() }
  }
}
private struct OnboardingObserver: ViewModifier {
  let model: AppModel
  let decide: () -> Void
  func body(content: Content) -> some View {
    content.onChange(of: model.home?.clients.isEmpty) { _, _ in decide() }
  }
}

// Frame changes and flight animation stay in this overlay, without invalidating
// the sidebar or conversation. The window supplies only a new click request.
private struct FileFlightHost: ViewModifier {
  let request: FileFlight?
  @State private var tileFrames: [Int: CGRect] = [:]
  @State private var fileFlight: FileFlight?
  func body(content: Content) -> some View {
    content
      .onPreferenceChange(TileFrames.self) { tileFrames = $0 }
      .onChange(of: tileFrames) { _, _ in aim() }
      .onChange(of: request?.id) { _, _ in
        fileFlight = request
        aim()
        let id = request?.id
        Task {
          try? await Task.sleep(for: .seconds(1))
          if fileFlight?.id == id && fileFlight?.to == nil { fileFlight = nil }
        }
      }
      .overlay(alignment: .topLeading) {
        if let fileFlight {
          GeometryReader { proxy in
            let origin = proxy.frame(in: .global).origin
            let rect = fileFlight.to ?? fileFlight.from
            FileChip(file: fileFlight.file)
              .elevation(.floating)
              .scaleEffect(fileFlight.to == nil ? 1 : 0.95)
              .position(x: rect.midX - origin.x, y: rect.midY - origin.y)
              .opacity(fileFlight.landed ? 0 : 1)
              .allowsHitTesting(false)
          }
        }
      }
  }
  private func aim() {
    guard let flight = fileFlight, !flight.landed, let frame = tileFrames[flight.tile] else { return }
    // It lands on the file's header, where its path appears.
    let landing = CGRect(
      x: frame.minX + 56, y: frame.minY + 10, width: flight.from.width, height: flight.from.height)
    guard flight.to != landing else { return }
    withAnimation(Motion.spring) { fileFlight?.to = landing }
    guard flight.to == nil else { return }
    Task {
      try? await Task.sleep(for: .seconds(Motion.slow))
      guard fileFlight?.id == flight.id else { return }
      withAnimation(Motion.ease) { fileFlight?.landed = true }
      try? await Task.sleep(for: .seconds(Motion.standard))
      if fileFlight?.id == flight.id { fileFlight = nil }
    }
  }

}

private struct TaskWorkspace: View {
  let model: AppModel
  let id: Int64
  @Binding var pane: PaneLayout
  @State private var tileSizes: [Int: CGSize] = [:]
  @Binding var paneOpen: Bool
  @Binding var paneExpanded: Bool
  let trash: () -> Void
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var body: some View {
    GeometryReader { proxy in
      HStack(spacing: 0) {
        TaskConversation(model: model, id: id, paneOpen: $paneOpen,
          trash: trash)
          .frame(minWidth: 440, maxWidth: .infinity)
          .onPaper(clip: false)
          .frame(width: paneExpanded && paneOpen ? 0 : nil).clipped()
          .opacity(paneExpanded && paneOpen ? 0 : 1)
          .allowsHitTesting(!(paneExpanded && paneOpen)).accessibilityHidden(paneExpanded && paneOpen)
        if paneOpen {
          TaskPane(model: model, layout: $pane, tileSizes: $tileSizes,
            reading: pane.tiles.contains { $0.tab == .files && model.previews[$0.id] != nil }
              && proxy.size.width - ReviewPane.readingWidth - 2 * Elevation.margin >= 440,
            room: proxy.size.width - 440 - 2 * Elevation.margin, expanded: $paneExpanded) {
              withAnimation(Motion.ease) { paneOpen = false; paneExpanded = false }
            }
            .transition(.move(edge: .trailing))
        }
      }
    }
    .environment(\.paneSplit) { item, edge in
      withAnimation(reduceMotion ? nil : Motion.ease) { paneOpen = true }
      var tile = pane.focused
      withAnimation(reduceMotion ? nil : Motion.spring) {
        tile = pane.place(at: pane.focused, edge, size: tileSizes[pane.focused])
      }
      model.open(item, tile: tile)
    }
  }
}

private struct TaskConversation: View {
  let model: AppModel
  let id: Int64
  @Binding var paneOpen: Bool
  let trash: () -> Void
  var body: some View {
    GeometryReader { proxy in
      VStack(spacing: 0) {
        TaskHeading(model: model, id: id, paneOpen: $paneOpen, trash: trash)
        TaskThread(model: model)
        TaskComposer(model: model, id: id)
      }
      .environment(\.trunkColumn, TrunkColumn(proxy.size.width))
    }
  }
}

private struct TaskHeading: View {
  let model: AppModel
  let id: Int64
  @Binding var paneOpen: Bool
  let trash: () -> Void
  var body: some View {
    let task = model.taskRows.first { $0.id == id }
    TaskHeader(model: model, paneOpen: $paneOpen, title: task?.name ?? "",
      project: model.isChat(id) ? "" : model.projectName(task?.project ?? ""), moveToTrash: trash)
  }
}

// These boundaries keep polling and typing out of the window's structural body.
struct TaskThread: View {
  let model: AppModel
  var body: some View {
    TrunkView(items: model.trunk, state: model.thread, inspect: model.inspect,
      account: { model.taskAccountLabel(attempt: $0) },
      effort: { model.taskEffort(role: $0, model: $1) },
      earlier: model.thread.hasEarlier ? { model.earlier(count: $0) } : nil,
      initialLoading: !model.thread.opened,
      historyLoading: model.historyLoading,
      decision: model.control?.question_options.isEmpty == false
        ? TrunkDecision(options: model.control?.question_options ?? [], root: model.workspace?.path,
          enabled: model.canAct, choose: model.answer) : nil,
      turn: ResponseCard.shows(model) ? AnyView(ResponseCard(model: model)) : nil,
      waiting: ResponseCard.shows(model),
      canAskRole: model.canAct && model.control?.can_ask_role == true,
      askRole: { model.askRole($0, text: $1) })
      .id(model.selected)
  }
}

private struct TaskComposer: View {
  let model: AppModel
  let id: Int64
  @Environment(\.trunkColumn) private var column
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      if let error = model.error {
        ErrorLine(text: error, opensSettings: model.errorOpensSettings) { model.error = nil }
      }
      if let notice = model.startNotices[id] {
        ErrorLine(text: notice, tone: Palette.fog) { model.startNotices[id] = nil }
      }
      Composer(model: model)
      UsageStrip(model: model)
    }
    .frame(maxWidth: column.width)
    .padding(EdgeInsets(top: 8, leading: column.margin, bottom: 14, trailing: column.margin))
    .frame(maxWidth: .infinity, alignment: .leading)
  }
}

struct ErrorLine: View {
  let text: String
  var tone = Palette.red
  var opensSettings = false
  let close: () -> Void
  var body: some View {
    HStack(alignment: .top, spacing: 8) {
      Image(systemName: "exclamationmark.triangle").font(.system(size: 12))
      Text(text).font(Typeface.text(12.5)).textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
      if opensSettings { FolderAccessButton() }
      Button(action: close) { Image(systemName: "xmark").font(.system(size: 10, weight: .semibold)) }
        .buttonStyle(.tactile(.ghost)).tip("Close")
    }
    .foregroundStyle(tone)
  }
}

// What the task has used so far, quiet under the message box. Provider token
// units differ, so totals stay per provider; each role's detail opens above.
struct UsageStrip: View {
  let model: AppModel
  @State private var card = false
  @State private var open = false
  @State private var detailHeight: CGFloat = 560
  var body: some View {
    if let report = model.report, !report.tokens.isEmpty {
      Button { card.toggle() } label: {
        // This task's tokens, not the plan usage in the sidebar: per provider a dot, the
        // tokens it used and a ring for its fullest conversation. The card has the rest.
        HStack(spacing: 14) {
          ForEach(report.tokens, id: \.provider) { entry in
            // The same figure for every provider, the tokens it used, which every provider
            // reports; cost, which only some report, is in the card.
            let headline = "\(Self.short(Self.total(entry.tokens))) tokens"
            HStack(spacing: 5) {
              ProviderMark(provider: entry.provider, size: 6)
              Text(headline).foregroundStyle(Palette.ink)
              ContextRing(fill: Self.context(report, entry.provider)?.value)
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("\(ProviderDirectory.name(entry.provider)), \(headline)")
          }
        }
        .font(Typeface.text(11.5)).monospacedDigit()
        .padding(.horizontal, 6).frame(height: 22).contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.ghost, radius: 6))
      .hoverCard(isPresented: $card) {
        TaskUsageCard(report: report, model: model) {
          card = false
          open = true
        }
      }
      .popover(isPresented: $open, arrowEdge: .top) {
        // A long task scrolls past the cap; a short one keeps its own height.
        ScrollView {
          VStack(alignment: .leading, spacing: 12) {
            HStack {
              Text("Task usage").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
              Spacer()
              Button { open = false } label: {
                Image(systemName: "xmark").font(.system(size: 10, weight: .semibold)).frame(width: 22, height: 22)
              }
              .buttonStyle(.tactile(.ghost, radius: 6)).keyboardShortcut(.cancelAction)
              .accessibilityLabel("Close usage report")
            }
            Text("External service charges are not included.").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
            if let calls = report.calls, calls.total > 0 {
              HStack(spacing: 14) {
                UsageRow.pair("Calls", "\(calls.total)\(calls.incomplete ? " + unreported" : "")")
                UsageRow.pair("Lead", "\(calls.lead)")
                UsageRow.pair("Workers", "\(calls.worker)")
                UsageRow.pair("Repairs", "\(calls.repairs)")
                UsageRow.pair("Resumed", "\(Int((Double(calls.resumed) / Double(calls.total) * 100).rounded()))%")
              }
            }
            ForEach(report.rows) { row in
              UsageRow(row: row, account: model.taskAccountLabel(row.id.assigned), roleName: { model.roleLabel($0).name })
            }
          }
          .textSelection(.enabled).padding(16).frame(width: 480, alignment: .leading)
          .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { detailHeight = $0 }
        }
        .frame(width: 480, height: min(detailHeight, 560))
        .onExitCommand { open = false }
      }
      .padding(.leading, 6)
      .frame(maxWidth: .infinity, alignment: .leading)
      .accessibilityLabel("Task usage")
    }
  }
  // Input and output together: what the provider spent on this task.
  static func total(_ tokens: TaskUsageReport.Tokens) -> Int64? {
    guard let input = tokens.input_tokens else { return tokens.output_tokens }
    return input + (tokens.output_tokens ?? 0)
  }
  // The provider's fullest conversation at its latest request, and whose it is.
  // A provider that reports no context window has none.
  static func context(_ report: TaskUsageReport, _ provider: String) -> (value: Double, role: String)? {
    report.rows.filter { $0.id.assigned.provider == provider }
      .compactMap { row in row.context.map { ($0, row.id.role) } }
      .max { $0.0 < $1.0 }
  }
  static func plural(_ count: UInt64, _ noun: String) -> String { "\(count) \(noun)\(count == 1 ? "" : "s")" }
  // 418K, 1.2M: the strip only needs the size; the detail has exact counts.
  static func short(_ value: Int64?) -> String {
    value.map { $0.formatted(.number.notation(.compactName).precision(.significantDigits(1...3))) } ?? "–"
  }
}

// How full a conversation's context window is: a progress ring on a full track, as in
// other coding apps; red from 90%. The track tells it apart from the turning arc.
// Every provider has the ring; one that reports no context window, or has not
// answered yet, shows it dashed and empty, so the row reads the same everywhere.
private struct ContextRing: View {
  let fill: Double?
  var size: CGFloat = 12
  var body: some View {
    let label = fill.map { "Context \(Int(($0 * 100).rounded()))% full" } ?? "Context not reported"
    ZStack {
      if let fill {
        Circle().stroke(Palette.branch, lineWidth: 2.5)
        // Product decision: the context ring and gauge turn red from 90%.
        Circle().trim(from: 0, to: min(fill, 1))
          .stroke(fill >= 0.9 ? Palette.red : Palette.ink, style: StrokeStyle(lineWidth: 2.5, lineCap: .butt))
          .rotationEffect(.degrees(-90))
      } else {
        Circle().stroke(Palette.faint, style: StrokeStyle(lineWidth: 1, dash: [2, 2]))
      }
    }
    .frame(width: size, height: size)
    .tip(label)
    .accessibilityLabel(label)
  }
}

// The task's usage at a glance: per provider what it cost, its tokens, how full its
// fullest conversation is, and the roles that ran on it. Full report keeps every fact.
private struct TaskUsageCard: View {
  let report: TaskUsageReport
  let model: AppModel
  let full: () -> Void
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      ForEach(report.tokens, id: \.provider) { entry in
        provider(entry)
        Divider().overlay(Palette.rule)
      }
      HStack(spacing: 10) {
        if let calls = report.calls, calls.total > 0 {
          Text(UsageStrip.plural(calls.total, "call") + (calls.incomplete ? "+" : ""))
            .font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.fog)
        }
        Spacer()
        Button("Full report", action: full).buttonStyle(.tactile(.ghost))
          .font(Typeface.text(12, .medium)).foregroundStyle(Palette.ink)
      }
      .padding(.leading, 14).padding(.trailing, 8).padding(.vertical, 6)
    }
    .frame(width: 340)
    .background(Palette.sheet)
  }

  private func provider(_ entry: TaskUsageReport.ProviderTokens) -> some View {
    let meters = report.meters(provider: entry.provider)
    let rows = report.rows.filter { $0.id.assigned.provider == entry.provider }
    return VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 7) {
        ProviderMark(provider: entry.provider, size: 7)
        Text(ProviderDirectory.name(entry.provider)).font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        if let cost = TaskUsageReport.cost(meters) {
          Text(cost.short).font(Typeface.text(12.5, .semibold)).monospacedDigit().foregroundStyle(Palette.black)
        }
      }
      HStack(spacing: 14) {
        figure(UsageStrip.short(entry.tokens.input_tokens), "in")
        if let rate = TaskUsageReport.cacheRate(meters) { figure("\(Int((rate * 100).rounded()))%", "cached") }
        figure(UsageStrip.short(entry.tokens.output_tokens), "out")
        if entry.tokens.incomplete { Text("Some calls unreported").foregroundStyle(Palette.faint) }
      }
      .font(Typeface.text(11.5)).monospacedDigit()
      if let context = UsageStrip.context(report, entry.provider) {
        HStack(spacing: 10) {
          Text("Context").font(Typeface.text(11.5)).foregroundStyle(Palette.ink).frame(width: 52, alignment: .leading)
          UsageGauge(strands: [.init(value: context.value * 100, cap: nil, over: context.value >= 0.9)],
                     tint: context.value >= 0.9 ? Palette.red : Palette.ink, cells: 16, height: 6)
          Text("\(Int((context.value * 100).rounded()))%").font(Typeface.text(11.5)).monospacedDigit()
            .foregroundStyle(context.value >= 0.9 ? Palette.red : Palette.black).frame(width: 36, alignment: .trailing)
          Text(model.roleLabel(context.role).name).font(Typeface.text(11.5)).foregroundStyle(Palette.fog).lineLimit(1)
        }
      }
      // The roles that ran on this provider, the most tokens first.
      VStack(alignment: .leading, spacing: 4) {
        ForEach(rows.sorted { ($0.input ?? 0) > ($1.input ?? 0) }) { row in
          HStack(spacing: 8) {
            Text(model.roleLabel(row.id.role).name).foregroundStyle(Palette.ink).lineLimit(1)
            Text(row.id.reportedModel ?? row.id.assigned.model).foregroundStyle(Palette.fog).lineLimit(1)
            Spacer(minLength: 8)
            Text("\(Text(UsageStrip.short(row.input)).foregroundStyle(Palette.ink))\(Text(" in").foregroundColor(Palette.fog))")
          }
          .font(Typeface.text(11.5)).monospacedDigit()
        }
      }
      .padding(.top, 2)
    }
    .padding(.horizontal, 14).padding(.vertical, 12)
  }

  private func figure(_ value: String, _ unit: String) -> some View {
    Text("\(Text(value).foregroundColor(Palette.ink))\(Text(" " + unit).foregroundColor(Palette.fog))")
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
        Self.pair("Calls", row.callsLabel)
        Self.pair("Input", TaskUsageReport.count(row.input))
        Self.pair("Output", TaskUsageReport.count(row.output))
      }
      // Cache, cost and context at a glance; the lines below keep the detail.
      HStack(spacing: 14) {
        if let rate = row.cacheRate { Self.pair("Cached", "\(Int((rate * 100).rounded()))%") }
        if let cost = row.cost { Self.pair("Cost", cost.short) }
        if row.repairs > 0 { Self.pair("Repairs", "\(row.repairs)") }
        if let context = row.context {
          HStack(spacing: 6) {
            Text("Context").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
            UsageGauge(
              strands: [.init(value: context * 100, cap: nil, over: context >= 0.9)],
              tint: Palette.provider(row.id.assigned.provider), cells: 12, height: 5
            )
            .frame(width: 60)
            Text("\(Int((context * 100).rounded()))%").font(Typeface.text(11.5)).monospacedDigit()
              .foregroundStyle(Palette.black)
          }
        }
      }
      .padding(.leading, 14)
      Group {
        if let reported = row.id.reportedModel, reported != row.id.assigned.model {
          Text("Assigned \(row.id.assigned.model)")
        }
        Text("\(ProviderDirectory.name(row.id.assigned.provider)) \(row.id.assigned.product), \(row.id.billing.label), effort \(row.effortLabel)")
        Text("Requested speed \(row.id.speed?.label ?? "not reported")")
        if let bytes = row.sentBytes {
          Text("\(Product.name) sent \(bytes.formatted()) bytes in \(row.sentTurns) \(row.sentTurns == 1 ? "turn" : "turns")")
        }
        if row.speedObservations.isEmpty { Text("Applied speed can't be confirmed") }
        ForEach(Array(row.speedLines.enumerated()), id: \.offset) { _, line in
          let observation = line.observation
          Text("Applied speed \(observation.applied?.label ?? "unconfirmed")" + (line.requests > 1 ? " ×\(line.requests)" : "")
            + (observation.reason.map { ", \($0)" } ?? ""))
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
  static func pair(_ label: String, _ value: String) -> some View {
    HStack(spacing: 4) {
      Text(label).font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      Text(value).font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.black)
    }
  }
}

// Menu bar commands for the workspace window.
final class WorkspaceCommands {
  let newTask = PassthroughSubject<Void, Never>()
  let search = PassthroughSubject<Void, Never>()
  let toggleSidebar = PassthroughSubject<Void, Never>()
  let togglePane = PassthroughSubject<Void, Never>()
  let openSettings = PassthroughSubject<Void, Never>()
}

// A chip on its way from the thread to the panel.
private struct FileFlight {
  let id = UUID()
  let file: FileTouch
  let from: CGRect
  let tile: Int
  var to: CGRect?
  var landed = false
}
