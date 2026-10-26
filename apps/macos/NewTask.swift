import SwiftUI

// New task and the crew chip and picker (the canvas's New task and Crew in the
// composer boards).

extension AppModel {
  // The Lead role: the default crew's orchestrator member. Role names are user
  // text and never identify the Lead.
  var leadRoleReference: RoleReference? {
    guard let crews, let home else { return nil }
    for crew in crews.crews {
      guard case .team(let team) = crew, team.reference.id == home.default_team.id,
        let lead = team.config.orchestrator,
        let member = team.config.roles.first(where: { $0.id == lead })
      else { continue }
      return member.definition
    }
    return nil
  }
  var savedTeams: [ExecutionSnapshot] {
    crews?.crews.compactMap { if case .team(let team) = $0 { team } else { nil } } ?? []
  }
  var roleList: [RoleRevision] {
    crews?.crews.compactMap { if case .role(let role) = $0 { role } else { nil } } ?? []
  }
  // The most-used window of a model's provider when it is at or over the cap.
  func hotWindow(_ model: ModelIdentity?) -> String? {
    guard let model, let usage = usage(for: model) else {
      return nil
    }
    for window in usage.windows {
      if let used = window.used_percent, let cap = cap(provider: usage.provider, account: usage.account, window: window.window),
        used >= cap
      {
        return "\(UsageWindowLabel.text(window)) \(Int(used.rounded()))%"
      }
    }
    return nil
  }
}

enum EffortText {
  static func text(_ effort: Effort?) -> String? {
    switch effort {
    case .level(let value): value
    case .modelDefined, nil: nil
    }
  }
}

struct NewTaskScreen: View {
  @Bindable var model: AppModel
  var connect: () -> Void = {}
  var editCrews: () -> Void = {}
  let created: () -> Void
  @State private var picking = false
  @State private var hovering = false
  @State private var peeking = false
  @FocusState private var focused: Bool

  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  // Sending turns the screen into the task's conversation at once: the request
  // moves up as the first message and the workspace is made beneath it.
  var body: some View {
    Group {
      if let creation = model.creation {
        CreationThread(model: model, creation: creation, branch: branchName)
          .transition(.asymmetric(insertion: .opacity.combined(with: .offset(y: 16)), removal: .opacity))
      } else {
        start.transition(.opacity)
      }
    }
    .animation(reduceMotion ? nil : Motion.ease, value: model.creation == nil)
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .background(Palette.sheet)
    .onAppear {
      model.refreshUsage(model.activeUsage)
      model.loadCrews()
      focused = true
    }
    // The screen can appear before the host connection opens.
    .onChange(of: model.opened) { _, opened in if opened { model.loadCrews() } }
  }

  private var start: some View {
    VStack(spacing: 0) {
      ScreenBar()
      Spacer(minLength: 24)
      VStack(spacing: 14) {
        AssemblingMark(activity: model.newRequest).flight(AssemblingMark.flight).padding(.bottom, 4)
        Text("What should we work on?").font(Typeface.text(26, .semibold)).foregroundStyle(Palette.black)
          .kerning(-0.5)
        projectChip
      }
      .padding(.bottom, 22)
      VStack(alignment: .leading, spacing: 8) {
        if let error = model.error {
          HStack(spacing: 8) {
            Label(error, systemImage: "exclamationmark.triangle").font(Typeface.text(12.5))
              .foregroundStyle(Palette.red).textSelection(.enabled)
            if model.errorOpensSettings { FolderAccessButton() }
          }
        }
        composer
        if unconnected {
          HStack(spacing: 8) {
            Text("No provider connected").font(Typeface.text(12)).foregroundStyle(Palette.fog)
            Button("Connect…", action: connect)
              .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
          }
          .padding(.horizontal, 8)
        }
        if let warning = uncommittedWarning {
          Label(warning, systemImage: "exclamationmark.triangle")
            .font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(.horizontal, 8)
        }
        if model.previousDraft != nil && model.newRequest.isEmpty && model.creation == nil {
          HStack(spacing: 10) {
            Text("Draft cleared").font(Typeface.text(12)).foregroundStyle(Palette.fog)
            Button("Undo", action: model.restoreDraft).buttonStyle(.tactile(.ghost))
              .font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
          }
          .padding(.horizontal, 8)
        }
      }
      .frame(maxWidth: 720)
      .padding(.horizontal, 24)
      Spacer(minLength: 24)
    }
    .padding(.bottom, 56)  // a little above the middle
  }

