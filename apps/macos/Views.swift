import AppKit
import Combine
import SwiftUI

struct WorkspaceView: View {
  @ObservedObject var model: AppModel
  @State private var newTask = false
  @State private var settingsOpen = false
  @State private var settingsPage: SettingsPage = .providers
  // Owned by the app so quitting can ask over this window too.
  @ObservedObject var modal: ModalCenter
  // ⌘N and ⌘K come from the menu bar, so they work on every screen and with
  // the sidebar hidden.
  var commands = WorkspaceCommands()
  // The panel per task, kept across launches: whether the user opened or
  // closed it (otherwise it opens by itself once a task has changed files),
  // its tiles and their open files.
  @AppStorage("paneMemory") private var paneMemoryData = Data()
  @State private var memories: [PaneMemory] = []
  @State private var pane = PaneLayout()
  @State private var restoring: [Int: PaneMemory.File] = [:]
  @State private var layoutSave: Task<Void, Never>?
  @State private var tileSizes: [Int: CGSize] = [:]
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
  @State private var tileFrames: [Int: CGRect] = [:]
  @State private var fileFlight: FileFlight?
  @State private var paneExpanded = false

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
  private static let column: CGFloat = 440
  private static let roomy: CGFloat = 256 + column + ReviewPane.defaultWidth + 2 * Elevation.margin
  private var sidebarShown: Bool {
    guard !sidebarHidden else { return false }
    guard width < Self.roomy, let id = model.selected, !newTask, !settingsOpen else {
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
        if width < Self.roomy, let id = model.selected { remember(id) { $0.open = false } }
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
      .onPreferenceChange(TileFrames.self) { tileFrames = $0 }
      .onChange(of: tileFrames) { _, _ in aim() }
      .overlay(alignment: .topLeading) {
        if let fileFlight {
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
      .environment(\.flights, flights)
      // Measure the window's offered width, before pane minimums affect layout.
      .onAppear { width = proxy.size.width }
      .onChange(of: proxy.size.width) { _, value in width = value }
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
      .onChange(of: model.selected.flatMap(stamp) == nil) { _, missing in if !missing { recall(model.selected) } }
      .onChange(of: model.control?.session) { _, _ in reopenFiles() }
      // Resizing tiles changes the layout on every step; save once it settles.
      .onChange(of: pane) { _, layout in
        guard let id = model.selected else { return }
        layoutSave?.cancel()
        layoutSave = Task { @MainActor in
          try? await Task.sleep(for: .milliseconds(400))
          guard !Task.isCancelled else { return }
          remember(id) { $0.layout = layout }
        }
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
      HStack(spacing: 0) {
        VStack(spacing: 0) {
          TaskHeader(
            model: model, paneOpen: paneBinding(id), title: title(id), project: project(id)
          ) { modal.confirmTrash(id, model: model) }
          TrunkView(
            items: model.trunk, inspect: model.inspect,
            account: { attempt in model.taskAccountLabel(attempt: attempt) },
            effort: { role, name in model.taskEffort(role: role, model: name) }, column: column(id),
            margin: margin(id),
            earlier: model.historyHasPrevious && model.firstSequence > 1
              ? { model.history(before: model.firstSequence) } : nil,
            earliest: model.firstSequence,
            decision: model.control?.question_options.isEmpty == false
              ? TrunkDecision(
                options: model.control?.question_options ?? [], root: model.workspace?.path,
                enabled: model.canAct, choose: model.answer)
              : nil,
            turn: ResponseCard.shows(model) ? AnyView(ResponseCard(model: model)) : nil)
            .id(id)
            .environment(\.openFile) { file, from in
              withAnimation(reduceMotion ? nil : Motion.ease) {
                pane.focusedTab = .files
                paneBinding(id).wrappedValue = true
              }
              model.openFile(atPath: file.path, tile: pane.focused)
              if let from, !reduceMotion { fly(file, from: from, to: pane.focused) }
            }
            .environment(\.paneSplit) { item, edge in
              withAnimation(reduceMotion ? nil : Motion.ease) { paneBinding(id).wrappedValue = true }
              var tile = pane.focused
              withAnimation(reduceMotion ? nil : Motion.spring) {
                tile = pane.place(at: pane.focused, edge, size: tileSizes[pane.focused])
              }
              model.open(item, tile: tile)
            }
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
          .frame(maxWidth: column(id))
          .padding(EdgeInsets(top: 8, leading: margin(id), bottom: 14, trailing: margin(id)))
          .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(minWidth: Self.column, maxWidth: .infinity)
        .onPaper(clip: false)
        // An expanded panel takes the conversation's place; the conversation keeps its layout underneath.
        .frame(width: expanded(id) ? 0 : nil).clipped()
        .opacity(expanded(id) ? 0 : 1).allowsHitTesting(!expanded(id)).accessibilityHidden(expanded(id))
        if paneBinding(id).wrappedValue {
          TaskPane(
            model: model, layout: $pane, tileSizes: $tileSizes, width: $paneWidth, reading: reading(id),
            room: room(id), expanded: $paneExpanded
          ) {
            withAnimation(Motion.ease) {
              paneBinding(id).wrappedValue = false
              paneExpanded = false
            }
          }
          .transition(.move(edge: .trailing))
        }
      }
    }
  }

  // The centre's width decides the column and its margins: the window less the sidebar and pane.
  private func center(_ id: Int64) -> CGFloat {
    let side = sidebarShown ? 256 : Sidebar.railWidth
    let pane: CGFloat =
      paneBinding(id).wrappedValue
      ? ReviewPane.shown(paneWidth, reading: reading(id), room: room(id)) + Elevation.margin : 0
    return width - side - pane - Elevation.margin
  }
  // The widest the pane may be while the conversation keeps its minimum column.
  private func room(_ id: Int64) -> CGFloat {
    width - (sidebarShown ? 256 : Sidebar.railWidth) - Self.column - 3 * Elevation.margin
  }
  private func expanded(_ id: Int64) -> Bool { paneExpanded && paneBinding(id).wrappedValue }
  private func column(_ id: Int64) -> CGFloat { TrunkView.column(for: center(id)) }
  private func margin(_ id: Int64) -> CGFloat { TrunkView.margin(for: center(id)) }
  // An open file widens the pane only while the conversation keeps its minimum column.
  private func reading(_ id: Int64) -> Bool {
    guard pane.tiles.contains(where: { $0.tab == .files && model.previews[$0.id] != nil }) else { return false }
    let side = sidebarShown ? 256 : Sidebar.railWidth
    return width - side - ReviewPane.readingWidth - 3 * Elevation.margin >= Self.column
  }
  private func project(_ id: Int64) -> String {
    if model.isChat(id) { return "" }
    let path = model.taskRows.first { $0.id == id }?.project ?? ""
    return model.projectName(path)
  }
  private func title(_ id: Int64) -> String {
    model.taskRows.first { $0.id == id }?.name ?? ""
  }
  private func paneBinding(_ id: Int64) -> Binding<Bool> {
    Binding(
      // In a narrow window the pane waits for the user, so opening a task
      // does not take the sidebar away.
      get: {
        saved(id)?.open ?? (!(model.changes?.files.isEmpty ?? true) && width >= Self.roomy)
      },
      set: { value in remember(id) { $0.open = value } })
  }
  private func stamp(_ id: Int64) -> UInt64? {
    model.taskRows.first { $0.id == id }.map { PaneMemory.stamp(request: $0.request, workspace: $0.workspace) }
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
  // The clicked chip lifts and flies to the tile its file opens in, then fades
  // as the file arrives. A panel that is still opening is aimed at once it has
  // laid the tile out, and a tile that moves as the panel widens is followed.
  private func fly(_ file: FileTouch, from: CGRect, to tile: Int) {
    let flight = FileFlight(file: file, from: from, tile: tile)
    fileFlight = flight
    aim()
    Task { @MainActor in
      try? await Task.sleep(for: .seconds(1))
      if fileFlight?.id == flight.id && fileFlight?.to == nil { fileFlight = nil }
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
    Task { @MainActor in
      try? await Task.sleep(for: .seconds(Motion.slow))
      guard fileFlight?.id == flight.id else { return }
      withAnimation(Motion.ease) { fileFlight?.landed = true }
      try? await Task.sleep(for: .seconds(Motion.standard))
      if fileFlight?.id == flight.id { fileFlight = nil }
    }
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

private struct ErrorLine: View {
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
private struct UsageStrip: View {
  @ObservedObject var model: AppModel
  @State private var open = false
  @State private var detailHeight: CGFloat = 560
  var body: some View {
    if let report = model.report, !report.tokens.isEmpty {
      Button { open.toggle() } label: {
        // One row per provider, its figures in aligned columns; calls cover the whole task.
        VStack(alignment: .leading, spacing: 3) {
        Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 3) {
          ForEach(report.tokens, id: \.provider) { entry in
            let meters = report.meters(provider: entry.provider)
            GridRow {
              HStack(spacing: 6) {
                ProviderMark(provider: entry.provider, size: 6)
                Text(ProviderDirectory.name(entry.provider)).foregroundStyle(Palette.ink)
              }
              Text("\(Self.short(entry.tokens.input_tokens)) in")
                .rolling(entry.tokens.input_tokens.map(Double.init)).gridColumnAlignment(.trailing)
              Text(TaskUsageReport.cacheRate(meters).map { "\(Int(($0 * 100).rounded()))% cached" } ?? "")
                .gridColumnAlignment(.trailing)
              Text("\(Self.short(entry.tokens.output_tokens)) out")
                .rolling(entry.tokens.output_tokens.map(Double.init)).gridColumnAlignment(.trailing)
              Text(TaskUsageReport.cost(meters)?.short ?? "").foregroundStyle(Palette.ink)
                .gridColumnAlignment(.trailing)
              if entry.tokens.incomplete {
                Image(systemName: "questionmark.circle").font(.system(size: 10)).foregroundStyle(Palette.faint)
                  .tip("Some calls did not report tokens")
              }
            }
          }
        }
        if let calls = report.calls, calls.total > 0 {
          Text(Self.plural(calls.total, "call") + (calls.incomplete ? "+" : ""))
            .rolling(Double(calls.total)).foregroundStyle(Palette.faint)
        }
        }
        .font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.fog)
        .padding(.horizontal, 6).padding(.vertical, 4).contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.ghost, radius: 6))
      .tip("Tokens this task used. Click for each role")
      .popover(isPresented: $open, arrowEdge: .top) {
        // A long task scrolls past the cap; a short one keeps its own height.
        ScrollView {
          VStack(alignment: .leading, spacing: 12) {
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
      }
      .padding(.leading, 6)
      .frame(maxWidth: .infinity, alignment: .leading)
      .accessibilityLabel("Task usage")
    }
  }
  static func plural(_ count: UInt64, _ noun: String) -> String { "\(count) \(noun)\(count == 1 ? "" : "s")" }
  // 418K, 1.2M: the strip only needs the size; the detail has exact counts.
  static func short(_ value: Int64?) -> String {
    value.map { $0.formatted(.number.notation(.compactName).precision(.significantDigits(1...3))) } ?? "–"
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
          Text("Bremen sent \(bytes.formatted()) bytes in \(row.sentTurns) \(row.sentTurns == 1 ? "turn" : "turns")")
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
@MainActor final class WorkspaceCommands {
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
