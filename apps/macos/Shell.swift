import AppKit
import SwiftUI

// Task window frame: the sidebar (256) on the paper, then the center and the changes pane as sheets.

// MARK: Sidebar

struct Sidebar: View {
  @ObservedObject var model: AppModel
  var settingsOpen = false
  var settingsPage: SettingsPage = .providers
  // Set by ⌘K, which lives on the window so it works while the sidebar is hidden.
  @Binding var searchRequested: Bool
  let newTask: () -> Void
  let openSettings: (SettingsPage) -> Void
  var closeSettings: () -> Void = {}
  var opened: () -> Void = {}
  // Collapsed, the sidebar keeps a rail wide enough for the traffic lights and the gap before the sheet.
  var compact = false
  var toggle: () -> Void = {}
  // A new task that starts in the given project, or without a folder.
  var newTaskIn: (String) -> Void = { _ in }
  var newChat: () -> Void = {}
  // In full screen the traffic lights are gone; the toggle takes their place.
  var fullScreen = false
  // Search from the rail opens the full sidebar first.
  var search: () -> Void = {}
  @AppStorage("seenActivity") private var seenData = Data()
  @AppStorage("foldedProjects") private var foldedData = Data()
  @State private var usageOpen = false
  @State private var searching = false
  @State private var query = ""
  @FocusState private var searchFocused: Bool
  @Namespace private var selection
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    Group {
      if compact { rail } else { full }
    }
    .padding(.top, Elevation.margin)
    .frame(width: compact ? Self.railWidth : 256)
    .background(Palette.paper)
    .onChange(of: searchRequested, initial: true) { _, requested in
      guard requested, !compact else { return }
      searchRequested = false
      if settingsOpen { closeSettings() }
      startSearch()
    }
  }
  static let railWidth: CGFloat = 84

  // Settings in the top row, beside the sidebar toggle. A storage problem marks it.
  private var settingsButton: some View {
    FootButton(
      symbol: "gearshape", label: "Settings",
      help: model.storage?.error == nil ? "Settings, ⌘," : "Settings, ⌘,\n" + model.storageHelp,
      selected: settingsOpen, alert: model.storage?.error != nil
    ) {
      if settingsOpen { closeSettings() } else { openSettings(.providers) }
    }
  }

  // Search beside settings; the field opens under New task.
  private var searchButton: some View {
    FootButton(symbol: "magnifyingglass", label: "Search", help: "Search, ⌘K", selected: searching) {
      if settingsOpen { closeSettings() }
      if searching { endSearch() } else { startSearch() }
    }
  }

  // The settings list that replaces the tasks while settings are open.
  private var settingsNav: some View {
    VStack(alignment: .leading, spacing: 1) {
      NavRow(symbol: "chevron.left", title: "Back", action: closeSettings)
      Rectangle().fill(Palette.rule).frame(height: 1).padding(.horizontal, 10).padding(.vertical, 6)
      ForEach(SettingsPage.allCases, id: \.self) { page in
        NavRow(symbol: page.symbol, title: page.title, selected: settingsPage == page) { openSettings(page) }
      }
      Spacer(minLength: 0)
    }
    .padding(.horizontal, 8).padding(.top, 4).padding(.bottom, 8)
  }

  private var full: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 2) {
        if fullScreen {
          SidebarToggle(hidden: false, toggle: toggle)
          searchButton
          settingsButton
          Spacer()
        } else {
          Spacer()  // traffic lights on the left
          searchButton
          settingsButton
          SidebarToggle(hidden: false, toggle: toggle)
        }
      }
      .padding(.horizontal, 10).frame(height: Toolbar.height)
      .background(TitlebarBackground())
      if settingsOpen {
        settingsNav
      } else {
        VStack(alignment: .leading, spacing: 1) {
          NavRow(symbol: "plus", title: "New task", key: "⌘N", action: newTask)
            .disabled(!model.opened || model.closing)
          if searching { searchField }
        }
        .padding(.horizontal, 8).padding(.top, 4).padding(.bottom, 6)
        if !model.activeUsage.isEmpty {
          Button {
            usageOpen.toggle()
          } label: {
            UsageMeters(model: model).contentShape(Rectangle())
          }
          .buttonStyle(.tactile(.row, radius: 10))
          .help("Each provider's most-used window. Click for all windows and resets")
          .popover(isPresented: $usageOpen, arrowEdge: .trailing) {
            UsagePopover(model: model) {
              usageOpen = false
              openSettings(.providers)
            }
          }
          .padding(.horizontal, 8).padding(.top, 4)
        }
        ScrollView {
          LazyVStack(alignment: .leading, spacing: 1) {
            ForEach(projects, id: \.self) { project in
              let tasks = rows.filter { $0.project == project }
              ProjectHeader(
                path: project, name: model.projectName(project), count: tasks.count, folded: folded(project),
                fold: { toggleFold(project) }, newTask: { newTaskIn(project) },
                rename: { model.renameProject(project, to: $0) },
                hide: { model.setProjectHidden(project, true) }
              )
              .disabled(model.closing || model.busy)
              ForEach(folded(project) ? [] : tasks) { task in
                TaskRowView(
                  task: task, selected: model.selected == task.id, unread: unread(task),
                  live: model.selected == task.id ? running : nil, place: model.place(task), selection: selection
                ) {
                  markSeen(task)
                  opened()
                  model.openTask(task.id, prepare: !task.prepared)
                }
                .disabled(model.busy || model.closing)
              }
            }
            if !chats.isEmpty {
              ProjectHeader(
                path: nil, name: "Chats", count: chats.count, folded: folded(Self.chatsKey),
                fold: { toggleFold(Self.chatsKey) }, newTask: newChat
              )
              .disabled(model.closing || model.busy)
              ForEach(folded(Self.chatsKey) ? [] : chats) { task in
                TaskRowView(
                  task: task, selected: model.selected == task.id, unread: unread(task),
                  live: model.selected == task.id ? running : nil, selection: selection
                ) {
                  markSeen(task)
                  opened()
                  model.openTask(task.id, prepare: !task.prepared)
                }
                .disabled(model.busy || model.closing)
              }
            }
            hiddenRow
            olderRow
            if searching && !query.isEmpty && rows.isEmpty {
              Text("No tasks match ‘\(query)’")
                .font(Typeface.text(12)).foregroundStyle(Palette.fog)
                .padding(.horizontal, 18).padding(.top, 12)
            }
          }
          // The selection slides to the row the user picked.
          .animation(reduceMotion ? nil : Motion.spring, value: model.selected)
          .padding(.bottom, 8)
        }
      }
    }
  }

  // The collapsed sidebar: navigation and usage.
  private var rail: some View {
    VStack(spacing: 2) {
      // The traffic lights; in full screen, room that centers the 28pt toggle in the top
      // row, less the stack's 2pt spacing.
      Color.clear.frame(height: fullScreen ? (Toolbar.height - 28) / 2 - 2 : Toolbar.height)
        .background(TitlebarBackground())
      SidebarToggle(hidden: true, toggle: toggle).padding(.bottom, 4)
      RailButton(symbol: "plus", label: "New task", key: "⌘N", action: newTask)
        .disabled(!model.opened || model.closing)
      RailButton(symbol: "magnifyingglass", label: "Search", key: "⌘K", action: search)
      RailButton(symbol: "gearshape", label: "Settings", key: "⌘,", selected: settingsOpen) {
        if settingsOpen { closeSettings() } else { openSettings(.providers) }
      }
      if !model.activeUsage.isEmpty { railUsage.padding(.top, 8) }
      // Status marks alone can't tell tasks apart; the full sidebar and ⌘K do that.
      Spacer(minLength: 0)
    }
    .frame(maxWidth: .infinity)
  }

  // One line per provider: its busiest window's percentage, red over the cap.
  private var railUsage: some View {
    Button {
      usageOpen.toggle()
    } label: {
      VStack(spacing: 4) {
        ForEach(model.activeUsage, id: \.key) { usage in
          if let top = model.busiest(usage) {
            HStack(spacing: 4) {
              ProviderMark(provider: usage.provider, size: 6)
              Text(top.window.used_percent.map { "\(Int($0.rounded()))%" } ?? "–")
                .rolling(top.window.used_percent)
            }
            .font(Typeface.text(11)).monospacedDigit().foregroundStyle(top.over ? Palette.red : Palette.fog)
          }
        }
      }
      .padding(.vertical, 6).frame(width: 60).contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 8))
    .tip(usageSummary + "\nClick for all windows and resets")
    .accessibilityLabel("Usage, " + usageSummary)
    .popover(isPresented: $usageOpen, arrowEdge: .trailing) {
      UsagePopover(model: model) {
        usageOpen = false
        openSettings(.providers)
      }
    }
  }
  private var usageSummary: String {
    model.activeUsage.compactMap { usage in
      model.busiest(usage).map { top in
        "\(model.usageName(usage)) \(UsageWindowLabel.text(top.window)) "
          + (top.window.used_percent.map { "\(Int($0.rounded()))%" } ?? "Unknown")
          + (top.over ? " over cap" : "")
      }
    }.joined(separator: ", ")
  }

  private var searchField: some View {
    HStack(spacing: 10) {
      Image(systemName: "magnifyingglass").font(.system(size: 13)).frame(width: 15)
        .foregroundStyle(Palette.ink)
      TextField("Task title", text: $query)
        .textFieldStyle(.plain).font(Typeface.text(13)).foregroundStyle(Palette.black)
        .focused($searchFocused)
        .onExitCommand(perform: endSearch)
        .onChange(of: searchFocused) { _, focused in if !focused && query.isEmpty { endSearch() } }
      Button(action: endSearch) {
        Image(systemName: "xmark").font(.system(size: 10, weight: .semibold)).frame(width: 18, height: 18)
      }
      .buttonStyle(.tactile(.ghost)).foregroundStyle(Palette.fog)
      .help("Close search").accessibilityLabel("Close search")
    }
    .padding(.horizontal, 10).frame(height: 30)
    .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.rule))
  }
  private func startSearch() {
    searching = true
    searchFocused = true
  }
  private func endSearch() {
    query = ""
    searching = false
    searchFocused = false
  }

  private var rows: [TaskRow] {
    let needle = query.trimmingCharacters(in: .whitespaces)
    guard searching, !needle.isEmpty else { return model.taskRows }
    return model.taskRows.filter { TaskRowView.title($0).localizedCaseInsensitiveContains(needle) }
  }
  // Hidden projects leave the sidebar; their tasks and history stay.
  private var projects: [String] {
    var seen: [String] = []
    for task in rows
    where !model.isChat(task.id) && !seen.contains(task.project) && !model.projectHidden(task.project) {
      seen.append(task.project)
    }
    return seen
  }
  private var hiddenProjects: [String] {
    var seen: [String] = []
    for task in model.taskRows
    where !model.isChat(task.id) && !seen.contains(task.project) && model.projectHidden(task.project) {
      seen.append(task.project)
    }
    return seen
  }
  // Tasks started without a folder, after the projects.
  private var chats: [TaskRow] { rows.filter { model.isChat($0.id) } }
  // Folding shares the project set; no folder path can be this key.
  private static let chatsKey = "chats"
  // Home sends the newest 50; older ones come a page at a time, and search
  // covers only what is loaded.
  @ViewBuilder private var olderRow: some View {
    if model.hasOlderTasks {
      Button(action: model.loadOlderTasks) {
        Text(model.older.loading ? "Loading…" : "Show older tasks")
          .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
          .padding(.horizontal, 8).frame(height: 24).contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.ghost, radius: 6))
      .disabled(model.older.loading || model.closing)
      .padding(.leading, 10).padding(.top, 10)
    }
  }
  // One quiet row brings a hidden project back.
  @ViewBuilder private var hiddenRow: some View {
    if !hiddenProjects.isEmpty && !searching {
      Menu {
        ForEach(hiddenProjects, id: \.self) { project in
          Button("Show \(model.projectName(project))") { model.setProjectHidden(project, false) }
        }
      } label: {
        Text("\(hiddenProjects.count) hidden projects").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      }
      .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
      .padding(.horizontal, 18).padding(.top, 14)
      .disabled(model.busy || model.closing)
    }
  }
  // The open task's running role and what it is doing, from its trunk.
  private var running: (symbol: RoleSymbol, text: String)? {
    for item in model.trunk.reversed() {
      if case .branch(let branch) = item, branch.state == .now, let label = branch.liveLabel {
        return (branch.symbol, label)
      }
    }
    return nil
  }
  // Folded projects show only their header; a search shows every match.
  private func folded(_ project: String) -> Bool {
    !searching && ((try? JSONDecoder().decode(Set<String>.self, from: foldedData)) ?? []).contains(project)
  }
  private func toggleFold(_ project: String) {
    var set = (try? JSONDecoder().decode(Set<String>.self, from: foldedData)) ?? []
    if set.contains(project) { set.remove(project) } else { set.insert(project) }
    withAnimation(reduceMotion ? nil : Motion.ease) {
      if let data = try? JSONEncoder().encode(set) { foldedData = data }
    }
  }
  // Unread: a finished task or one waiting for the user, with activity after the last visit.
  private var seen: [String: Int64] {
    (try? JSONDecoder().decode([String: Int64].self, from: seenData)) ?? [:]
  }
  private func unread(_ task: TaskRow) -> Bool {
    guard let status = task.status, status.kind == .done || status.kind == .responseNeeded,
      let activity = task.last_activity_ms, model.selected != task.id
    else { return false }
    return activity > (seen[String(task.id)] ?? 0)
  }
  private func markSeen(_ task: TaskRow) {
    var map = seen
    map[String(task.id)] = task.last_activity_ms ?? Int64(Date().timeIntervalSince1970 * 1000)
    if let data = try? JSONEncoder().encode(map) { seenData = data }
  }
}