  private var projectChip: some View {
    Chooser(width: 280, filterPrompt: "Filter projects") {
      [
        ChoiceSection(
          choices: (model.home?.projects ?? []).map { path in
            Choice(id: path, title: model.projectName(path), selected: model.project == path) {
              model.selectProject(path)
            }
          }),
        ChoiceSection(choices: [
          Choice(id: "no-folder", title: "No folder", selected: model.project.isEmpty) { model.selectNoFolder() },
          Choice(id: "open-folder", title: "Open folder…", detail: "⌘O") { model.pickFolder() },
        ]),
      ]
    } label: {
      HStack(spacing: 6) {
        Image(systemName: model.project.isEmpty ? "bubble.left" : "folder").font(.system(size: 11))
        Text(model.project.isEmpty ? "No folder" : model.projectName(model.project))
        Image(systemName: "chevron.up.chevron.down").font(.system(size: 8, weight: .semibold))
      }
      .font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
      .padding(.horizontal, 10).frame(height: 28).contentShape(Rectangle())
    }
    // ⌘O opens a folder while this screen shows, as the row says.
    .background {
      Button("") { model.pickFolder() }.keyboardShortcut("o").opacity(0).allowsHitTesting(false)
        .accessibilityHidden(true)
    }
    .tip(model.project.isEmpty ? "Chat without a project folder" : abbreviated(model.project))
    .accessibilityLabel("Project, " + (model.project.isEmpty ? "No folder" : model.projectName(model.project)))
  }

  private var composer: some View {
    VStack(alignment: .leading, spacing: 10) {
      ZStack(alignment: .topLeading) {
        if model.newRequest.isEmpty {
          Text("Describe the task").font(Typeface.text(14)).foregroundStyle(Palette.fog)
            .padding(.leading, EditorInset.leading).allowsHitTesting(false)
        }
        TextEditor(text: $model.newRequest)
          .editorFind()
          .font(Typeface.text(14)).scrollContentBackground(.hidden).scrollIndicators(.never)
          .frame(minHeight: 44, maxHeight: 180).fixedSize(horizontal: false, vertical: true)
          .focused($focused).accessibilityLabel("New task request")
          .sendsOnReturn($model.newRequest) { if sendable { send() } }
      }
      .padding(.leading, 6)
      HStack(spacing: 6) {
        if model.projectInfo?.git != nil { branchChip }
        crewChip
        Spacer()
        Button(action: send) {
          Image(systemName: "arrow.up").font(.system(size: 13, weight: .bold))
            .foregroundStyle(sendable ? Palette.onBrand : Palette.fog).frame(width: 32, height: 32)
            .background(Circle().fill(sendable ? Palette.brand : Palette.soft))
        }
        .buttonStyle(.tactile(.solid, radius: 16)).keyboardShortcut(.return, modifiers: .command)
        .disabled(!sendable).tip("↩ to send and run, ⇧↩ for a new line").accessibilityLabel("Send and run")
      }
    }
    .padding(.top, 14).padding(.leading, 12).padding(.trailing, 10).padding(.bottom, 10)
    .inputCard()
  }

