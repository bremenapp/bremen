import SwiftUI

// New task: the goal, the team and where it works.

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
  let created: () -> Void
  @FocusState private var focused: Bool

  var body: some View {
    GeometryReader { screen in
      VStack(spacing: 0) {
        ZStack {
        RoundedRectangle(cornerRadius: 16).fill(Palette.markTile)
        ProductMark().fill(Palette.brassFill).frame(width: 46, height: 46)
      }
      .frame(width: 64, height: 64).padding(.bottom, 20)
      Text("What should we work on?").font(Typeface.text(24, .semibold)).tracking(-0.3).foregroundStyle(Palette.ink)
        .padding(.bottom, 26)
      VStack(alignment: .leading, spacing: 10) {
        if let error = model.error { ErrorLine(text: error, opensSettings: model.errorOpensSettings) { model.error = nil } }
        if let creation = model.creation {
          HStack(spacing: 8) {
            if creation.active { Spinner(size: 12) }
            VStack(alignment: .leading, spacing: 2) {
              Text(creation.state == "failed" ? "Couldn't create a worktree" : "Creating a worktree")
              if let retry = retryOffer(creation) { WorkspaceRetryNote(retry: retry) }
            }
            Spacer()
            Button(creation.active ? "Stop" : "Try again") {
              if creation.active {
                model.cancelCreation()
              } else if retryOffer(creation) != nil {
                model.dismissCreation()
                model.retryWorkspace()
              } else {
                model.dismissCreation()
                send()
              }
            }
            .buttonStyle(.tactile(.ghost)).font(Typeface.text(14, .medium))
          }
          .font(Typeface.text(14)).foregroundStyle(Palette.ink).padding(.horizontal, 14).frame(minHeight: 44).inputCard()
          .task(id: creation.retained_task_id) { if let id = creation.retained_task_id { model.loadWorkspaceRetry(id) } }
        } else {
          card
        }
        if model.home?.clients.isEmpty == true {
          Button("Connect Claude or Codex", action: connect)
            .buttonStyle(.tactile(.ghost)).font(Typeface.text(12)).foregroundStyle(Palette.quiet)
        } else if !model.project.isEmpty, model.projectInfo != nil, model.projectInfo?.git == nil {
          Text("Choose a folder that is a Git repository.").font(Typeface.text(12)).foregroundStyle(Palette.red)
        }
      }
      .frame(maxWidth: 680).padding(.horizontal, 28)
      }
      // Product decision: the mark, heading and empty composer (about 250pt)
      // center at 42% of the height, so more space sits below than above. The
      // top stays fixed while typing, so the composer grows downward.
      .padding(.top, max(40, screen.size.height * 0.42 - 125)).frame(maxWidth: .infinity)
    }
    .background(Palette.sheet)
    .onAppear { model.loadCrews(); focused = true }
    .onChange(of: model.opened) { _, opened in if opened { model.loadCrews() } }
  }
  private func retryOffer(_ creation: TaskCreation) -> WorkspaceRetryInfoData.Retry? {
    guard let id = creation.retained_task_id, model.workspaceRetry?.task == id else { return nil }
    return model.workspaceRetry?.info
  }
  private var card: some View {
    VStack(alignment: .leading, spacing: 12) {
      AttachmentChips(items: model.newAttachments) { model.removeAttachment($0, newTask: true) }
      ZStack(alignment: .topLeading) {
        if model.newRequest.isEmpty {
          Text("Describe the goal").foregroundStyle(Palette.fog).padding(.leading, EditorInset.leading).allowsHitTesting(false)
        }
        TextEditor(text: $model.newRequest)
          .scrollContentBackground(.hidden).scrollIndicators(.never)
          .frame(minHeight: 40, maxHeight: 180).fixedSize(horizontal: false, vertical: true)
          .focused($focused).acceptsAttachments(model, newTask: true).accessibilityLabel("Describe the goal")
          .sendsOnReturn($model.newRequest) { if sendable { send() } }
      }
      .font(Typeface.text(16)).padding(.leading, -2.5).padding(.top, 4)
      HStack(spacing: 14) {
        Chooser(width: 372, sections: { teamChoices }) {
          HStack(spacing: 7) {
            Text(teamName).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
            Image(systemName: "chevron.down").font(.system(size: 8, weight: .regular)).foregroundStyle(Palette.quiet)
          }
          .padding(.horizontal, 11).frame(height: 30).background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
        }
        .accessibilityLabel("Team, " + teamName)
        HStack(spacing: 8) {
          Chooser(width: 300, sections: { folderChoices }) {
            HStack(spacing: 7) {
              Glyph(kind: .folder, size: 13)
              Text(model.project.isEmpty ? "No folder" : model.projectName(model.project)).font(Typeface.text(14)).lineLimit(1)
            }
            .foregroundStyle(Palette.quiet)
          }
          .accessibilityLabel("Folder")
          if model.projectInfo?.git != nil {
            Chooser(width: 300, filterPrompt: "Filter branches", sections: { branchChoices }) {
              HStack(spacing: 6) {
                Text(branchName).font(Typeface.text(14)).foregroundStyle(Palette.fog).lineLimit(1)
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .regular)).foregroundStyle(Palette.quiet)
              }
            }
            .accessibilityLabel("Starting branch")
          }
        }
        Spacer(minLength: 4)
        Button(action: send) { SendButton(on: sendable) }
          .buttonStyle(.tactile(.solid, radius: 8)).disabled(!sendable)
          .keyboardShortcut(.return, modifiers: .command).accessibilityLabel("Send")
      }
    }
    .padding(EdgeInsets(top: 14, leading: 14, bottom: 10, trailing: 10)).inputCard()
  }
  private var teamName: String {
    if case .team(let id) = model.newChoice { return model.savedTeams.first { $0.id == id }?.config.name ?? "Let Lead choose" }
    return "Let Lead choose"
  }
  private var teamChoices: [ChoiceSection] {
    let choice = model.newChoice
    return [
      ChoiceSection(choices: [Choice(id: "lead", title: "Let Lead choose", selected: choice == nil, lead: true) { model.newChoice = nil }]),
      ChoiceSection(choices: model.savedTeams.map { team in
        Choice(id: "\(team.id)", title: team.config.name, selected: choice == .team(team.id), strong: true) { model.newChoice = .team(team.id) }
      }),
    ]
  }
  private var folderChoices: [ChoiceSection] {
    [
      ChoiceSection(choices: [Choice(id: "none", title: "No folder", selected: model.project.isEmpty) { model.selectNoFolder() }]
        + (model.home?.projects ?? []).map { path in
          Choice(id: path, title: model.projectName(path), selected: model.project == path) { model.selectProject(path) }
        }),
      ChoiceSection(choices: [Choice(id: "pick", title: "Choose folder…") { model.pickFolder() }]),
    ]
  }
  private var branchChoices: [ChoiceSection] {
    [ChoiceSection(choices: (model.projectInfo?.git?.branches ?? []).map { branch in
      Choice(id: branch.reference, title: branch.name, selected: branch.name == branchName) { model.base = branch.reference }
    })]
  }
  private var branchName: String {
    let rows = model.projectInfo?.git?.branches ?? []
    return (model.base.isEmpty ? rows.first { $0.default } : rows.first { $0.reference == model.base })?.name ?? "Default branch"
  }
  private var sendable: Bool {
    model.opened && !model.busy && model.home?.clients.isEmpty == false
      && (model.project.isEmpty || model.projectInfo?.git != nil)
      && !model.newRequest.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }
  private func send() {
    guard sendable else { return }
    model.createTask { created() }
  }
}