private struct NavRow: View {
  let symbol: String
  let title: String
  var key: String? = nil
  var selected = false
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      HStack(spacing: 10) {
        Image(systemName: symbol).font(.system(size: 13)).frame(width: 15)
        Text(title).font(Typeface.text(13, selected ? .semibold : .regular))
        Spacer()
        if let key { Text(key).font(Typeface.text(11.5)).foregroundStyle(Palette.fog) }
      }
      .foregroundStyle(selected ? Palette.black : Palette.ink).padding(.horizontal, 10).frame(height: 30)
      .background { if selected { RoundedRectangle(cornerRadius: 7).fill(Palette.sheet).elevation(.card) } }
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 7))
    .accessibilityAddTraits(selected ? .isSelected : [])
  }
}

private struct FootButton: View {
  let symbol: String
  let label: String
  let help: String
  var selected = false
  var alert = false
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      Image(systemName: symbol).font(.system(size: 13))
        .foregroundStyle(selected ? Palette.black : Palette.fog)
        .frame(width: 28, height: 28)
        .background { if selected { RoundedRectangle(cornerRadius: 7).fill(Palette.sheet).elevation(.card) } }
        .overlay(alignment: .topTrailing) {
          if alert { Circle().fill(Palette.red).frame(width: 6, height: 6).offset(x: -5, y: 5) }
        }
        .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.ghost, radius: 7))
    .help(help)
    .accessibilityLabel(alert ? "\(label), storage check failed" : label)
    .accessibilityAddTraits(selected ? .isSelected : [])
  }
}