  // New Git tasks always get their own workspace; only the starting branch is a
  // choice, and it starts on the repository's default branch.
  private var branchChip: some View {
    Chooser(width: 320, filterPrompt: "Filter branches") {
      let git = model.projectInfo?.git
      let branches = git?.branches ?? []
      let selectedReference = selectedBranch?.reference
      let remote = { (branch: GitBranchRow) in branch.reference.hasPrefix("refs/remotes/") }
      func choices(_ rows: [GitBranchRow]) -> [Choice] {
        rows.map { branch in
          Choice(
            id: branch.reference, title: branch.name, tag: branch.default ? "default" : nil, mono: true,
            selected: branch.reference == selectedReference
          ) { model.base = branch.default ? "" : branch.reference }
        }
      }
      var sections = [ChoiceSection(title: "Local", choices: choices(branches.filter { !remote($0) }))]
      let remotes = branches.filter(remote)
      if !remotes.isEmpty { sections.append(ChoiceSection(title: "Remote", choices: choices(remotes))) }
      if git?.truncated == true {
        sections.append(ChoiceSection(choices: [Choice(id: "more", title: "Showing some branches", enabled: false) {}]))
      }
      return sections.filter { !$0.choices.isEmpty }
    } label: {
      HStack(spacing: 6) {
        Image(systemName: "arrow.triangle.branch").font(.system(size: 10.5))
        Text(branchName ?? "Default branch").lineLimit(1)
        Image(systemName: "chevron.up.chevron.down").font(.system(size: 8, weight: .semibold))
          .foregroundStyle(Palette.fog)
      }
      .font(Typeface.mono(12)).foregroundStyle(Palette.ink)
      .padding(.horizontal, 10).frame(height: 28)
      .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.rule))
      .contentShape(Rectangle())
    }
    .tip("Branch to start from. Work happens in a separate worktree, so files in this folder don't change")
    .accessibilityLabel("Starting branch, " + (branchName ?? "Default branch"))
  }

  private var selectedBranch: GitBranchRow? {
    let branches = model.projectInfo?.git?.branches ?? []
    return model.base.isEmpty
      ? branches.first { $0.default } : branches.first { $0.reference == model.base }
  }
  private var branchName: String? { selectedBranch?.name }

  // The chip names the crew and its size; resting on it lists every role with
  // its model, so nobody has to read the role marks.
  private var crewChip: some View {
    Button {
      peeking = false
      picking.toggle()
    } label: {
      HStack(spacing: 6) {
        Text(chosenName).font(Typeface.text(12.5)).foregroundStyle(Palette.ink).lineLimit(1)
        Text("· \(RoleCount.text(members.count))").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
          .lineLimit(1).padding(.trailing, 2)
        Image(systemName: "chevron.up.chevron.down").font(.system(size: 8, weight: .semibold))
          .foregroundStyle(Palette.ink)
      }
      .fixedSize()
      .padding(.horizontal, 10).frame(height: 28)
      .overlay(
        RoundedRectangle(cornerRadius: 8).strokeBorder(picking ? Palette.brand : Palette.rule))
      .contentShape(Rectangle())
      .onHover { hovering = $0 }
      .task(id: hovering) {
        guard hovering, !picking else { return peeking = false }
        try? await Task.sleep(for: .milliseconds(350))
        if !Task.isCancelled && !picking { peeking = true }
      }
      .popover(isPresented: $peeking, arrowEdge: .top) {
        CrewCard(title: chosenName, isDefault: isDefaultChoice, members: members)
      }
    }
    .buttonStyle(.tactile)
    .accessibilityLabel("Team, \(chosenName), \(RoleCount.text(members.count))")
    .popover(isPresented: $picking, arrowEdge: .top) {
      CrewPicker(model: model, choice: resolvedChoice, editCrews: {
        picking = false
        editCrews()
      }) { model.newChoice = $0 }
    }
  }

  private var resolvedChoice: CrewChoice? {
    if let choice = model.newChoice { return choice }
    guard let id = model.home?.default_team.id else { return nil }
    return .team(id)
  }

  private var isDefaultChoice: Bool {
    if case .team(let id) = resolvedChoice { return id == model.home?.default_team.id }
    return false
  }

  // Which crew is picked, readable without opening the picker.
  private var chosenName: String {
    switch resolvedChoice {
    case .team(let id):
      // Home names the crews before the crew list loads.
      return model.savedTeams.first { $0.reference.id == id }?.config.name
        ?? model.teams.first { $0.reference.id == id }?.config["name"].text ?? "Team"
    case .roles(let ids):
      return ids.subtracting([model.leadRoleReference?.id].compactMap { $0 }).isEmpty ? "Lead only" : "Custom"
    case nil:
      return "Team"
    }
  }

  private var members: [CrewMember] { model.crewMembers(resolvedChoice) }

  private var selection: CrewSelection? {
    switch resolvedChoice {
    case .team(let id):
      return model.crewReference(id).map { .team($0) }
    case .roles(let ids):
      guard let lead = model.leadRoleReference else { return nil }
      let extra = model.roleList.filter { ids.contains($0.id) && $0.id != lead.id }.map(\.reference)
      return extra.isEmpty ? .role(lead) : .adHoc(roles: [lead] + extra)
    case nil:
      return nil
    }
  }

  private var sendable: Bool {
    model.opened && !model.busy && model.creation == nil && !unconnected
      && selection != nil
      && !model.newRequest.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }

  // Nothing can run until a provider is connected.
  private var unconnected: Bool { model.home?.clients.isEmpty == true }

  private var uncommittedWarning: String? {
    guard model.creation == nil, let count = model.projectInfo?.git?.uncommitted, count > 0
    else { return nil }
    return "\(count) uncommitted changes won't be included"
  }

  private func send() {
    guard let selection else { return }
    model.createTask(crew: selection) { created() }
  }

  private func abbreviated(_ path: String) -> String {
    let home = NSHomeDirectory()
    return path.hasPrefix(home) ? "~" + path.dropFirst(home.count) : path
  }
}

// MARK: Creation

// While the host prepares the task's own workspace (the Creating a worktree
// board): the request, the two steps, and a way out. Running in the project
// folder is a per-task exception, offered only while creation can still stop.
// The task's conversation while its workspace is made: the request as the
// first message, then the steps as quiet activity lines, as the task screen
// will show it once the workspace is ready.
private struct CreationThread: View {
  let model: AppModel
  let creation: TaskCreation
  let branch: String?

