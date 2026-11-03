import SwiftUI

// Teams are lists of roles; a role's name, instructions, model and effort live on
// the role, and every team using it shares them. Changes apply to new tasks.
struct TeamsScreen: View {
  private enum Tab { case teams, roles }
  let model: AppModel
  @Environment(ModalCenter.self) private var modal
  @State private var tab = Tab.teams
  @State private var team: Int64?
  @State private var role: Int64?
  @State private var naming = false
  @State private var name = ""
  private var shownTeam: ExecutionSnapshot? { model.savedTeams.first { $0.id == team } ?? model.savedTeams.first }
  private var shownRole: RoleRevision? { model.roleList.first { $0.id == role } ?? model.roleList.first }

  var body: some View {
    HStack(spacing: 0) {
      VStack(alignment: .leading, spacing: 16) {
        SlidingSegments(options: [(Tab.teams, "Teams"), (Tab.roles, "Roles")], selection: $tab)
        VStack(alignment: .leading, spacing: 0) {
          if tab == .teams {
            ForEach(model.savedTeams) { item in
              row(item.config.name, on: item.id == shownTeam?.id) { team = item.id }
            }
            add("New team") { name = ""; naming = true }
          } else {
            ForEach(model.roleList) { item in
              row(item.definition.name, symbol: item.definition.symbol, on: item.id == shownRole?.id) { role = item.id }
            }
            add("New role", action: newRole)
          }
        }
        Spacer()
      }
      .padding(EdgeInsets(top: 30, leading: 22, bottom: 16, trailing: 12)).frame(width: 210).background(TitlebarBackground())
      Rectangle().fill(Palette.rule).frame(width: 1)
      Group {
        if tab == .roles, let shownRole {
          RoleDetail(model: model, role: shownRole).id(shownRole.id)
        } else if tab == .teams, let shownTeam {
          TeamDetail(model: model, team: shownTeam, delete: delete)
        } else {
          Spacer()
        }
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
    .background(Palette.sheet).onAppear { model.loadCrews() }
    .alert("New team", isPresented: $naming) {
      TextField("Team name", text: $name)
      Button("Cancel", role: .cancel) {}
      Button("Create") {
        if let lead = model.leadRoleReference {
          model.createCrew(name: name, bindings: [RoleBinding(role: lead, required: true)]) { team = $0.id }
        }
      }
      .disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
    }
  }
  private func row(_ name: String, symbol: RoleSymbol? = nil, on: Bool, action: @escaping () -> Void) -> some View {
    Button(action: action) {
      HStack(spacing: 8) {
        if let symbol { RoleTile(symbol: symbol, size: 18) }
        Text(name).font(Typeface.text(13, on ? .medium : .regular)).foregroundStyle(Palette.ink).lineLimit(1)
        Spacer(minLength: 0)
      }
      .padding(.horizontal, 10).frame(height: 30)
      .background { if on { RoundedRectangle(cornerRadius: 7).fill(Palette.sheetSelection) } }
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 7))
  }
  private func add(_ title: String, action: @escaping () -> Void) -> some View {
    Button(title, action: action).buttonStyle(.tactile(.ghost)).font(Typeface.text(13)).foregroundStyle(Palette.fog)
      .padding(.horizontal, 10).padding(.top, 12)
  }
  private func newRole() {
    let lead = model.roleList.first { $0.id == model.leadRoleReference?.id }?.definition
    var draft = RoleDefinition(name: "New role", instructions: "")
    draft.model = lead?.model
    draft.effort = lead?.effort
    model.createRole(draft, into: []) { role = $0.id }
  }
  private func delete(_ item: ExecutionSnapshot) {
    let replacement = item.id == model.home?.default_team.id ? model.savedTeams.first { $0.id != item.id }?.id : nil
    modal.confirm(title: "Delete \(item.config.name)?", message: "Tasks that used it keep their roles.", action: "Delete") {
      model.deleteCrew(item, replacement: replacement)
    }
  }
}

private struct TeamDetail: View {
  let model: AppModel
  let team: ExecutionSnapshot
  let delete: (ExecutionSnapshot) -> Void
  private var members: [RoleRevision] {
    team.config.roles.compactMap { member in model.roleList.first { $0.id == member.definition?.id } }
  }
  private var others: [RoleRevision] { model.roleList.filter { role in !members.contains { $0.id == role.id } } }
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 0) {
        HStack(alignment: .firstTextBaseline) {
          Text(team.config.name).font(Typeface.text(20, .semibold)).foregroundStyle(Palette.ink)
          Spacer()
          if model.savedTeams.count > 1 {
            Button("Delete") { delete(team) }.buttonStyle(.tactile(.ghost)).font(Typeface.text(13)).foregroundStyle(Palette.fog)
          }
        }
        .padding(.bottom, 29)
        HStack(spacing: 0) {
          Text("Role").padding(.leading, 58)
          Spacer()
          Text("Model").frame(width: 248, alignment: .leading)
        }
        .font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(.bottom, 11)
        Rectangle().fill(Palette.rule).frame(height: 1)
        ForEach(members) { role in
          TeamRole(role: role, removable: role.id != model.leadRoleReference?.id && !model.busy) {
            model.setCrewMembers(team, team.config.roles.compactMap(RoleBinding.init).filter { $0.role.id != role.id })
          }
        }
        if !others.isEmpty {
          Chooser(width: 240, sections: {
            [ChoiceSection(choices: others.map { role in
              Choice(id: "\(role.id)", title: role.definition.name) {
                model.setCrewMembers(team, team.config.roles.compactMap(RoleBinding.init) + [RoleBinding(role: role.reference)])
              }
            })]
          }) {
            Text("Add role").font(Typeface.text(13, .medium)).foregroundStyle(Palette.ink)
          }
          .padding(.top, 18)
        }
      }
      .padding(EdgeInsets(top: 34, leading: 48, bottom: 32, trailing: 48)).frame(maxWidth: 830, alignment: .leading)
    }
  }
}