private struct RailButton: View {
  let symbol: String
  let label: String
  var key: String? = nil
  var selected = false
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      Image(systemName: symbol).font(.system(size: 14))
        .foregroundStyle(selected ? Palette.black : Palette.ink)
        .frame(width: 40, height: 32)
        .background { if selected { RoundedRectangle(cornerRadius: 8).fill(Palette.sheet).elevation(.card) } }
        .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 8))
    .tip(key.map { "\(label), \($0)" } ?? label)
    .accessibilityLabel(label)
    .accessibilityAddTraits(selected ? .isSelected : [])
  }
}

// A project in the sidebar: fold its tasks, start another task in it, rename
// it in place, hide it or reveal its folder. The full path is the tooltip.
// A project's header, or the Chats header when path is nil.
private struct ProjectHeader: View {
  let path: String?
  let name: String
  let count: Int
  let folded: Bool
  let fold: () -> Void
  let newTask: () -> Void
  // nil clears the name back to the folder's.
  var rename: (String?) -> Void = { _ in }
  var hide: () -> Void = {}
  @State private var hovering = false
  @State private var editing = false
  @State private var draft = ""
  @FocusState private var focused: Bool
  var body: some View {
    HStack(spacing: 4) {
      if editing {
        TextField(folder, text: $draft)
          .textFieldStyle(.plain).font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
          .focused($focused)
          .onSubmit(save)
          .onExitCommand { editing = false }
          .onChange(of: focused) { _, now in if !now && editing { save() } }
          .padding(.horizontal, 8).frame(height: 26)
          .background(RoundedRectangle(cornerRadius: 6).fill(Palette.sheet))
          .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
          .accessibilityLabel("Project name")
      } else {
        Button(action: fold) {
          HStack(spacing: 6) {
            Image(systemName: "chevron.right").font(.system(size: 8, weight: .bold))
              .foregroundStyle(Palette.fog).rotationEffect(.degrees(folded ? 0 : 90))
            Text(name).font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.fog).lineLimit(1)
            Text("\(count)").font(Typeface.text(10.5)).monospacedDigit().foregroundStyle(Palette.fog)
            Spacer(minLength: 0)
          }
          .frame(height: 26).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .tip(path ?? "Tasks without a project folder")
        .accessibilityLabel("\(name), \(count) tasks, " + (folded ? "collapsed" : "expanded"))
        Group {
          Button(action: newTask) {
            Image(systemName: "plus").font(.system(size: 11, weight: .medium)).frame(width: 22, height: 22)
          }
          .buttonStyle(.tactile(.ghost, radius: 6)).tip(newTaskLabel).accessibilityLabel(newTaskLabel)
          if let path {
          Menu {
            Button("Rename…") {
              draft = name
              editing = true
              focused = true
            }
            Button("Show in Finder") {
              NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
            }
            Divider()
            Button("Hide from list", action: hide)
          } label: {
            Image(systemName: "ellipsis").font(.system(size: 11)).frame(width: 22, height: 22)
          }
          .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
          .accessibilityLabel("\(name) menu")
          }
        }
        .foregroundStyle(Palette.fog)
        .opacity(hovering ? 1 : 0).allowsHitTesting(hovering)
      }
    }
    .padding(.leading, 12).padding(.trailing, 14).padding(.top, 10)
    .onHover { hovering = $0 }
  }
  private var folder: String { ((path ?? "") as NSString).lastPathComponent }
  private var newTaskLabel: String { path == nil ? "New chat" : "New task in \(name)" }
  private func save() {
    editing = false
    let trimmed = draft.trimmingCharacters(in: .whitespacesAndNewlines)
    guard trimmed != name else { return }
    rename(trimmed.isEmpty || trimmed == folder ? nil : trimmed)
  }
}