  var body: some View {
    GeometryReader { geometry in
      let column = TrunkView.column(for: geometry.size.width - 48)
      VStack(spacing: 0) {
        ScreenBar {
          Text(title).font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black).lineLimit(1)
          if !chat {
            Text(model.projectName(model.project)).font(Typeface.text(12.5))
              .foregroundStyle(Palette.fog).lineLimit(1)
          }
          Spacer(minLength: 8)
          // The B lands where the task's panel button will be. Its own flight
          // id keeps the large mark from pairing with the task screen's B.
          BremenMark().fill(BremenMark.brass).frame(width: 20, height: 20).flight(AssemblingMark.flight)
            .frame(width: 28, height: 28).accessibilityHidden(true)
        }
        VStack(alignment: .leading, spacing: 16) {
          Spacer(minLength: 0)
          UserBubble(text: model.newRequest, delivery: nil)
          if creation.state == "failed" { failure } else { progress }
        }
        .frame(maxWidth: column, alignment: .leading)
        .padding(EdgeInsets(top: 16, leading: 28, bottom: 16, trailing: 28))
        .frame(maxWidth: .infinity)
        VStack(alignment: .leading, spacing: 8) {
          if let error = model.error {
            HStack(spacing: 8) {
              Label(error, systemImage: "exclamationmark.triangle").font(Typeface.text(12.5))
                .foregroundStyle(Palette.red).textSelection(.enabled)
              if model.errorOpensSettings { FolderAccessButton() }
            }
          }
          waitingBox
        }
        .frame(maxWidth: column)
        .padding(EdgeInsets(top: 8, leading: 24, bottom: 14, trailing: 24))
      }
    }
    .accessibilityElement(children: .contain)
    .accessibilityLabel(activity)
  }

  // A chat has no worktree: one line while Sitta makes its space.
  private var chat: Bool { model.project.isEmpty }
  private var activity: String {
    chat ? "Starting" : branch.map { "Creating a worktree from \($0)" } ?? "Creating a worktree"
  }

  private var title: String {
    model.newRequest.taskTitle
  }

  private var progress: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 8) {
        Image(systemName: chat ? "bubble.left" : "arrow.triangle.branch").font(.system(size: 11))
          .foregroundStyle(Palette.fog)
        Text(activity).font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        Spacer(minLength: 8)
        if stopping {
          HStack(spacing: 6) {
            Circle().strokeBorder(Palette.ink, style: StrokeStyle(lineWidth: 1.2, dash: [2, 1.6]))
              .frame(width: 8, height: 8)
            Text("Stopping").font(Typeface.text(12)).foregroundStyle(Palette.fog)
          }
        } else {
          if !chat {
          Button("Work in this folder", action: model.continueWithoutWorktree)
            .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
            .tip("This task works directly in the project folder. Edits can mix with other tasks touching the same files")
          }
          Button("Cancel", action: model.cancelCreation)
            .buttonStyle(.tactile(.ghost)).font(Typeface.text(12)).foregroundStyle(Palette.fog)
        }
      }
      .disabled(model.busy)
      if !chat {
        VStack(alignment: .leading, spacing: 6) {
          step("Preparing worktree", done: phase != .preparing, now: phase == .preparing)
          step("Checking out files", done: phase == .ready, now: phase == .checking_out)
        }
        .padding(.leading, 20)
      }
    }
  }

  // The message box stays where the task will use it; it opens once the task does.
  private var waitingBox: some View {
    HStack(spacing: 6) {
      Text(chat ? "You can reply once it starts" : "You can reply once the worktree is ready").font(Typeface.text(13.5)).foregroundStyle(Palette.fog)
      Spacer()
      Image(systemName: "arrow.up").font(.system(size: 13, weight: .bold)).foregroundStyle(Palette.fog)
        .frame(width: 30, height: 30).background(Circle().fill(Palette.soft))
    }
    .padding(.leading, 16).padding(.trailing, 9).padding(.vertical, 12)
    .inputCard()
    .accessibilityHidden(true)
  }

  private var phase: TaskCreation.Progress.Phase { creation.progress?.phase ?? .preparing }
  private var stopping: Bool { creation.state == "stopping" }

  private func step(_ title: String, done: Bool, now: Bool) -> some View {
    HStack(spacing: 6) {
      ZStack {
        if done {
          Image(systemName: "checkmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Palette.fog)
        } else if now && !stopping {
          // The arc marks what is happening now, as on the sidebar and trunk.
          Spinner(size: 9)
        } else {
          Circle().strokeBorder(Palette.fog, lineWidth: 1).frame(width: 8, height: 8)
        }
      }
      .frame(width: 14, height: 14)
      // Quiet activity: only the step under way reads dark.
      Text(title).font(Typeface.text(12.5, now ? .medium : .regular))
        .foregroundStyle(now ? Palette.black : Palette.fog)
    }
  }

  private var failure: some View {
    VStack(alignment: .leading, spacing: 8) {
      Label("Couldn't create the worktree", systemImage: "exclamationmark.triangle")
        .font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.red)
      if let error = creation.error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.fog).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true)
      }
      HStack(spacing: 14) {
        Spacer()
        if let id = creation.retained_task_id {
          Button("Open the saved task") {
            model.dismissCreation()
            model.openTask(id)
          }
          .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
        }
        Button("Close", action: model.dismissCreation)
          .buttonStyle(.tactile(.ghost)).font(Typeface.text(12)).foregroundStyle(Palette.fog)
      }
    }
  }
}

