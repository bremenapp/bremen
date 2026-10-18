import SwiftUI

// New task (canvas board 1) and the crew picker (board 2).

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
  @ObservedObject var model: AppModel
  var connect: () -> Void = {}
  let created: () -> Void
  @State private var picking = false
  @State private var launches = 0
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
        Mascot(size: 64, listening: model.newRequest.count, launches: launches)
        Text("What should we work on?").font(Typeface.text(26, .semibold)).foregroundStyle(Palette.black)
          .kerning(-0.5)
        projectChip
      }
      .padding(.bottom, 22)
      VStack(alignment: .leading, spacing: 8) {
        if let error = model.error {
          Label(error, systemImage: "exclamationmark.triangle").font(Typeface.text(12.5))
            .foregroundStyle(Palette.red).textSelection(.enabled)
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
    Menu {
      ForEach(model.home?.projects ?? [], id: \.self) { path in
        Button(mark(model.projectName(path), model.project == path)) { model.selectProject(path) }
      }
      Divider()
      Button(mark("No folder", model.project.isEmpty)) { model.selectNoFolder() }
      Button("Open folder…") { model.pickFolder() }.keyboardShortcut("o")
    } label: {
      Label(
        model.project.isEmpty ? "No folder" : model.projectName(model.project),
        systemImage: model.project.isEmpty ? "bubble.left" : "folder")
    }
    .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
    .font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
    .padding(.leading, 10).padding(.trailing, 24).frame(height: 28)
    .overlay(alignment: .trailing) {
      Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
        .foregroundStyle(Palette.fog).padding(.trailing, 10).allowsHitTesting(false)
    }
    .help(model.project.isEmpty ? "Chat without a project folder" : abbreviated(model.project))
  }

  private var composer: some View {
    VStack(alignment: .leading, spacing: 10) {
      ZStack(alignment: .topLeading) {
        if model.newRequest.isEmpty {
          Text("Describe the task").font(Typeface.text(14)).foregroundStyle(Palette.faint)
            .padding(.leading, EditorInset.leading).allowsHitTesting(false)
        }
        TextEditor(text: $model.newRequest)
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
            .foregroundStyle(sendable ? Palette.sheet : Palette.faint).frame(width: 32, height: 32)
            .background(Circle().fill(sendable ? Palette.black : Palette.soft))
        }
        .buttonStyle(.tactile(.solid, radius: 16)).keyboardShortcut(.return, modifiers: .command)
        .disabled(!sendable).help("↩ to send and run, ⇧↩ for a new line").accessibilityLabel("Send and run")
      }
    }
    .padding(.top, 14).padding(.leading, 12).padding(.trailing, 10).padding(.bottom, 10)
    .inputCard()
  }

  // New Git tasks always get their own workspace; only the starting branch is a
  // choice, and it starts on the repository's default branch.
  private var branchChip: some View {
    let git = model.projectInfo?.git
    return Menu {
      ForEach(git?.branches ?? []) { branch in
        Button(mark(branch.name + (branch.default ? " (default)" : ""), branch.reference == selectedBranch?.reference)) {
          model.base = branch.default ? "" : branch.reference
        }
      }
      if git?.truncated == true {
        Text("Showing some branches")
      }
    } label: {
      Label(branchName ?? "Default branch", systemImage: "arrow.triangle.branch")
    }
    .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
    .font(Typeface.mono(12)).foregroundStyle(Palette.ink)
    .padding(.leading, 10).padding(.trailing, 24).frame(height: 28)
    .overlay(alignment: .trailing) {
      Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
        .foregroundStyle(Palette.fog).padding(.trailing, 10).allowsHitTesting(false)
    }
    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.rule))
    .help("Branch to start from. Work happens in a separate worktree, so files in this folder don't change")
  }

  private func mark(_ title: String, _ on: Bool) -> String { (on ? "✓ " : "   ") + title }

  private var selectedBranch: GitBranchRow? {
    let branches = model.projectInfo?.git?.branches ?? []
    return model.base.isEmpty
      ? branches.first { $0.default } : branches.first { $0.reference == model.base }
  }
  private var branchName: String? { selectedBranch?.name }

  private var crewChip: some View {
    Button {
      picking.toggle()
    } label: {
      HStack(spacing: 6) {
        Text(chosenName).font(Typeface.text(12.5)).foregroundStyle(Palette.ink).lineLimit(1)
          .padding(.trailing, 2)
        ForEach(Array(chosenSymbols.prefix(5).enumerated()), id: \.offset) { _, symbol in
          RoleMark(symbol: symbol, size: 13)
        }
        Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
          .foregroundStyle(Palette.ink)
      }
      .padding(.horizontal, 10).frame(height: 28)
      .overlay(
        RoundedRectangle(cornerRadius: 8).strokeBorder(picking ? Palette.black : Palette.rule))
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile)
    .help("Choose who works on it")
    .accessibilityLabel("Crew, \(chosenName)")
    .popover(isPresented: $picking, arrowEdge: .top) {
      CrewPicker(model: model, choice: resolvedChoice) { model.newChoice = $0 }
    }
  }

  private var resolvedChoice: CrewChoice? {
    if let choice = model.newChoice { return choice }
    guard let id = model.home?.default_team else { return nil }
    return .team(id)
  }

  // Which crew is picked, readable without opening the picker.
  private var chosenName: String {
    switch resolvedChoice {
    case .team(let reference):
      // Home names the crews before the crew list loads.
      return model.savedTeams.first { $0.reference.id == reference.id }?.config.name
        ?? model.teams.first { $0.reference.id == reference.id }?.config["name"].text ?? "Crew"
    case .roles(let ids):
      return ids.subtracting([model.leadRoleReference?.id].compactMap { $0 }).isEmpty ? "Lead only" : "Custom crew"
    case nil:
      return "Crew"
    }
  }

  private var chosenSymbols: [RoleSymbol] {
    switch resolvedChoice {
    case .team(let reference):
      return model.savedTeams.first { $0.reference.id == reference.id }?.config.roles.map(\.symbol)
        ?? [.compass]
    case .roles(let ids):
      return [.compass] + model.roleList.filter { ids.contains($0.id) }.map(\.definition.symbol)
    case nil:
      return [.compass]
    }
  }

  private var selection: CrewSelection? {
    switch resolvedChoice {
    case .team(let reference):
      return .team(reference)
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
    launches += 1
    model.createTask(crew: selection) { created() }
  }

  private func abbreviated(_ path: String) -> String {
    let home = NSHomeDirectory()
    return path.hasPrefix(home) ? "~" + path.dropFirst(home.count) : path
  }
}