// One line: the request and its mark. Opening the task shows the rest.
struct TaskRowView: View {
  let task: TaskRow
  let selected: Bool
  let unread: Bool
  let live: (symbol: RoleSymbol, text: String)?
  // Where it works and what it opened; nil for chats and folder tasks.
  var place: TaskPlace? = nil
  let selection: Namespace.ID
  let open: () -> Void
  var body: some View {
    Button(action: open) {
      HStack(spacing: 10) {
        StatusIcon(status: task.status).frame(width: 16, height: 18)
        Text(Self.title(task)).font(Typeface.text(13, unread ? .semibold : .regular))
          .foregroundStyle(muted ? Palette.fog : (unread ? Palette.black : Palette.ink))
          .lineLimit(1).truncationMode(.tail)
        Spacer(minLength: 0)
        if let place { PlaceMark(title: Self.title(task), place: place) }
      }
      .padding(.horizontal, 10).padding(.vertical, 6)
      .background {
        if selected {
          // The open task lifts off the paper like the sheet it opened.
          RoundedRectangle(cornerRadius: 9).fill(Palette.sheet).elevation(.card)
            .matchedGeometryEffect(id: "selected-task", in: selection)
        }
      }
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 9))
    .padding(.horizontal, 8)
    .accessibilityLabel(
      "\(Self.title(task)), \(StatusIcon.label(task.status)), \(liveText)\(unread ? ", unread" : "")")
  }

  static func title(_ task: TaskRow) -> String {
    task.request.split(separator: "\n").first.map(String.init) ?? task.request
  }
  private var muted: Bool { task.status?.reason == .interrupted }

  // Only facts the status carries; a question shows its own text.
  private var liveText: String {
    guard let status = task.status else { return "Not started" }
    if status.kind == .running, let live { return live.text }
    switch (status.kind, status.reason) {
    case (.responseNeeded, .question):
      return status.detail.map { "Question: " + $0.replacingOccurrences(of: "\n", with: " ") } ?? "Answer the question"
    case (.responseNeeded, .limit): return "Choose how to continue at the limit"
    case (.responseNeeded, .approval): return "Waiting for approval"
    case (.responseNeeded, _): return "Confirm the previous run stopped"
    case (.waiting, _):
      return status.resets_ms.map { "Continues after the \(Stamp.time($0)) reset" } ?? "Waiting for reset"
    case (.done, .pullRequestOpen): return place?.lead.map { "PR #\($0.number) open" } ?? "PR open"
    case (.stopped, .error): return "Stopped on an error"
    default: return StatusIcon.label(status)
    }
  }
}

// Where a task works and the pull requests it opened, oldest first.
struct TaskPlace: Equatable {
  let project: String
  let branch: String?
  let base: String?
  let pullRequests: [TaskPullRequest]
  // The one the row names: open first, then unknown, merged, closed; newest within each.
  var lead: TaskPullRequest? {
    pullRequests.enumerated().max { a, b in
      (Self.rank(a.element.state), a.offset) < (Self.rank(b.element.state), b.offset)
    }?.element
  }
  private static func rank(_ state: TaskPullRequest.State?) -> Int {
    switch state {
    case .open: 3
    case nil: 2
    case .merged: 1
    case .closed: 0
    }
  }
}

// The row's last mark: the lead pull request's number, or the branch glyph for a
// worktree without one. Resting on it opens the place card.
private struct PlaceMark: View {
  let title: String
  let place: TaskPlace
  @State private var hovering = false
  @State private var shown = false
  var body: some View {
    Group {
      if let lead = place.lead {
        Text("#\(lead.number)").font(Typeface.text(11.5)).monospacedDigit()
      } else {
        Image(systemName: "arrow.triangle.branch").font(.system(size: 10.5))
      }
    }
    .foregroundStyle(Palette.fog)
    .frame(minWidth: 16, minHeight: 18).contentShape(Rectangle())
    .onHover { hovering = $0 }
    .task(id: hovering) {
      guard hovering else { return shown = false }
      try? await Task.sleep(for: .milliseconds(350))
      if !Task.isCancelled { shown = true }
    }
    .popover(isPresented: $shown, arrowEdge: .trailing) { PlaceCard(title: title, place: place) }
    .accessibilityHidden(true)
  }
}