// MARK: Picker

// One role of a crew as the composer shows it: the saved role's current model.
struct CrewMember: Identifiable {
  let id: String
  let symbol: RoleSymbol
  let name: String
  let model: ModelIdentity?
  let effort: Effort?
}

enum RoleCount {
  static func text(_ count: Int) -> String { count == 1 ? "1 role" : "\(count) roles" }
}

extension AppModel {
  // A saved crew lists its members; a pick for one task is the Lead and the checked roles.
  func crewMembers(_ choice: CrewChoice?) -> [CrewMember] {
    func member(_ role: RoleRevision) -> CrewMember {
      CrewMember(
        id: "\(role.id)", symbol: role.definition.symbol, name: role.definition.name,
        model: role.definition.model, effort: role.definition.effort)
    }
    switch choice {
    case .team(let id):
      guard let team = savedTeams.first(where: { $0.reference.id == id }) else { return [] }
      return team.config.roles.map { saved in
        if let role = roleList.first(where: { $0.id == saved.definition?.id }) { return member(role) }
        return CrewMember(id: saved.id, symbol: saved.symbol, name: saved.name, model: nil, effort: nil)
      }
    case .roles(let ids):
      let lead = leadRoleReference?.id
      let roles = roleList.filter { $0.id == lead || ids.contains($0.id) }
      return roles.sorted { ($0.id == lead ? 0 : 1, $0.id) < ($1.id == lead ? 0 : 1, $1.id) }.map(member)
    case nil:
      return []
    }
  }
}

// Every role of the chosen crew with its model, shown while resting on the chip.
private struct CrewCard: View {
  let title: String
  let isDefault: Bool
  let members: [CrewMember]
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 8) {
        Text(title).font(Typeface.text(13, .semibold)).foregroundStyle(Palette.black)
        if isDefault { DefaultTag() }
        Spacer(minLength: 12)
        Text(RoleCount.text(members.count)).font(Typeface.text(12)).foregroundStyle(Palette.fog)
      }
      .padding(.horizontal, 12).padding(.vertical, 10)
      Divider().overlay(Palette.rule)
      MemberLines(members: members).padding(12)
    }
    .frame(width: 330)
    .background(Palette.sheet)
  }
}

private struct MemberLines: View {
  let members: [CrewMember]
  var body: some View {
    VStack(alignment: .leading, spacing: 7) {
      ForEach(members) { member in
        HStack(spacing: 8) {
          RoleMark(symbol: member.symbol, size: 13)
          Text(member.name).font(Typeface.text(12)).foregroundStyle(Palette.ink).lineLimit(1)
            .frame(width: 118, alignment: .leading)
          ModelLine(model: member.model, effort: member.effort)
        }
      }
    }
  }
}