private struct TeamRole: View {
  let role: RoleRevision
  let removable: Bool
  let remove: () -> Void
  @State private var hovering = false
  var body: some View {
    HStack(spacing: 0) {
      RoleTile(symbol: role.definition.symbol, size: 28).padding(.trailing, 30)
      Text(role.definition.name).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.ink)
      Spacer()
      HStack {
        ModelName(model: role.definition.model)
        Spacer()
        if removable {
          Button("Remove", action: remove).buttonStyle(.tactile(.ghost)).font(Typeface.text(13)).foregroundStyle(Palette.fog)
            .opacity(hovering ? 1 : 0)
        }
      }
      .frame(width: 248)
    }
    .frame(height: 58).contentShape(Rectangle())
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
    .onHover { hovering = $0 }
    // Remove shows on hover; VoiceOver and Full Keyboard Access reach it as an action.
    .accessibilityElement(children: .combine)
    .accessibilityActions { if removable { Button("Remove", action: remove) } }
  }
}

struct ModelName: View {
  let model: ModelIdentity?
  var body: some View {
    HStack(spacing: 7) {
      if let model {
        ProviderMark(provider: model.provider, size: 6)
        Text(model.title).font(Typeface.text(13)).foregroundStyle(Palette.ink).lineLimit(1)
      } else {
        Text("Choose a model").font(Typeface.text(13)).foregroundStyle(Palette.red)
      }
    }
  }
}

// A role's fields save as they change; there is no Save.
private struct RoleDetail: View {
  let model: AppModel
  let role: RoleRevision
  @Environment(ModalCenter.self) private var modal
  @State private var draft = RoleDefinition(name: "", instructions: "")
  @State private var saveError: String?
  // Product decision: typing saves after a short pause.
  private static let saveDelay = Duration.milliseconds(700)
  private var capabilities: [ModelCapability] {
    (model.crews?.models ?? []).filter { $0.model.provider != "antigravity" }
  }
  private var capability: ModelCapability? { capabilities.first { $0.model == draft.model } }
  private var lead: Bool { role.id == model.leadRoleReference?.id }
  private var builtIn: Bool { model.home?.recommendations?.roles.contains { $0.name == role.definition.name } == true }
  private var usedIn: [String] {
    model.savedTeams.filter { team in team.config.roles.contains { $0.definition?.id == role.id } }.map(\.config.name)
  }
  private var levels: [String] { if case .levels(let levels) = capability?.effort { levels } else { [] } }
  private var unsaved: Bool {
    draft != role.definition && !draft.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }
  private func save() { model.updateRole(role, draft, formError: { saveError = $0 }) }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 0) {
        HStack(spacing: 12) {
          RoleTile(symbol: draft.symbol, size: 28)
          if lead {
            Text(draft.name).font(Typeface.text(20, .semibold)).foregroundStyle(Palette.ink)
          } else {
            TextField("Role name", text: $draft.name).textFieldStyle(.plain).font(Typeface.text(20, .semibold))
          }
          Spacer()
          if builtIn {
            Button("Reset") { model.resetRole(role) { draft = $0.definition } }
              .buttonStyle(.tactile(.ghost)).font(Typeface.text(13)).foregroundStyle(Palette.quiet).padding(.trailing, 8)
          }
          if !lead {
            Button("Delete") {
              modal.confirm(title: "Delete \(role.definition.name)?", message: "Tasks that used it keep their settings.", action: "Delete") {
                model.deleteRole(role)
              }
            }
            .buttonStyle(.tactile(.ghost)).font(Typeface.text(13)).foregroundStyle(Palette.quiet)
          }
        }
        if !usedIn.isEmpty {
          Text("Used in " + ListFormatter.localizedString(byJoining: usedIn)).font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
            .padding(.leading, 40).padding(.top, 8)
        }
        field("Instructions", top: true) {
          TextEditor(text: $draft.instructions).font(Typeface.text(13)).lineSpacing(3).scrollContentBackground(.hidden)
            .padding(.leading, 7).padding(.trailing, 3).padding(.vertical, 12).frame(height: 104)
            .background(RoundedRectangle(cornerRadius: 10).fill(Palette.card))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Palette.rule))
        }
        .padding(.top, 30)
        field("Model") {
          Chooser(width: 260, filterPrompt: "Filter models", sections: {
            ModelChoices.sections(capabilities, checked: draft.model) { chosen in
              draft.model = chosen.model
              // A CLI may omit its default; an effort the new model also supports carries over.
              draft.effort = chosen.default_effort ?? draft.effort.flatMap { chosen.effort.supports($0) ? $0 : nil }
            }
          }) {
            HStack(spacing: 7) {
              ModelName(model: draft.model)
              Image(systemName: "chevron.down").font(.system(size: 8, weight: .bold)).foregroundStyle(Palette.quiet)
            }
          }
        }
        if levels.count > 1 {
          field("Effort") {
            EffortRail(levels: levels, tint: draft.model.map { Palette.provider($0.provider) } ?? Palette.ink,
              level: Binding(get: { EffortText.text(draft.effort) }, set: { draft.effort = $0.map(Effort.level) }))
          }
        }
        if let saveError { ErrorLine(text: saveError) { self.saveError = nil }.padding(.top, 14) }
      }
      .padding(EdgeInsets(top: 34, leading: 48, bottom: 32, trailing: 48)).frame(maxWidth: 816, alignment: .leading)
    }
    .onAppear { draft = role.definition }
    .onDisappear { if unsaved { save() } }
    .task(id: draft) {
      guard unsaved else { return }
      saveError = nil
      try? await Task.sleep(for: Self.saveDelay)
      if !Task.isCancelled { save() }
    }
  }
  private func field<Content: View>(_ title: String, top: Bool = false, @ViewBuilder _ content: () -> Content) -> some View {
    HStack(alignment: top ? .top : .center, spacing: 0) {
      Text(title).font(Typeface.text(13)).foregroundStyle(Palette.quiet).frame(width: 144, alignment: .leading).padding(.top, top ? 3 : 0)
      content()
      Spacer(minLength: 0)
    }
    .padding(.vertical, 12).frame(minHeight: 48)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
  }
}