// The task's project, branch and every pull request, newest first.
struct PlaceCard: View {
  let title: String
  let place: TaskPlace
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      Text(title).font(Typeface.text(13, .semibold)).foregroundStyle(Palette.black)
        .lineLimit(2).fixedSize(horizontal: false, vertical: true)
      VStack(alignment: .leading, spacing: 5) {
        line("folder") { Text(place.project).font(Typeface.text(12)).foregroundStyle(Palette.ink) }
        if let branch = place.branch {
          line("arrow.triangle.branch") {
            Text(branch).foregroundStyle(Palette.ink).lineLimit(1).truncationMode(.middle)
            if let base = place.base { Text("→ \(base)").foregroundStyle(Palette.fog).fixedSize() }
          }
          .font(Typeface.mono(11.5))
        }
      }
      if !place.pullRequests.isEmpty {
        Rectangle().fill(Palette.rule).frame(height: 1)
        VStack(alignment: .leading, spacing: 9) {
          ForEach(place.pullRequests.reversed(), id: \.number) { pullRequest($0) }
        }
      }
    }
    .padding(14).frame(width: 300, alignment: .leading)
  }
  private func line<Content: View>(_ symbol: String, @ViewBuilder _ content: () -> Content) -> some View {
    HStack(spacing: 7) {
      Image(systemName: symbol).font(.system(size: 10.5)).foregroundStyle(Palette.fog).frame(width: 14)
      content()
    }
  }
  private func pullRequest(_ pr: TaskPullRequest) -> some View {
    VStack(alignment: .leading, spacing: 2) {
      HStack(spacing: 6) {
        Text("#\(pr.number)").foregroundStyle(Palette.fog).monospacedDigit()
        Text(pr.title ?? "Pull request").foregroundStyle(Palette.black).lineLimit(1)
      }
      .font(Typeface.text(12.5))
      HStack(spacing: 6) {
        if let state = pr.state { Text(state.rawValue.capitalized).foregroundStyle(Palette.fog) }
        if let added = pr.additions { Text("+\(added)").foregroundStyle(Palette.added) }
        if let deleted = pr.deletions { Text("−\(deleted)").foregroundStyle(Palette.red) }
      }
      .font(Typeface.text(11.5)).monospacedDigit().padding(.leading, 1)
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
  // A mark only when there is something to look at: an arc while work moves,
  // amber for the user's turn, a red triangle for an error. Finished, stopped and
  // waiting tasks show none; the tip says which, and an unseen result is bold.
  @ViewBuilder private var glyph: some View {
    switch status?.kind {
    case .running, .stopping: Spinner()
    case .responseNeeded: TurnDot()
    case .stopped where status?.reason == .error: ProblemMark()
    default: Color.clear.frame(width: 8, height: 8)
    }
  }
  static func label(_ status: TaskStatus?) -> String {
    switch (status?.kind, status?.reason) {
    case (.running, _): "Running"
    case (.stopping, _): "Stopping"
    case (.responseNeeded, .question): "Question"
    case (.responseNeeded, .limit): "Limit choice"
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
  // Short labels everywhere: 5h, 7d.
  static func text(_ window: ProviderUsage.Window) -> String {
    text(minutes: window.duration_minutes, fallback: window.window)
  }
  static func text(minutes: Int64?, fallback: String) -> String {
    // Claude reports its usage credits as a window without a duration.
    guard let minutes, minutes > 0 else { return fallback == "extra_usage" ? "Credits" : fallback }
    return minutes % 1440 == 0 ? "\(minutes / 1440)d" : "\(max(1, minutes / 60))h"
  }
}

enum ProviderName {
  static func text(_ id: String) -> String {
    switch id {
    case "anthropic", "claude": "Claude"
    case "openai", "codex": "Codex"
    case "google", "gemini", "antigravity": "Antigravity"
    default: id
    }
  }
}

extension ProviderUsage {
  var key: String { provider + "/" + account }
}

// Formatters are built once; rows and cards call these on every redraw.
@MainActor enum Stamp {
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
  // The open task's workspace fills in what its row doesn't carry yet.
  func place(_ task: TaskRow) -> TaskPlace? {
    let open = selected == task.id ? workspace : nil
    let worktree = open?.mode == .gitWorktree
    let branch = task.branch ?? (worktree ? open?.branch : nil)
    var pullRequests = task.pull_requests ?? []
    if pullRequests.isEmpty, let url = task.status?.pull_request_url,
      let number = url.split(separator: "/").last.flatMap({ Int($0) })
    {
      pullRequests = [TaskPullRequest(number: number, url: url, state: nil)]
    }
    guard branch != nil || !pullRequests.isEmpty else { return nil }
    return TaskPlace(
      project: projectName(task.project), branch: branch,
      base: task.base_branch ?? (worktree ? open?.base_branch : nil), pullRequests: pullRequests)
  }

  // The name a project goes by: the user's, else its folder's.
  func projectName(_ path: String) -> String {
    home?.project_preferences[path]?.display_name ?? (path as NSString).lastPathComponent
  }
  func projectHidden(_ path: String) -> Bool { home?.project_preferences[path]?.hidden ?? false }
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
    (home?.clients ?? []).filter { ProviderID.usage($0.provider) == provider && $0.account != nil }
  }
  // The name a user gave an account; the CLI's own login has none.
  func accountLabel(provider: String, account: String) -> String {
    home?.clients.first { ProviderID.usage($0.provider) == provider && $0.account == account }?.label
      ?? "Default"
  }
  // With one account, a provider's name is enough; with more, the account name says which.
  func usageName(_ usage: ProviderUsage) -> String {
    accounts(of: usage.provider).count > 1
      ? accountLabel(provider: usage.provider, account: usage.account) : ProviderName.text(usage.provider)
  }
  // The window closest to its limit, shown where there is room for one per provider.
  func busiest(_ usage: ProviderUsage) -> (window: ProviderUsage.Window, over: Bool)? {
    guard let top = usage.windows.max(by: { ($0.used_percent ?? -1) < ($1.used_percent ?? -1) })
    else { return nil }
    let over = top.used_percent.flatMap { used in
      cap(provider: usage.provider, account: usage.account, window: top.window).map { used >= $0 }
    } ?? false
    return (top, over)
  }
}

private struct UsageMeters: View {
  @ObservedObject var model: AppModel
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      Text("Usage").font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.fog)
      ForEach(model.activeUsage, id: \.key) { usage in
        if let (top, over) = model.busiest(usage) {
          HStack(spacing: 8) {
            ProviderMark(provider: usage.provider, size: 7)
            Text(model.usageName(usage)).font(Typeface.text(12)).foregroundStyle(Palette.ink)
              .frame(width: 70, alignment: .leading).lineLimit(1)
            Meter(value: top.used_percent, cap: model.cap(provider: usage.provider, account: usage.account, window: top.window), over: over)
              .frame(height: 4)
            HStack(spacing: 3) {
              Text(UsageWindowLabel.text(top))
              Text(top.used_percent.map { "\(Int($0.rounded()))%" } ?? "–").rolling(top.used_percent)
            }
            .font(Typeface.text(11)).monospacedDigit().foregroundStyle(over ? Palette.red : Palette.fog)
            .frame(width: 54, alignment: .trailing)
          }
        }
      }
    }
    .padding(.horizontal, 10).padding(.vertical, 8)
  }
}

private struct Meter: View {
  let value: Double?
  let cap: Double?
  let over: Bool
  // Crossing the cap makes the bar glow red once.
  @State private var wash = 0.0
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var body: some View {
    GeometryReader { geometry in
      ZStack(alignment: .leading) {
        Capsule().fill(Palette.soft)
        if let value {
          Capsule().fill(over ? Palette.red : Palette.meter)
            .frame(width: geometry.size.width * min(1, max(0, value / 100)))
            .shadow(color: Palette.red.opacity(0.7 * wash), radius: 5)
            .animation(reduceMotion ? nil : Motion.ease, value: value)
        }
        if let cap {
          Rectangle().fill(Palette.ink.opacity(0.55)).frame(width: 1.5, height: geometry.size.height + 6)
            .offset(x: geometry.size.width * min(1, cap / 100) - 0.75)
        }
      }
    }
    .onChange(of: over) { was, now in
      guard !was, now, !reduceMotion else { return }
      wash = 1
      withAnimation(.easeOut(duration: 0.6).delay(Motion.standard)) { wash = 0 }
    }
  }
}

// Every observed window per provider, with the saved ceiling and next reset.
private struct UsagePopover: View {
  @ObservedObject var model: AppModel
  let openLimits: () -> Void
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      ForEach(model.activeUsage, id: \.key) { usage in
        VStack(alignment: .leading, spacing: 6) {
          HStack(spacing: 7) {
            ProviderMark(provider: usage.provider, size: 7)
            (Text(ProviderName.text(usage.provider))
              + Text(model.accounts(of: usage.provider).count > 1
                ? " · " + model.accountLabel(provider: usage.provider, account: usage.account) : "")
                .foregroundColor(Palette.fog).fontWeight(.regular))
              .font(Typeface.text(12.5, .semibold))
              .foregroundStyle(Palette.black)
            if let plan = usage.plan {
              Text(plan).font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.ink)
                .padding(.horizontal, 5).padding(.vertical, 1)
                .background(RoundedRectangle(cornerRadius: 4).fill(Palette.soft))
            }
            Spacer()
            if let seen = usage.windows.map(\.observed_ms).max() {
              Text("Checked \(Stamp.time(seen))").font(Typeface.text(11)).foregroundStyle(Palette.fog)
            }
          }
          ForEach(usage.windows, id: \.window) { window in
            let cap = model.cap(provider: usage.provider, account: usage.account, window: window.window)
            let over = (window.used_percent ?? 0) >= (cap ?? 101)
            HStack(spacing: 10) {
              Text(UsageWindowLabel.text(window)).font(Typeface.text(11)).monospacedDigit().foregroundStyle(Palette.fog)
                .lineLimit(1).fixedSize().frame(minWidth: 22, alignment: .leading)
              Meter(value: window.used_percent, cap: cap, over: over).frame(height: 5)
              Text(window.used_percent.map { "\(Int($0.rounded()))%" } ?? "–")
                .font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(over ? Palette.red : Palette.black)
                .rolling(window.used_percent).frame(width: 38, alignment: .trailing)
              Group {
                if let reset = window.resets_ms {
                  (Text(Stamp.time(reset)).font(Typeface.text(11)).monospacedDigit() + Text(" reset"))
                } else {
                  Text("")
                }
              }
              .font(Typeface.text(11)).foregroundStyle(Palette.fog).frame(width: 92, alignment: .trailing)
            }
            .padding(.leading, 14)
          }
        }
        .padding(.horizontal, 12).padding(.vertical, 10)
        Divider().overlay(Palette.rule)
      }
      HStack {
        Spacer()
        Button("Change caps", action: openLimits).buttonStyle(.tactile(.ghost))
          .font(Typeface.text(12, .medium)).foregroundStyle(Palette.ink).focusEffectDisabled()
      }
      .padding(.horizontal, 12).padding(.vertical, 8)
    }
    .frame(width: 360)
    .background(Palette.sheet)
  }
}