// The crew picker (the Crew in the composer board): saved crews with their
// roles spelled out, then a way to pick roles for this task alone and save that
// pick as a crew.
private struct CrewPicker: View {
  let model: AppModel
  let choice: CrewChoice?
  let editCrews: () -> Void
  let choose: (CrewChoice) -> Void
  @State private var custom = false
  @State private var adding = false
  @State private var saving = false
  @State private var crewName = ""
  @FocusState private var naming: Bool

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      header
      Divider().overlay(Palette.rule)
      // One fixed height for both pages: the popover can open upward, so a
      // height change would move the header under the pointer.
      ScrollView {
        if model.crews == nil {
          Spinner(size: 12).frame(maxWidth: .infinity).padding(20)
        } else if custom {
          roleList
        } else {
          teamList
        }
      }
      .frame(height: custom ? 332 : 380)
      if custom {
        Divider().overlay(Palette.rule)
        footer
      }
    }
    .frame(width: 520)
    .background(Palette.sheet)
    .onAppear {
      if case .roles = choice { custom = true }
      if model.crews == nil { model.loadCrews() }
    }
  }

  @ViewBuilder private var header: some View {
    HStack(spacing: 8) {
      if custom {
        Button {
          custom = false
          saving = false
        } label: {
          Label("Teams", systemImage: "chevron.left").font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
            .padding(.horizontal, 4).frame(height: 24).contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.ghost)).accessibilityLabel("Back to teams")
        Text("Roles for this task").font(Typeface.text(13, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        Text(countLabel).font(Typeface.text(12)).foregroundStyle(Palette.fog)
      } else {
        Text("Team").font(Typeface.text(13, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        settingsLink("Edit teams in Settings")
      }
    }
    .padding(.horizontal, 12).frame(height: 44)
  }

  private func settingsLink(_ title: String) -> some View {
    Button(title, action: editCrews).buttonStyle(.tactile(.ghost))
      .font(Typeface.text(12)).foregroundStyle(Palette.fog)
  }

  private var checked: Set<Int64> { if case .roles(let ids) = choice { ids } else { [] } }

  private var countLabel: String {
    let extra = checked.subtracting([model.leadRoleReference?.id ?? -1]).count
    return extra == 0 ? "Lead only" : "Lead + \(extra)"
  }

  private var teamList: some View {
    VStack(alignment: .leading, spacing: 0) {
      ForEach(model.savedTeams) { team in
        let selected = choice == .team(team.reference.id)
        Button {
          choose(.team(team.reference.id))
        } label: {
          HStack(alignment: .top, spacing: 10) {
            Image(systemName: selected ? "largecircle.fill.circle" : "circle")
              .font(.system(size: 13)).foregroundStyle(selected ? Palette.black : Palette.fog).padding(.top, 1)
            VStack(alignment: .leading, spacing: 3) {
              HStack(spacing: 6) {
                Text(team.config.name).font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
                if team.reference.id == model.home?.default_team.id { DefaultTag() }
              }
              if selected {
                MemberLines(members: model.crewMembers(.team(team.reference.id))).padding(.top, 5)
              } else {
                Text(team.config.roles.map(\.name).joined(separator: " · "))
                  .font(Typeface.text(12)).foregroundStyle(Palette.fog).lineLimit(1)
              }
            }
            Spacer(minLength: 0)
          }
          .padding(.horizontal, 12).padding(.vertical, 10)
          .background(selected ? Palette.soft : .clear)
          .contentShape(Rectangle())
        }
        .buttonStyle(.tactile)
        .accessibilityAddTraits(selected ? .isSelected : [])
        Divider().overlay(Palette.rule)
      }
      Button {
        custom = true
        if case .roles = choice {} else { choose(.roles([])) }
      } label: {
        HStack(alignment: .top, spacing: 10) {
          Image(systemName: "plus").font(.system(size: 11, weight: .semibold)).foregroundStyle(Palette.black)
            .frame(width: 13).padding(.top, 2)
          VStack(alignment: .leading, spacing: 3) {
            Text("Pick roles for this task").font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
            Text("Any roles with the Lead, without saving a team").font(Typeface.text(12)).foregroundStyle(Palette.fog)
          }
          Spacer(minLength: 8)
          Image(systemName: "chevron.right").font(.system(size: 10, weight: .semibold)).foregroundStyle(Palette.fog)
            .padding(.top, 3)
        }
        .padding(.horizontal, 12).padding(.vertical, 11).contentShape(Rectangle())
      }
      .buttonStyle(.tactile)
    }
  }

  private var roleList: some View {
    let lead = model.leadRoleReference
    let roles = model.roleList.sorted { a, b in
      (a.id == lead?.id ? 0 : 1, a.id) < (b.id == lead?.id ? 0 : 1, b.id)
    }
    let ids = checked
    let lastChecked = roles.lastIndex { ids.contains($0.id) && $0.id != lead?.id }
    return VStack(alignment: .leading, spacing: 0) {
      ForEach(Array(roles.enumerated()), id: \.element.id) { index, role in
        let isLead = role.id == lead?.id
        let checked = isLead || ids.contains(role.id)
        Button {
          guard !isLead else { return }
          var next = ids
          if next.contains(role.id) { next.remove(role.id) } else { next.insert(role.id) }
          choose(.roles(next))
        } label: {
          HStack(spacing: 10) {
            TrunkLane(
              lead: isLead, trunkDown: isLead && lastChecked != nil, through: !isLead && (lastChecked.map { index < $0 } ?? false),
              branch: !isLead && ids.contains(role.id),
              end: lastChecked == index
            ).frame(width: 22)
            if isLead {
              Color.clear.frame(width: 14)
            } else {
              Image(systemName: checked ? "checkmark.square.fill" : "square")
                .font(.system(size: 13)).foregroundStyle(checked ? Palette.black : Palette.fog)
                .frame(width: 14)
            }
            if !isLead { RoleMark(symbol: role.definition.symbol, size: 14) } else { Color.clear.frame(width: 14) }
            // The name keeps one line; the model line gives way first.
            Text(role.definition.name).font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
              .lineLimit(1).fixedSize()
            if isLead {
              Text("Always included").font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.ink)
                .fixedSize().padding(.horizontal, 5).frame(height: 16).background(RoundedRectangle(cornerRadius: 3).fill(Palette.soft))
            }
            Spacer(minLength: 8)
            ModelLine(model: role.definition.model, effort: role.definition.effort)
              .frame(maxWidth: 196, alignment: .leading)
            Group {
              if let reason = role.tool_unavailability {
                CutTag(text: "Unavailable").tip(reason)
              } else if let hot = self.model.hotWindow(role.definition.model) {
                Label(hot, systemImage: "exclamationmark.triangle").labelStyle(.titleAndIcon)
              } else {
                Text("")
              }
            }
            .font(Typeface.text(11, .medium)).foregroundStyle(Palette.red).frame(width: 62, alignment: .trailing)
          }
          .padding(.horizontal, 12).frame(height: 38).contentShape(Rectangle())
        }
        .buttonStyle(.tactile)
        // The row button flattens its label for accessibility, so the reason
        // goes on the row itself. A tip with no reason adds nothing.
        .tip(role.tool_unavailability ?? "")
        // The Lead row stays at full contrast; pressing it changes nothing.
        .modifier(LeadHint(lead: isLead))
      }
      Divider().overlay(Palette.rule)
      if adding {
        NewRoleForm(model: model) { role in
          adding = false
          choose(.roles(ids.union([role.id])))
        } cancel: {
          adding = false
        }
      } else {
        Button {
          adding = true
        } label: {
          Label("New role", systemImage: "plus").font(Typeface.text(12.5, .semibold))
            .foregroundStyle(Palette.black)
        }
        .buttonStyle(.tactile(.ghost))
        .padding(.horizontal, 14).padding(.vertical, 10)
      }
    }
  }

  // Saving names this pick and adds it to Roles & teams; the task then uses that crew.
  @ViewBuilder private var footer: some View {
    HStack(spacing: 8) {
      if saving {
        TextField("Team name", text: $crewName).textFieldStyle(.plain).font(Typeface.text(12.5))
          .padding(.horizontal, 8).frame(height: 28)
          .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(naming ? Palette.brand : Palette.rule))
          .focused($naming).onSubmit(save)
          .onExitCommand { saving = false }
        Button("Cancel") { saving = false }.buttonStyle(DialogButton(kind: .secondary))
        Button("Save", action: save).buttonStyle(DialogButton(kind: .primary))
          .disabled(crewName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.busy)
      } else {
        Button("Save as team…") {
          crewName = ""
          saving = true
          naming = true
        }
        .buttonStyle(.tactile(.ghost)).font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
        .disabled(model.leadRoleReference == nil || model.busy)
        Spacer()
        settingsLink("Edit roles in Settings")
      }
    }
    .padding(.horizontal, 12).frame(height: 48)
  }

  private func save() {
    let name = crewName.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !name.isEmpty, let lead = model.leadRoleReference else { return }
    let extra = model.roleList.filter { checked.contains($0.id) && $0.id != lead.id }.map { RoleBinding(role: $0.reference) }
    model.createCrew(name: name, bindings: [RoleBinding(role: lead, required: true)] + extra) { crew in
      saving = false
      custom = false
      choose(.team(crew.reference.id))
    }
  }
}