// MARK: Creation

// While the host prepares the task's own workspace (canvas board 1b): the
// request, the two steps, and a way out. Running in the project folder is a
// per-task exception, offered only while creation can still stop.
// The task's conversation while its workspace is made: the request as the
// first message, then the steps as quiet activity lines, as the task screen
// will show it once the workspace is ready.
private struct CreationThread: View {
  @ObservedObject var model: AppModel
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
            Label(error, systemImage: "exclamationmark.triangle").font(Typeface.text(12.5))
              .foregroundStyle(Palette.red).textSelection(.enabled)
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
    model.newRequest.split(separator: "\n").first.map(String.init) ?? model.newRequest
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
            Circle().strokeBorder(Palette.black, style: StrokeStyle(lineWidth: 1.2, dash: [2, 1.6]))
              .frame(width: 8, height: 8)
            Text("Stopping").font(Typeface.text(12)).foregroundStyle(Palette.fog)
          }
        } else {
          if !chat {
          Button("Work in this folder", action: model.continueWithoutWorktree)
            .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
            .help("This task works directly in the project folder. Edits can mix with other tasks touching the same files")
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
      Text(chat ? "You can reply once it starts" : "You can reply once the worktree is ready").font(Typeface.text(13.5)).foregroundStyle(Palette.faint)
      Spacer()
      Image(systemName: "arrow.up").font(.system(size: 13, weight: .bold)).foregroundStyle(Palette.faint)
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
          // Lime marks what is happening now, as on the sidebar and trunk.
          Circle().fill(Palette.lime).overlay(Circle().strokeBorder(Palette.onLime, lineWidth: 1.2))
            .frame(width: 9, height: 9)
        } else {
          Circle().strokeBorder(Palette.faint, lineWidth: 1).frame(width: 8, height: 8)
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
        // An unconfirmed stop keeps the saved task locked; it cannot be opened yet.
        if let id = creation.retained_task_id, creation.stop_confirmed != false {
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

private struct CrewPicker: View {
  @ObservedObject var model: AppModel
  let choice: CrewChoice?
  let choose: (CrewChoice) -> Void
  @State private var tab = 0
  @State private var adding = false

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack {
        SlidingSegments(options: [(0, "Crews"), (1, "Roles")], selection: $tab).frame(width: 128)
        Spacer()
        Text(countLabel).font(Typeface.text(12)).foregroundStyle(Palette.fog)
      }
      .padding(.horizontal, 12).padding(.vertical, 10)
      Divider().overlay(Palette.rule)
      // One fixed height for both tabs: the popover can open upward, so a
      // height change would move the tabs under the pointer.
      ScrollView {
        if model.crews == nil {
          WorkingDot().frame(maxWidth: .infinity).padding(20)
        } else if tab == 0 {
          teamList
        } else {
          roleList
        }
      }
      .frame(height: 380)
    }
    .frame(width: 520)
    .background(Palette.sheet)
    .onAppear {
      if case .roles = choice { tab = 1 }
      if model.crews == nil { model.loadCrews() }
    }
  }

  private var countLabel: String {
    switch choice {
    case .roles(let ids):
      let extra = ids.subtracting([model.leadRoleReference?.id ?? -1]).count
      return extra == 0 ? "Lead only" : "Lead + \(extra)"
    case .team(let reference):
      return model.savedTeams.first { $0.reference.id == reference.id }?.config.name ?? ""
    case nil:
      return ""
    }
  }

  private var teamList: some View {
    VStack(alignment: .leading, spacing: 0) {
      ForEach(model.savedTeams) { team in
        let selected = choice == .team(team.reference)
        Button {
          choose(.team(team.reference))
        } label: {
          HStack(spacing: 10) {
            Image(systemName: selected ? "largecircle.fill.circle" : "circle")
              .font(.system(size: 13)).foregroundStyle(selected ? Palette.black : Palette.faint)
            Text(team.config.name).font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
            if team.reference.id == model.home?.default_team.id {
              Text("Default").font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.Solid.text)
                .padding(.horizontal, 6).frame(height: 18).background(Capsule().fill(Palette.Solid.fill))
            }
            Spacer(minLength: 8)
            HStack(spacing: 6) {
              ForEach(team.config.roles) { member in
                RoleMark(symbol: member.symbol, size: 13)
                  .help(member.name)
              }
            }
          }
          .padding(.horizontal, 12).frame(height: 40).contentShape(Rectangle())
        }
        .buttonStyle(.tactile)
        Divider().overlay(Palette.rule).padding(.leading, 12)
      }
    }
  }

  private var roleList: some View {
    let lead = model.leadRoleReference
    let roles = model.roleList.sorted { a, b in
      (a.id == lead?.id ? 0 : 1, a.id) < (b.id == lead?.id ? 0 : 1, b.id)
    }
    let ids: Set<Int64> = { if case .roles(let ids) = choice { ids } else { [] } }()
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
              Image(systemName: "lock.fill").font(.system(size: 9)).foregroundStyle(Palette.fog)
                .frame(width: 14)
            } else {
              Image(systemName: checked ? "checkmark.square.fill" : "square")
                .font(.system(size: 13)).foregroundStyle(checked ? Palette.black : Palette.faint)
                .frame(width: 14)
            }
            if !isLead { RoleMark(symbol: role.definition.symbol, size: 14) } else { Color.clear.frame(width: 14) }
            Text(role.definition.name).font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
            if isLead {
              Text("Always included").font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.ink)
                .padding(.horizontal, 5).frame(height: 16).background(RoundedRectangle(cornerRadius: 3).fill(Palette.soft))
            }
            Spacer(minLength: 8)
            ModelLine(model: role.definition.model, effort: role.definition.effort)
              .frame(width: 196, alignment: .leading)
            Group {
              if let reason = role.tool_unavailability {
                CutTag(text: "Unavailable").help(reason)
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
        // goes on the row itself. On macOS a hint also becomes AXHelp, even an
        // empty one, so only the Lead row sets a hint.
        .help(role.tool_unavailability ?? "")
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
        HStack(spacing: 8) {
          Button {
            adding = true
          } label: {
            Label("New role", systemImage: "plus").font(Typeface.text(12.5, .semibold))
              .foregroundStyle(Palette.black)
          }
          .buttonStyle(.tactile(.ghost))
          Spacer()
          Text("Edit or delete roles on the Crews screen").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
      }
    }
  }
}