// MARK: Header

// The window's top row: 46pt, with the traffic lights centred in it.
enum Toolbar {
  // A screen's top row, inside its sheet; the sheet starts one margin below the window's edge.
  static let height: CGFloat = 38

  // Moves the window buttons into the middle of the row. AppKit lays them out
  // again on resize and full screen, so the window delegate calls this again.
  @MainActor static func placeLights(_ window: NSWindow) {
    guard !window.styleMask.contains(.fullScreen),
      let close = window.standardWindowButton(.closeButton),
      let container = close.superview?.superview
    else { return }
    var frame = container.frame
    frame.size.height = Elevation.margin + height
    frame.origin.y = window.frame.height - frame.size.height
    container.frame = frame
    let buttons: [NSWindow.ButtonType] = [.closeButton, .miniaturizeButton, .zoomButton]
    for (index, type) in buttons.enumerated() {
      guard let button = window.standardWindowButton(type) else { continue }
      button.setFrameOrigin(
        NSPoint(x: 18 + CGFloat(index) * 20, y: ((height - button.frame.height) / 2).rounded()))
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
    .padding(.leading, 20).padding(.trailing, 12)
    .frame(maxWidth: .infinity, alignment: .leading).frame(height: Toolbar.height)
    .background(TitlebarBackground())
  }
}
extension ScreenBar where Content == EmptyView {
  init() { content = EmptyView() }
}

struct SidebarToggle: View {
  let hidden: Bool
  let toggle: () -> Void
  var body: some View {
    Button(action: toggle) {
      Image(systemName: "sidebar.left").font(.system(size: 13)).frame(width: 28, height: 28)
    }
    .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
    .tip(hidden ? "Show sidebar, ⌘\\" : "Hide sidebar, ⌘\\")
    .accessibilityLabel(hidden ? "Show Sidebar" : "Hide Sidebar")
  }
}

struct TaskHeader: View {
  @ObservedObject var model: AppModel
  @Binding var paneOpen: Bool
  let title: String
  let project: String
  let moveToTrash: () -> Void
  var body: some View {
    ScreenBar {
      // The project name gives way first when the row is short.
      ViewThatFits(in: .horizontal) {
        HStack(spacing: 8) {
          titleText.fixedSize()
          if !project.isEmpty {
            Text(project).font(Typeface.text(12.5)).foregroundStyle(Palette.fog).lineLimit(1).fixedSize()
          }
        }
        titleText.truncationMode(.tail)
      }
      Menu {
        if model.historyHasPrevious && model.firstSequence > 1 {
          Button("Show earlier history") { model.history(before: model.firstSequence) }
        }
        if model.browsingHistory, let id = model.selected {
          Button("Jump to latest") { model.openTask(id) }
        }
        Divider()
        Button("Move to Trash…", role: .destructive, action: moveToTrash)
      } label: {
        Image(systemName: "ellipsis").font(.system(size: 13)).frame(width: 28, height: 28)
      }
      .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
      .foregroundStyle(Palette.fog).help("Task menu").accessibilityLabel("Task menu")
      Spacer(minLength: 8)
      if let pullRequest {
        Link(destination: pullRequest) {
          HStack(spacing: 5) {
            Image(systemName: "arrow.triangle.pull").font(.system(size: 11))
            Text(pullRequest.lastPathComponent.isEmpty ? "PR" : "#\(pullRequest.lastPathComponent)")
              .font(Typeface.text(11.5)).monospacedDigit()
          }
          .foregroundStyle(Palette.black).padding(.horizontal, 9).frame(height: 28)
          .background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
        }
        .help("Open PR on GitHub")
      }
      if !paneOpen {
        ReviewLauncher(facts: ReviewFacts(model)) {
          withAnimation(Motion.ease) { paneOpen = true }
        }
        // Its capsule flies on as the panel's selected tab; only the content fades.
        .transition(.opacity)
      }
    }
  }

  private var titleText: some View {
    Text(title).font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black).lineLimit(1)
  }
  // The pull request the sidebar row names.
  private var pullRequest: URL? {
    model.taskRows.first { $0.id == model.selected }.flatMap(model.place)?.lead.flatMap { URL(string: $0.url) }
  }

}

// MARK: Composer and cards

// Only the message: who works on the task and where lives in the task pane.
struct Composer: View {
  @ObservedObject var model: AppModel
  @FocusState private var focused: Bool
  var body: some View {
    let question = model.control?.question?.trimmingCharacters(in: .whitespacesAndNewlines)
    let replying = !(question ?? "").isEmpty
    VStack(spacing: 0) {
      if replying, let options = model.control?.question_options, !options.isEmpty {
        QuestionCard(model: model, question: question ?? "", options: options)
      }
      if !model.queued.isEmpty {
        QueueTray(model: model).transition(.move(edge: .bottom).combined(with: .opacity))
      }
      field(replying: replying)
    }
  }