private struct LeadHint: ViewModifier {
  let lead: Bool
  func body(content: Content) -> some View {
    if lead { content.accessibilityHint("The Lead is always included") } else { content }
  }
}

// A role made from the picker: a mark, a name, its model and effort, and
// instructions. It joins this task's choice; crews stay as they are.
private struct NewRoleForm: View {
  let model: AppModel
  let created: (RoleRevision) -> Void
  let cancel: () -> Void
  @State private var draft = RoleDefinition(name: "", instructions: "")
  @FocusState private var naming: Bool

  private var capabilities: [ModelCapability] { model.crews?.models ?? [] }
  private var ready: Bool {
    guard !draft.name.trimmingCharacters(in: .whitespaces).isEmpty, let chosen = draft.model else { return false }
    return ExecutionFields.supports(capabilities, chosen, draft.effort)
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack(spacing: 4) {
        ForEach(pickerSymbols, id: \.self) { symbol in
          Button { draft.symbol = symbol } label: {
            RoleMark(symbol: symbol, size: 14).frame(width: 26, height: 26)
              .overlay(
                RoundedRectangle(cornerRadius: 6).strokeBorder(draft.symbol == symbol ? Palette.brand : .clear))
              .contentShape(Rectangle())
          }
          .buttonStyle(.tactile)
          .accessibilityLabel(symbol.rawValue)
          .accessibilityAddTraits(draft.symbol == symbol ? .isSelected : [])
        }
      }
      TextField("Role name", text: $draft.name).textFieldStyle(.plain).font(Typeface.text(13))
        .padding(.horizontal, 10).frame(height: 32)
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(naming ? Palette.brand : Palette.rule))
        .focused($naming)
      ExecutionFields(capabilities: capabilities, model: $draft.model, effort: $draft.effort, speed: $draft.speed)
      ZStack(alignment: .topLeading) {
        if draft.instructions.isEmpty {
          Text("What this role does. For example: check keyboard navigation and color contrast, and list fixes by file and line.")
            .font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.horizontal, 11).padding(.vertical, 8)
            .allowsHitTesting(false)
        }
        TextEditor(text: $draft.instructions).font(Typeface.text(12.5)).scrollContentBackground(.hidden)
          .editorFind()
          .padding(6)
      }
      .frame(height: 64)
      .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.rule))
      HStack(spacing: 8) {
        Text("Sent to this role's model as written").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        Spacer()
        Button("Cancel", action: cancel).buttonStyle(DialogButton(kind: .secondary)).keyboardShortcut(.cancelAction)
        Button("Create") {
          model.createRole(draft, into: []) { created($0) }
        }
        .buttonStyle(DialogButton(kind: .primary)).disabled(!ready || model.busy)
      }
    }
    .padding(14)
    .onAppear { naming = true }
  }
}

