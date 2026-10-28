import AppKit
import SwiftUI

// Task window frame: the sidebar (256) on the paper, then the center and the changes pane as sheets.

// MARK: Sidebar

struct Sidebar: View {
  let model: AppModel
  @Environment(ModalCenter.self) private var modal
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
    // Usage on screen is read again when it is old and the app comes forward.
    .onChange(of: searchRequested, initial: true) { _, requested in
      guard requested, !compact else { return }
      searchRequested = false
      if settingsOpen { closeSettings() }
      startSearch()
    }
  }
  static let railWidth: CGFloat = 84

  // Settings at the foot of the sidebar. A storage problem marks it.
  private var settingsRow: some View {
    NavRow(
      symbol: "gearshape", title: "Settings", key: "⌘,", selected: settingsOpen,
      alert: model.storage?.error != nil
    ) {
      if settingsOpen { closeSettings() } else { openSettings(.providers) }
    }
    .tip(model.storage?.error == nil ? "" : model.storageHelp)
    .accessibilityLabel(model.storage?.error == nil ? "Settings" : "Settings, storage check failed")
    .padding(.horizontal, 8).padding(.vertical, 8)
    .overlay(alignment: .top) { Rectangle().fill(Palette.rule).frame(height: 1).padding(.horizontal, 10) }
  }

  // Search in the top row; the field opens under New task.
  private var searchButton: some View {
    FootButton(symbol: "magnifyingglass", label: "Search", help: "Search, ⌘K", selected: searching) {
      if settingsOpen { closeSettings() }
      if searching { endSearch() } else { startSearch() }
    }
  }

  private var full: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 2) {
        if fullScreen {
          SidebarToggle(hidden: false, toggle: toggle)
          searchButton
          Spacer()
        } else {
          Spacer()  // traffic lights on the left
          searchButton
          SidebarToggle(hidden: false, toggle: toggle)
        }
      }
      .padding(.horizontal, 10).frame(height: Toolbar.height)
      .background(TitlebarBackground())
      VStack(alignment: .leading, spacing: 1) {
        NavRow(symbol: "plus", title: "New task", key: "⌘N", action: newTask)
          .disabled(!model.opened || model.closing)
        if searching { searchField }
      }
      // Typing settles briefly before the store is searched.
      .task(id: query) {
        if !query.isEmpty { try? await Task.sleep(for: .milliseconds(200)) }
        guard !Task.isCancelled else { return }
        model.searchTasks(query)
      }
      .padding(.horizontal, 8).padding(.top, 4).padding(.bottom, 6)
      if !model.activeUsage.isEmpty {
        Button {
          usageOpen.toggle()
        } label: {
          UsageMeters(model: model).contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.row, radius: 10))
        .hoverCard(isPresented: $usageOpen) {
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
                live: model.selected == task.id ? running : nil, pullRequests: model.pullRequests(task), selection: selection
              ) {
                markSeen(task)
                opened()
                model.openTask(task.id, prepare: !task.prepared)
              } moveToTrash: {
                modal.confirmTrash(task.id, model: model)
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
              } moveToTrash: {
                modal.confirmTrash(task.id, model: model)
              }
              .disabled(model.busy || model.closing)
            }
          }
          hiddenRow
          olderRow
          // Once Home answers with nothing, the list says so in the no-match line's voice.
          if !searching && model.home != nil && model.creation?.active != true && model.taskRows.isEmpty {
            Text("No tasks yet")
              .font(Typeface.text(12)).foregroundStyle(Palette.fog)
              .padding(.horizontal, 18).padding(.top, 12)
          }
          if searching && model.search?.loading == false && rows.isEmpty {
            Text("No tasks match ‘\(query)’")
              .font(Typeface.text(12)).foregroundStyle(Palette.fog)
              .padding(.horizontal, 18).padding(.top, 12)
          }
        }
        // The selection slides to the row the user picked.
        .animation(reduceMotion ? nil : Motion.spring, value: model.selected)
        .padding(.bottom, 8)
      }
      .frame(maxHeight: .infinity)
      settingsRow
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
      if !model.activeUsage.isEmpty { railUsage.padding(.top, 8) }
      // Status marks alone can't tell tasks apart; the full sidebar and ⌘K do that.
      Spacer(minLength: 0)
      RailButton(symbol: "gearshape", label: "Settings", key: "⌘,", selected: settingsOpen) {
        if settingsOpen { closeSettings() } else { openSettings(.providers) }
      }
      .padding(.bottom, 10)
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
            .opacity(UsageAge.stale(top.window.observed_ms) ? 0.45 : 1)
          }
        }
      }
      .padding(.vertical, 6).frame(width: 60).contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 8))
    .accessibilityLabel("Usage, " + usageSummary)
    .hoverCard(isPresented: $usageOpen) {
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
      .tip("Close search").accessibilityLabel("Close search")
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

  private var rows: [TaskRow] { searching && model.search?.answered == true ? model.searchRows : model.taskRows }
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
  // Home sends the newest 50; older ones, and older matches, come a page at a time.
  @ViewBuilder private var olderRow: some View {
    if let search = model.search, searching {
      if search.more {
        Button(action: model.loadMoreMatches) {
          Text(search.loading ? "Loading…" : "Show older matches")
            .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
            .padding(.horizontal, 8).frame(height: 24).contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.ghost, radius: 6))
        .disabled(search.loading || model.closing)
        .padding(.leading, 10).padding(.top, 10)
      }
    } else if model.hasOlderTasks {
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
      Chooser(width: 240) {
        [ChoiceSection(title: "Show again", choices: hiddenProjects.map { project in
          Choice(id: project, title: model.projectName(project)) { model.setProjectHidden(project, false) }
        })]
      } label: {
        Text("\(hiddenProjects.count) hidden projects").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      }
      .padding(.horizontal, 18).padding(.top, 14)
      .disabled(model.busy || model.closing)
    }
  }
  // The open task's running role and what it is doing, from its trunk.
  private var running: (symbol: RoleSymbol, text: String)? {
    for item in model.trunk.reversed() {
      if case .branch(let branch) = item.value, branch.state == .now, let label = branch.liveLabel {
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
  var alert = false
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      HStack(spacing: 10) {
        Image(systemName: symbol).font(.system(size: 13)).frame(width: 15)
          .overlay(alignment: .topTrailing) {
            if alert { Circle().fill(Palette.red).frame(width: 6, height: 6).offset(x: 3, y: -2) }
          }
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
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      Image(systemName: symbol).font(.system(size: 13))
        .foregroundStyle(selected ? Palette.black : Palette.fog)
        .frame(width: 28, height: 28)
        .background { if selected { RoundedRectangle(cornerRadius: 7).fill(Palette.sheet).elevation(.card) } }
        .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.ghost, radius: 7))
    .tip(help)
    .accessibilityLabel(label)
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
  // The pull requests it opened, if any.
  var pullRequests: TaskPullRequests? = nil
  let selection: Namespace.ID
  let open: () -> Void
  // The row's actions; more join "Move to Trash…" in the same menu.
  var moveToTrash: (() -> Void)? = nil
  @State private var hovering = false
  var body: some View {
    Button(action: open) {
      HStack(spacing: 10) {
        StatusIcon(status: task.status).frame(width: 16, height: 18)
        // A request line stands in, faded, until Lead names the task.
        Text(Self.title(task)).font(Typeface.text(13, unread ? .semibold : .regular))
          .foregroundStyle(muted || task.title == nil ? Palette.fog : (unread ? Palette.black : Palette.ink))
          .lineLimit(1).truncationMode(.tail)
        Spacer(minLength: 0)
        if let pullRequests { PullRequestMark(pullRequests: pullRequests) }
        // Room for the menu, which sits outside the row's button.
        if menuShown { Color.clear.frame(width: 18, height: 18) }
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
    .accessibilityLabel(
      "\(Self.title(task)), \(StatusIcon.label(task.status)), \(liveText)\(unread ? ", unread" : "")")
    .overlay(alignment: .trailing) {
      if let moveToTrash {
        Menu {
          Button("Move to Trash…", role: .destructive, action: moveToTrash)
        } label: {
          Image(systemName: "ellipsis").font(.system(size: 11)).frame(width: 22, height: 22)
        }
        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        .foregroundStyle(Palette.fog).padding(.trailing, 8)
        .opacity(menuShown ? 1 : 0).allowsHitTesting(menuShown)
        .accessibilityLabel("\(Self.title(task)) menu")
      }
    }
    .padding(.horizontal, 8)
    .onHover { hovering = $0 }
  }
  private var menuShown: Bool { hovering && moveToTrash != nil }

  static func title(_ task: TaskRow) -> String { task.name }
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
    case (.responseNeeded, .workspaceChanged): return "Review the changed files and choose Use current files"
    case (.responseNeeded, .queued): return "Queued messages are ready. Choose Run."
    case (.responseNeeded, _): return "Confirm the previous run stopped"
    case (.waiting, _):
      return status.resets_ms.map { "Continues after the \(Stamp.time($0)) reset" } ?? "Waiting for reset"
    case (.done, .pullRequestOpen): return pullRequests?.lead.map { "PR #\($0.number) open" } ?? "PR open"
    case (.stopped, .error): return "Stopped on an error"
    default: return StatusIcon.label(status)
    }
  }
}

// The pull requests a task opened, oldest first.
struct TaskPullRequests: Equatable {
  let all: [TaskPullRequest]
  // The one the row names: open first, then unknown, merged, closed; newest within each.
  // A card only adds something once there are several or one carries details.
  var hasCard: Bool { all.count > 1 || all.contains { $0.state != nil || $0.title != nil } }
  var lead: TaskPullRequest? {
    all.enumerated().max { a, b in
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

// The lead pull request's number at the end of the row. Resting on it lists
// every pull request; the row itself already says which task and project.
private struct PullRequestMark: View {
  let pullRequests: TaskPullRequests
  @State private var hovering = false
  @State private var shown = false
  var body: some View {
    // The pull request symbol GitHub uses, so the number is not read as an issue.
    HStack(spacing: 3) {
      // A closed pull request is work set aside; the row names only open and merged ones.
      if let lead = pullRequests.lead, lead.state != .closed {
        PullRequestGlyph(state: lead.state)
        Text("\(lead.number)")
      }
    }
      .font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.fog)
      .accessibilityLabel(pullRequests.lead.map { "Pull request \($0.number)" + ($0.state.map { ", \($0.rawValue)" } ?? "") } ?? "")
      .frame(minHeight: 18).contentShape(Rectangle())
      .onHover { hovering = $0 && pullRequests.hasCard && pullRequests.lead?.state != .closed }
      .task(id: hovering) {
        guard hovering else { return shown = false }
        try? await Task.sleep(for: .milliseconds(350))
        if !Task.isCancelled { shown = true }
      }
      .popover(isPresented: $shown, arrowEdge: .trailing) { PullRequestCard(pullRequests: pullRequests) }
      .accessibilityHidden(true)
  }
}

// Every pull request of the task, newest first.
struct PullRequestCard: View {
  let pullRequests: TaskPullRequests
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      ForEach(pullRequests.all.reversed(), id: \.url) { pullRequest($0) }
    }
    .padding(14).frame(width: 280, alignment: .leading)
  }
  private func pullRequest(_ pr: TaskPullRequest) -> some View {
    VStack(alignment: .leading, spacing: 2) {
      HStack(spacing: 6) {
        PullRequestGlyph(state: pr.state)
        Text("\(pr.number)").foregroundStyle(Palette.fog).monospacedDigit()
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
  // The row's pull requests; none means no mark.
  func pullRequests(_ task: TaskRow) -> TaskPullRequests? {
    task.pull_requests.isEmpty ? nil : TaskPullRequests(all: task.pull_requests)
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
  // The shared window closest to its limit, shown where there is room for one per provider.
  // A provider whose every window belongs to one model family (Antigravity) offers those.
  func busiest(_ usage: ProviderUsage) -> (window: ProviderUsage.Window, over: Bool)? {
    let shared = usage.windows.filter { $0.scope == nil }
    guard
      let top = (shared.isEmpty ? usage.windows : shared)
        .max(by: { ($0.used_percent ?? -1) < ($1.used_percent ?? -1) })
    else { return nil }
    let over = top.used_percent.flatMap { used in
      cap(provider: usage.provider, account: usage.account, window: top.window).map { used >= $0 }
    } ?? false
    return (top, over)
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
    VStack(alignment: .leading, spacing: 9) {
      Text("Usage").font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.fog)
      ForEach(model.activeUsage, id: \.key) { usage in
        let shared = model.sharedWindows(usage)
        let own = usage.windows.filter { $0.scope != nil && $0.used_percent != nil }
        VStack(alignment: .leading, spacing: 5) {
          HStack(spacing: 7) {
            ProviderMark(provider: usage.provider, size: 7)
            Text(model.usageName(usage)).font(Typeface.text(12)).foregroundStyle(Palette.ink).lineLimit(1)
            Spacer(minLength: 4)
            ForEach(shared, id: \.window) { window in figure(window, over: model.over(usage, window)) }
          }
          if !shared.isEmpty { strands(usage, shared) }
          ForEach(own, id: \.window) { window in
            HStack(spacing: 7) {
              Text(window.scope ?? "").font(Typeface.text(11.5)).foregroundStyle(Palette.fog).lineLimit(1)
              Spacer(minLength: 4)
              figure(window, over: model.over(usage, window))
            }
            .padding(.leading, 14).padding(.top, 2)
            strands(usage, [window])
          }
        }
        // An old read fades instead of passing for the current value.
        .opacity(UsageAge.stale(usage.observedMS) ? 0.45 : 1)
      }
    }
    .padding(.horizontal, 10).padding(.vertical, 8)
  }
  // "5h 32%": the window in fog, the percentage in ink, red over the cap.
  private func figure(_ window: ProviderUsage.Window, over: Bool) -> some View {
    HStack(spacing: 3) {
      Text(UsageWindowLabel.text(minutes: window.duration_minutes, fallback: window.window))
        .foregroundStyle(Palette.fog)
      Text(window.used_percent.map { "\(Int($0.rounded()))%" } ?? "–").rolling(window.used_percent)
        .foregroundStyle(over ? Palette.red : Palette.ink)
    }
    .font(Typeface.text(11)).monospacedDigit()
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
    .padding(.leading, 14)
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
  var cells = 24
  var height: CGFloat = 5
  @State private var wash = 0.0
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    VStack(spacing: 2) {
      ForEach(Array(strands.enumerated()), id: \.offset) { index, strand in
        row(strand, light: index < strands.count - 1)
          .frame(height: index < strands.count - 1 ? max(3, height - 2) : height)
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
      let gap: CGFloat = 1.5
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
          RoundedRectangle(cornerRadius: 1)
            .fill(amount > 0 ? (red ? Palette.red : tint.opacity(light ? 0.5 : 1)) : Palette.soft)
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
  let openLimits: () -> Void
  var body: some View {
    TimelineView(.periodic(from: .now, by: 30)) { context in
      VStack(alignment: .leading, spacing: 0) {
        ForEach(model.activeUsage, id: \.key) { usage in
          provider(usage, now: context.date)
          Divider().overlay(Palette.rule)
        }
        HStack {
          Spacer()
          Button("Change caps", action: openLimits).buttonStyle(.tactile(.ghost))
            .font(Typeface.text(12, .medium)).foregroundStyle(Palette.ink)
        }
        .padding(.horizontal, 12).padding(.vertical, 8)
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
          .foregroundStyle(Palette.black)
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
            .font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(over ? Palette.red : Palette.black)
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

// The window's top row: 46pt, with the traffic lights centred in it.
enum Toolbar {
  // A screen's top row, inside its sheet; the sheet starts one margin below the window's edge.
  static let height: CGFloat = 38

  // Moves the window buttons into the middle of the row. AppKit lays them out
  // again on resize and full screen, so the window delegate calls this again.
  static func placeLights(_ window: NSWindow) {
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
  let model: AppModel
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
        Button("Move to Trash…", role: .destructive, action: moveToTrash)
      } label: {
        Image(systemName: "ellipsis").font(.system(size: 13)).frame(width: 28, height: 28)
      }
      .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
      .foregroundStyle(Palette.fog).tip("Task menu").accessibilityLabel("Task menu")
      Spacer(minLength: 8)
      // Open, the panel's header holds the B in the same window corner.
      if !paneOpen {
        PaneDoor(open: false) {
          withAnimation(Motion.ease) { paneOpen = true }
        }
      }
    }
  }

  private var titleText: some View {
    Text(title).font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black).lineLimit(1)
  }
}

// MARK: Composer and cards

// Only the message: who works on the task and where lives in the task pane.
struct Composer: View {
  @Bindable var model: AppModel
  @FocusState private var focused: Bool
  var body: some View {
    let question = model.control?.question?.trimmingCharacters(in: .whitespacesAndNewlines)
    let replying = !(question ?? "").isEmpty
    VStack(spacing: 0) {
      if !model.queued.isEmpty {
        QueueTray(model: model).transition(.move(edge: .bottom).combined(with: .opacity))
      }
      // The choices sit in the thread's decision card; this box takes a typed answer.
      field(replying: replying)
    }
  }

  private func field(replying: Bool) -> some View {
    HStack(alignment: .bottom, spacing: 6) {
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
          .padding(.leading, EditorInset.leading).padding(.top, 1).allowsHitTesting(false)
        } else if model.draft.isEmpty {
          Text(placeholder).font(Typeface.text(13.5)).foregroundStyle(Palette.fog)
            .padding(.leading, EditorInset.leading).padding(.top, 1).allowsHitTesting(false)
        }
        TextEditor(text: $model.draft)
          .editorFind()
          .font(Typeface.text(13.5)).scrollContentBackground(.hidden).scrollIndicators(.never)
          .frame(minHeight: 22, maxHeight: 160).fixedSize(horizontal: false, vertical: true)
          .focused($focused)
          .sendsOnReturn($model.draft) { if sendable { model.sendMessage() } }
          .acceptsSuggestion(model.canAct ? suggestion : nil, into: $model.draft)
          .accessibilityLabel(replying ? "Reply to the Lead" : "Message")
          .accessibilityHint(suggestion.map { "Suggested: \($0). Press Tab to fill it in." } ?? "")

      }
      .padding(.vertical, 5)
      // One button: it sends what is typed, runs a task that is not running
      // and can (a queued message waits for it), and otherwise stops what
      // can be stopped.
      if runnable && !sendable {
        Button { model.action(.run) } label: { round("play.fill", size: 11, on: model.canAct) }
          .buttonStyle(.tactile(.solid, radius: 15)).keyboardShortcut(.return, modifiers: .command)
          .disabled(!model.canAct).tip("Run the saved task, ⌘↩").accessibilityLabel("Run")
      } else if stoppable && !sendable {
        Button { model.action(.cancel) } label: { round("stop.fill", size: 10, on: true) }
          .buttonStyle(.tactile(.solid, radius: 15)).keyboardShortcut(".", modifiers: .command)
          .disabled(!model.canAct).tip("Stop, ⌘.").accessibilityLabel("Stop")
      } else {
        Button(action: model.sendMessage) { round("arrow.up", size: 13, on: sendable) }
          .buttonStyle(.tactile(.solid, radius: 15)).keyboardShortcut(.return, modifiers: .command)
          .disabled(!sendable).tip("↩ to send, ⇧↩ for a new line").accessibilityLabel("Send")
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
  // A saved task that is not running starts again only on an explicit run.
  private var runnable: Bool { model.control?.can_run == true && model.control?.running != true }
  private func round(_ symbol: String, size: CGFloat, on: Bool) -> some View {
    Image(systemName: symbol).font(.system(size: size, weight: .bold))
      .foregroundStyle(on ? Palette.onBrand : Palette.fog).frame(width: 30, height: 30)
      .background(Circle().fill(on ? Palette.brand : Palette.soft))
  }
  private var stoppable: Bool { model.control?.can_cancel == true }
  private var suggestion: String? {
    guard model.draft.isEmpty, let text = model.control?.next_instruction, !text.isEmpty else { return nil }
    return text
  }
  private var placeholder: String {
    if !(model.control?.question ?? "").isEmpty {
      return model.control?.question_options.isEmpty == false ? "Or type your own answer" : "Reply"
    }
    switch model.control?.running {
    case true: return "Add to queue"
    default: return "What's next"
    }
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
      } else {
        ApprovalCard(
          kind: prompt.kind, reason: ApprovalCard.reason(prompt.detail), detail: ApprovalCard.action(prompt.detail),
          allow: { model.action(.respond(true)) }, decline: { model.action(.respond(false)) },
          enabled: model.canAct)
      }
    } else if model.control?.recovery != nil && model.control?.running != true {
      StopCard(detail: ApprovalPrompt.cleanupDescription(model.control?.recovery_detail ?? .null),
        references: ApprovalPrompt.cleanupReferences(model.control?.recovery_detail ?? .null),
        inspect: model.inspect, confirm: { model.action(.recover) }, unknown: nil, enabled: model.canAct, confirmTitle: "Stop and check")
    } else if model.control?.workspace_conflict != nil {
      VStack(alignment: .leading, spacing: 10) {
        Text("Files changed outside this task").font(Typeface.text(15, .semibold)).foregroundStyle(Palette.black)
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
      Text("Check that the previous run stopped").font(Typeface.text(15, .semibold)).foregroundStyle(Palette.black)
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

struct ApprovalCard: View {
  let kind: String
  let reason: String?
  let detail: String
  // What the provider asks to do: a command and its folder, or a file, when the
  // request names one; otherwise the raw request.
  static func action(_ d: JSON) -> String {
    let params = d["params"], input = d["input"]
    let command = [params["command"].text, input["command"].text].first { !$0.isEmpty }
    if let command {
      let folder = params["cwd"].text
      return folder.isEmpty ? command : command + "\nin " + folder
    }
    let file = [input["file_path"].text, params["path"].text].first { !$0.isEmpty }
    return file ?? d.pretty
  }
  static func reason(_ d: JSON) -> String? {
    let reason = [d["params"]["reason"].text, d["input"]["description"].text].first { !$0.isEmpty }
    // Claude runs sandboxed Bash without asking, so its Bash approvals are retries outside the sandbox.
    guard d["input"]["dangerouslyDisableSandbox"].flag else { return reason }
    return ["Runs outside Claude Code's sandbox.", reason].compactMap { $0 }.joined(separator: " ")
  }
  let allow: () -> Void
  let decline: () -> Void
  let enabled: Bool
  var body: some View {
    HStack(alignment: .top, spacing: 12) {
      VStack(alignment: .leading, spacing: 6) {
        Text("Allow this action?").font(Typeface.text(15, .semibold)).foregroundStyle(Palette.black)
        if let reason { Text(reason).font(Typeface.text(12.5)).foregroundStyle(Palette.fog) }
        Text(detail).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink).lineLimit(4)
          .textSelection(.enabled)
          .padding(.horizontal, 8).padding(.vertical, 6)
          .frame(maxWidth: .infinity, alignment: .leading)
          .background(RoundedRectangle(cornerRadius: 8).fill(Palette.paper))
      }
      Spacer(minLength: 8)
      HStack(spacing: 6) {
        Button("Allow", action: allow).buttonStyle(CardButton(primary: true))
        Button("Deny", action: decline).buttonStyle(CardButton(primary: false))
      }.disabled(!enabled)
    }
  }
}

struct CardButton: ButtonStyle {
  @Environment(\.isEnabled) private var enabled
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