  private func field(replying: Bool) -> some View {
    HStack(alignment: .bottom, spacing: 6) {
      ZStack(alignment: .topLeading) {
        if let suggestion {
          HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(suggestion).lineLimit(1).truncationMode(.tail)
            Spacer(minLength: 4)
            if acceptable {
              Text("Tab").font(Typeface.mono(10.5)).padding(.horizontal, 4)
                .overlay(RoundedRectangle(cornerRadius: 3).strokeBorder(Palette.rule))
            }
          }
          .font(Typeface.text(13.5)).foregroundStyle(Palette.fog)
          .padding(.leading, EditorInset.leading).padding(.top, 1).allowsHitTesting(false)
        } else if model.draft.isEmpty {
          Text(placeholder).font(Typeface.text(13.5)).foregroundStyle(Palette.fog)
            .padding(.leading, EditorInset.leading).padding(.top, 1).allowsHitTesting(false)
        }
        TextEditor(text: $model.draft)
          .font(Typeface.text(13.5)).scrollContentBackground(.hidden).scrollIndicators(.never)
          .frame(minHeight: 22, maxHeight: 160).fixedSize(horizontal: false, vertical: true)
          .focused($focused)
          .sendsOnReturn($model.draft) { if sendable { model.sendMessage() } }
          .acceptsSuggestion(acceptable ? suggestion : nil, into: $model.draft)
          .accessibilityLabel(replying ? "Reply to the Lead" : "Message")
          .accessibilityHint(
            suggestion.map { acceptable ? "Suggestion: \($0). Press Tab to fill it in" : "Suggestion: \($0)" } ?? "")
      }
      .padding(.vertical, 5)
      // A saved task that is not running starts again only on an explicit run.
      if model.control?.can_run == true && model.control?.running != true && model.draft.isEmpty {
        Button("Run") { model.action(.run) }
          .buttonStyle(.tactile(.ghost, radius: 9)).font(Typeface.text(12.5, .semibold))
          .foregroundStyle(Palette.black)
          .padding(.horizontal, 12).frame(height: 30)
          .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Palette.rule))
          .disabled(!model.canAct).help("Run the saved task now")
      }
      // While work runs and nothing is typed, the send button stops it.
      if stoppable && !sendable {
        Button { model.action(.cancel) } label: {
          Image(systemName: "stop.fill").font(.system(size: 10))
            .foregroundStyle(Palette.onBrand).frame(width: 30, height: 30)
            .background(Circle().fill(Palette.brand))
        }
        .buttonStyle(.tactile(.solid, radius: 15)).keyboardShortcut(".", modifiers: .command)
        .disabled(!model.canAct).help("Stop, ⌘.").accessibilityLabel("Stop")
      } else {
        Button(action: model.sendMessage) {
          Image(systemName: "arrow.up").font(.system(size: 13, weight: .bold))
            .foregroundStyle(sendable ? Palette.onBrand : Palette.fog).frame(width: 30, height: 30)
            .background(Circle().fill(sendable ? Palette.brand : Palette.soft))
        }
        .buttonStyle(.tactile(.solid, radius: 15)).keyboardShortcut(.return, modifiers: .command)
        .disabled(!sendable).help("↩ to send, ⇧↩ for a new line").accessibilityLabel("Send")
      }
    }
    .padding(.leading, 12).padding(.trailing, 9).padding(.vertical, 9)
    // A question waiting for an answer: the dark edge says so; the question itself is in the thread.
    .inputCard(emphasis: replying)
    // Opening a task puts the cursor in the message box, not on a sidebar button.
    .defaultFocus($focused, true)
    .task(id: model.selected) {
      // Focus requests during the first layout pass are ignored; ask on the next turn.
      await Task.yield()
      focused = true
    }
  }
  private var sendable: Bool {
    model.canAct && !model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }
  private var stoppable: Bool { model.control?.can_cancel == true }
  // The Lead's suggested next instruction, from the open task's latest control.
  // The core decides when there is one and trims it; it is never sent on its
  // own, so Return on an empty box still does nothing.
  private var suggestion: String? {
    guard model.draft.isEmpty, let text = model.control?.next_instruction, !text.isEmpty else {
      return nil
    }
    return text
  }
  // Tab takes it only while the app can act on the task.
  private var acceptable: Bool { suggestion != nil && model.canAct }
  private var placeholder: String {
    if !(model.control?.question ?? "").isEmpty {
      return model.control?.question_options?.isEmpty == false ? "Or type your own answer" : "Reply"
    }
    switch model.control?.running {
    case true: return "Add to queue"
    default: return "What's next"
    }
  }
}

// The Lead's question with its choices, on the message box (canvas board 30).
// A choice answers at once with its label; the box below stays the free answer.
private struct QuestionCard: View {
  @ObservedObject var model: AppModel
  let question: String
  let options: [QuestionOption]
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(alignment: .firstTextBaseline, spacing: 8) {
        Text("Question").font(Typeface.text(11.5, .medium)).foregroundStyle(Palette.fog)
        Text(question).font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
          .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
      }
      .padding(.leading, 2).padding(.bottom, 4)
      ForEach(Array(options.prefix(4).enumerated()), id: \.offset) { index, option in
        OptionRow(index: index + 1, option: option) { model.answer(option) }
          .disabled(!model.canAct)
          .flight(UserBubble.flight(option.label))
      }
    }
    .padding(.horizontal, 12).padding(.top, 12).padding(.bottom, 22)
    .background(UnevenRoundedRectangle(topLeadingRadius: 16, topTrailingRadius: 16).fill(Palette.soft))
    .padding(.horizontal, 6).padding(.bottom, -12)
    .accessibilityElement(children: .contain)
    .accessibilityLabel("Question: \(question)")
  }
}

private struct OptionRow: View {
  let index: Int
  let option: QuestionOption
  let choose: () -> Void
  @State private var hover = false
  var body: some View {
    Button(action: choose) {
      HStack(alignment: .top, spacing: 10) {
        Text("\(index)").font(Typeface.mono(11)).frame(width: 20, height: 20)
          .foregroundStyle(option.recommended ? Palette.onBrand : Palette.fog)
          .background(RoundedRectangle(cornerRadius: 6).fill(option.recommended ? Palette.brand : Palette.soft))
        VStack(alignment: .leading, spacing: 2) {
          Text(option.label).font(Typeface.text(13, .medium)).foregroundStyle(Palette.black)
          if !option.description.isEmpty {
            Text(option.description).font(Typeface.text(12)).foregroundStyle(Palette.fog)
              .fixedSize(horizontal: false, vertical: true)
          }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        if option.recommended {
          Text("Recommended").font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.onBrand)
            .padding(.horizontal, 6).frame(height: 17)
            .background(RoundedRectangle(cornerRadius: 5).fill(Palette.brand))
        }
      }
      .padding(.horizontal, 10).padding(.vertical, 9)
      .background(RoundedRectangle(cornerRadius: 10).fill(hover ? Palette.selection : Palette.sheet))
      .overlay(
        RoundedRectangle(cornerRadius: 10)
          .strokeBorder(option.recommended ? Palette.brand : Palette.rule, lineWidth: option.recommended ? 1.5 : 1))
      .contentShape(RoundedRectangle(cornerRadius: 10))
    }
    .buttonStyle(.plain)
    .onHover { hover = $0 }
    .keyboardShortcut(KeyEquivalent(Character("\(index)")), modifiers: .command)
    .help("Answer \"\(option.label)\", ⌘\(index)")
    .accessibilityLabel(option.label + (option.recommended ? ", recommended" : ""))
    .accessibilityHint(option.description)
  }
}