// The Lead is the trunk node; checked roles join it as branches.
private struct TrunkLane: View {
  let lead: Bool
  var trunkDown = false
  let through: Bool
  let branch: Bool
  let end: Bool
  var body: some View {
    GeometryReader { geometry in
      let h = geometry.size.height
      let x: CGFloat = 10.5
      ZStack(alignment: .topLeading) {
        if lead {
          if trunkDown {
            Path { p in
              p.move(to: CGPoint(x: x, y: h / 2))
              p.addLine(to: CGPoint(x: x, y: h))
            }.stroke(Palette.trunk, lineWidth: 3)
          }
          Circle().fill(Palette.sheet).overlay(Circle().strokeBorder(Palette.trunk, lineWidth: 2.5))
            .overlay(RoleMark(symbol: .compass, size: 11, weight: 1.9, color: Palette.trunk))
            .frame(width: 20, height: 20).position(x: x, y: h / 2)
        }
        if through {
          Path { p in
            p.move(to: CGPoint(x: x, y: 0))
            p.addLine(to: CGPoint(x: x, y: h))
          }.stroke(Palette.trunk, lineWidth: 3)
        }
        if end {
          Path { p in
            p.move(to: CGPoint(x: x, y: 0))
            p.addLine(to: CGPoint(x: x, y: h / 2 - 8))
          }.stroke(Palette.trunk, lineWidth: 3)
        }
        if branch {
          Path { p in
            p.move(to: CGPoint(x: x, y: h / 2 - 9))
            p.addQuadCurve(to: CGPoint(x: x + 9, y: h / 2), control: CGPoint(x: x, y: h / 2))
            p.addLine(to: CGPoint(x: x + 20, y: h / 2))
          }.stroke(Palette.trunk, style: StrokeStyle(lineWidth: 2, lineCap: .round))
        }
      }
    }
  }
}

struct ModelLine: View {
  let model: ModelIdentity?
  let effort: Effort?
  var body: some View {
    HStack(spacing: 6) {
      if let model {
        ProviderMark(provider: model.provider, size: 6)
        Text(model.model).font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.fog).lineLimit(1)
        if let effort = EffortText.text(effort) {
          Text(effort).font(Typeface.text(10)).monospacedDigit().foregroundStyle(Palette.fog)
            .padding(.horizontal, 4)
            .overlay(RoundedRectangle(cornerRadius: 3).strokeBorder(Palette.rule))
        }
      } else {
        Text("Choose a model").font(Typeface.text(11.5)).foregroundStyle(Palette.red)
      }
    }
  }
}