private struct LeadHint: ViewModifier {
  let lead: Bool
  func body(content: Content) -> some View {
    if lead { content.accessibilityHint("The Lead is always included") } else { content }
  }
}

// A role made from the picker (canvas board 2): a mark, a name, its model and
// effort, and instructions. It joins this task's choice; crews stay as they are.
private struct NewRoleForm: View {
  @ObservedObject var model: AppModel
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
                RoundedRectangle(cornerRadius: 6).strokeBorder(draft.symbol == symbol ? Palette.black : .clear))
              .contentShape(Rectangle())
          }
          .buttonStyle(.tactile)
          .accessibilityLabel(symbol.rawValue)
          .accessibilityAddTraits(draft.symbol == symbol ? .isSelected : [])
        }
      }
      TextField("Role name", text: $draft.name).textFieldStyle(.plain).font(Typeface.text(13))
        .padding(.horizontal, 10).frame(height: 32)
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(naming ? Palette.black : Palette.rule))
        .focused($naming)
      ExecutionFields(capabilities: capabilities, model: $draft.model, effort: $draft.effort, speed: $draft.speed)
      ZStack(alignment: .topLeading) {
        if draft.instructions.isEmpty {
          Text("What this role does. For example: check keyboard navigation and color contrast, and list fixes by file and line.")
            .font(Typeface.text(12.5)).foregroundStyle(Palette.faint).padding(.horizontal, 11).padding(.vertical, 8)
            .allowsHitTesting(false)
        }
        TextEditor(text: $draft.instructions).font(Typeface.text(12.5)).scrollContentBackground(.hidden)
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

// The Lead is the trunk node; checked roles join it as branches (canvas board 2).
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