// Messages sent during work, stacked on the message box in send order. The
// Lead reads them at its next turn; then they move into the thread.
// Follow-ups waiting for the running turn. Until the core delivers one, it can
// be edited in place or dropped; the core decides when that stops being possible.
private struct QueueTray: View {
  @ObservedObject var model: AppModel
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
            DispatchQueue.main.async {
              NSApp.sendAction(#selector(NSResponder.moveToEndOfDocument(_:)), to: nil, from: nil)
            }
          } label: {
            Image(systemName: "pencil").font(.system(size: 11)).frame(width: 22, height: 18)
          }
          .help("Edit").accessibilityLabel("Edit queued message")
          Button { model.deleteQueued(item) } label: {
            Image(systemName: "xmark").font(.system(size: 10, weight: .medium)).frame(width: 22, height: 18)
          }
          .help("Remove from queue").accessibilityLabel("Remove queued message")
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
        .textFieldStyle(.plain).font(Typeface.text(13)).foregroundStyle(Palette.black)
        .lineLimit(1...6).focused($focused)
        .onSubmit { save(item) }
        .onExitCommand { editing = nil }
        .accessibilityLabel("Queued message")
        .padding(.horizontal, 8).padding(.vertical, 5)
        .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
      Button("Cancel") { editing = nil }
        .buttonStyle(.tactile(.ghost)).font(Typeface.text(12)).foregroundStyle(Palette.fog)
      Button("Save") { save(item) }
        .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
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
  @ObservedObject var model: AppModel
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

  private var cardKey: String {
    if let prompt = model.control?.pending { return "pending-\(prompt.id)" }
    if model.control?.recovery != nil && model.control?.running != true { return "recovery" }
    if let question = model.control?.limit_question { return "limit-\(question.role)-\(question.resets_ms)" }
    return "none"
  }

  @ViewBuilder private var card: some View {
    if let prompt = model.control?.pending {
      if prompt.kind.contains("cleanup") {
        StopCard(
          detail: prompt.cleanupDescription, references: ApprovalPrompt.cleanupReferences(prompt.detail),
          inspect: model.inspect, confirm: { model.action(.respond(true)) },
          unknown: { model.action(.respond(false)) }, enabled: model.canAct)
      } else {
        ApprovalCard(
          kind: prompt.kind, detail: prompt.detail.pretty,
          allow: { model.action(.respond(true)) }, decline: { model.action(.respond(false)) },
          enabled: model.canAct)
      }
    } else if model.control?.recovery != nil && model.control?.running != true {
      StopCard(detail: ApprovalPrompt.cleanupDescription(model.control?.recovery_detail ?? .null),
        references: ApprovalPrompt.cleanupReferences(model.control?.recovery_detail ?? .null),
        inspect: model.inspect, confirm: { model.action(.recover) }, unknown: nil, enabled: model.canAct)
    } else if let question = model.control?.limit_question {
      // Stop confirmation comes first; the limit question waits behind it.
      LimitCard(model: model, question: question)
    }
  }
}

private struct StopCard: View {
  let detail: String?
  let references: [TimelineReference]
  let inspect: (TimelineReference) -> Void
  let confirm: () -> Void
  let unknown: (() -> Void)?
  let enabled: Bool
  @State private var showDetail = true
  var body: some View {
    VStack(alignment: .leading, spacing: 9) {
      HStack(alignment: .firstTextBaseline, spacing: 8) {
        Text("Stop check").font(Typeface.text(11.5, .medium)).foregroundStyle(Palette.fog)
        Text("Check that the previous run stopped").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
      }
      Text("Sitta couldn't confirm the run stopped, so the folder is locked. If it's still writing files, they could mix with the next task.")
        .font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        .fixedSize(horizontal: false, vertical: true)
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
        .background(RoundedRectangle(cornerRadius: 8).fill(Palette.sheet))
      }
      HStack(spacing: 6) {
        Button("It stopped", action: confirm).buttonStyle(CardButton(primary: true))
        if let unknown { Button("Not sure", action: unknown).buttonStyle(CardButton(primary: false)) }
        Spacer()
        if detail != nil {
          Button(showDetail ? "Hide record" : "Show command record") { showDetail.toggle() }
            .buttonStyle(.tactile).font(Typeface.text(12)).foregroundStyle(Palette.fog)
        }
      }
      .disabled(!enabled)
    }
    .padding(14)
    .background(RoundedRectangle(cornerRadius: 16).fill(Palette.soft))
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

private struct ApprovalCard: View {
  let kind: String
  let detail: String
  let allow: () -> Void
  let decline: () -> Void
  let enabled: Bool
  var body: some View {
    HStack(alignment: .top, spacing: 12) {
      VStack(alignment: .leading, spacing: 6) {
        Text("Permission request").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        Text(detail).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink).lineLimit(4)
          .textSelection(.enabled)
          .padding(.horizontal, 8).padding(.vertical, 6)
          .frame(maxWidth: .infinity, alignment: .leading)
          .background(RoundedRectangle(cornerRadius: 8).fill(Palette.sheet))
      }
      Spacer(minLength: 8)
      HStack(spacing: 6) {
        Button("Allow", action: allow).buttonStyle(CardButton(primary: true))
        Button("Deny", action: decline).buttonStyle(CardButton(primary: false))
      }.disabled(!enabled)
    }
    .padding(EdgeInsets(top: 12, leading: 14, bottom: 12, trailing: 12))
    .background(RoundedRectangle(cornerRadius: 16).fill(Palette.soft))
  }
}

private struct CardButton: ButtonStyle {
  let primary: Bool
  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(Typeface.text(12.5, .semibold))
      .foregroundStyle(primary ? Palette.onBrand : Palette.black)
      .padding(.horizontal, 14).frame(height: 30)
      .background(RoundedRectangle(cornerRadius: 8).fill(primary ? Palette.brand : Palette.sheet))
      .overlay(
        RoundedRectangle(cornerRadius: 8).strokeBorder(primary ? .clear : Palette.rule, lineWidth: 1)
      )
      .opacity(configuration.isPressed ? 0.75 : 1)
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
        return text + Text(item.offset == 0 ? "" : "\n") + Text(String(line)).foregroundColor(tone)
      }
      .font(Typeface.mono(10.5)).textSelection(.enabled).fixedSize()
  }
}