// Product decision: effort is a 240pt rail with a stop per level. Names show only
// while it is being changed; at rest it stays still and unlabeled.
struct EffortRail: View {
  let levels: [String]
  let tint: Color
  @Binding var level: String?
  @State private var dragging = false
  @FocusState private var focused: Bool
  private static let width: CGFloat = 240

  private var index: Int { levels.firstIndex(of: level ?? "") ?? 0 }
  private func x(_ index: Int) -> CGFloat { Self.width * CGFloat(index) / CGFloat(max(1, levels.count - 1)) }

  var body: some View {
    ZStack(alignment: .leading) {
      Capsule().fill(Palette.ink.opacity(0.09)).frame(height: dragging ? 8 : 4)
      Capsule().fill(tint).frame(width: max(4, x(index)), height: dragging ? 8 : 4)
      ForEach(levels.indices, id: \.self) { stop in
        Circle().fill(stop < index ? Color.white.opacity(0.9) : Palette.ink.opacity(0.22)).frame(width: 4, height: 4)
          .offset(x: x(stop) - 2).opacity(stop == index ? 0 : 1)
      }
      Circle().fill(Palette.card).frame(width: dragging ? 20 : 16, height: dragging ? 20 : 16)
        .shadow(color: Palette.shade(light: 0.22, dark: 0.5), radius: 3, y: 1)
        .overlay(Circle().strokeBorder(focused ? Palette.ink : Color.clear, lineWidth: 1.5))
        .offset(x: x(index) - (dragging ? 10 : 8))
    }
    .frame(width: Self.width, height: 20)
    .overlay(alignment: .topLeading) {
      if dragging {
        ForEach(levels.indices, id: \.self) { stop in
          Text(levels[stop].capitalized).font(Typeface.text(11.5, stop == index ? .semibold : .regular))
            .foregroundStyle(stop == index ? Palette.ink : Palette.fog).fixedSize()
            .position(x: min(max(x(stop), 18), Self.width - 18), y: 34)
        }
      }
    }
    .contentShape(Rectangle())
    .gesture(
      DragGesture(minimumDistance: 0)
        .onChanged { value in
          withAnimation(Motion.ease) { dragging = true }
          let step = Self.width / CGFloat(max(1, levels.count - 1))
          let stop = min(levels.count - 1, max(0, Int((value.location.x / step).rounded())))
          if levels[stop] != level { level = levels[stop] }
        }
        .onEnded { _ in withAnimation(Motion.ease) { dragging = false } })
    .focusable().focusEffectDisabled().focused($focused)
    .onKeyPress(.leftArrow) { move(-1) }
    .onKeyPress(.rightArrow) { move(1) }
    .accessibilityElement().accessibilityLabel("Effort").accessibilityValue(level?.capitalized ?? "")
    .accessibilityAdjustableAction { direction in _ = move(direction == .increment ? 1 : -1) }
  }
  private func move(_ step: Int) -> KeyPress.Result {
    level = levels[min(levels.count - 1, max(0, index + step))]
    return .handled
  }
}
