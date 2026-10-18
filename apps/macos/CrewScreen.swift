import SwiftUI

// Crews and roles as a list and a table. Where a value is changed decides its
// scope: in a crew it applies to that crew only, in the role list it changes
// the role's default. Name, symbol and instructions open in a role editor.

private typealias Member = ExecutionSnapshot.Configuration.Member

// Glyph order in the symbol picker: the default roles first, then the rest.
let pickerSymbols: [RoleSymbol] = [
  .compass, .layers, .code, .shieldCheck, .cursor, .eye, .pen,
  .nodes, .magnifyingGlass, .sparkles, .flask, .book, .bug,
]

private enum CrewPage: Hashable {
  case crew(Int64)
  case roles
  case recommended
}

struct CrewScreen: View {
  @ObservedObject var model: AppModel
  @EnvironmentObject private var modal: ModalCenter
  @State private var page: CrewPage?

  private var teams: [ExecutionSnapshot] { model.savedTeams }
  private var roles: [RoleRevision] { model.roleList }
  private var defaultCrew: Int64? { model.home?.default_team.id }
  // The default crew first, until the user picks something else.
  private var shown: CrewPage? {
    if let page { return page }
    if let id = defaultCrew ?? teams.first?.reference.id { return .crew(id) }
    return roles.isEmpty ? nil : .roles
  }

  private func ask(_ prompt: NamePrompt) {
    modal.present { NameCard(prompt: prompt, close: modal.dismiss) }
  }
  private func confirmDelete(_ team: ExecutionSnapshot) {
    modal.present {
      DeleteCrewDialog(
        model: model, team: team, others: teams.filter { $0.id != team.id },
        isDefault: team.reference.id == defaultCrew, close: modal.dismiss)
    }
  }
  private func openEditor(_ role: RoleRevision?, into crew: ExecutionSnapshot? = nil) {
    modal.present {
      RoleEditor(
        model: model, role: role, lead: role != nil && role?.reference.id == model.leadRoleReference?.id,
        joining: crew.map { [$0.reference.id] } ?? [], close: modal.dismiss)
    }
  }

  var body: some View {
    VStack(spacing: 0) {
      ScreenBar {
        Text("Crews").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        Button {
          ask(NamePrompt(title: "New crew", action: "Create") { name in
            guard let lead = model.leadRoleReference else { return }
            model.createCrew(name: name, bindings: [RoleBinding(role: lead, required: true)])
          })
        } label: {
          Image(systemName: "plus").font(.system(size: 13)).frame(width: 28, height: 28)
        }
        .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
        .tip("New crew").accessibilityLabel("New crew").disabled(model.busy)
      }
      HStack(spacing: 0) {
        list
        Rectangle().fill(Palette.rule).frame(width: 1)
        detail.frame(maxWidth: .infinity)
      }
    }
    .background(Palette.sheet)
    .onAppear { model.loadCrews() }
  }

  // MARK: List

  private var list: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 1) {
        ForEach(teams) { team in
          ListItem(
            title: team.config.name, detail: "\(team.config.roles.count)",
            selected: shown == .crew(team.reference.id), isDefault: team.reference.id == defaultCrew
          ) { page = .crew(team.reference.id) }
        }
        Rectangle().fill(Palette.rule).frame(height: 1).padding(.horizontal, 8).padding(.vertical, 8)
        ListItem(title: "All roles", detail: "\(roles.count)", selected: shown == .roles) { page = .roles }
        if model.recommendations != nil {
          ListItem(title: "Recommended", detail: "", selected: shown == .recommended) { page = .recommended }
        }
      }
      .padding(8)
    }
    .frame(width: 200)
  }

  // MARK: Detail

  @ViewBuilder private var detail: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        switch shown {
        case .crew(let id):
          if let team = teams.first(where: { $0.reference.id == id }) { crew(team) }
        case .roles:
          rolesPage
        case .recommended:
          if let table = model.recommendations { RecommendedPage(table: table, roles: roles) }
        case nil:
          EmptyView()
        }
        if let error = model.error {
          Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
        }
      }
      .frame(maxWidth: 760, alignment: .leading)
      .padding(.horizontal, 32).padding(.top, 24).padding(.bottom, 32)
      .frame(maxWidth: .infinity, alignment: .leading)
    }
  }

  private func crew(_ team: ExecutionSnapshot) -> some View {
    let isDefault = team.reference.id == defaultCrew
    let lead = team.config.orchestrator.flatMap { id in team.config.roles.first { $0.id == id } }
    let others = team.config.roles.filter { $0.id != team.config.orchestrator }
    let inside = Set(team.config.roles.compactMap { $0.definition?.id })
    let missing = roles.filter { !inside.contains($0.id) }
    return VStack(alignment: .leading, spacing: 14) {
      HStack(spacing: 8) {
        Text(team.config.name).font(Typeface.text(20, .semibold)).foregroundStyle(Palette.black)
        if isDefault { DefaultTag() }
        Spacer()
        Menu {
          Button {
            model.makeDefaultCrew(team)
          } label: {
            if isDefault { Label("Default crew", systemImage: "checkmark") } else { Text("Make default") }
          }
          .disabled(isDefault)
          Button("Duplicate…") {
            ask(NamePrompt(title: "Duplicate crew", action: "Duplicate", text: team.config.name + " copy") {
              model.copyCrew(team, name: $0)
            })
          }
          if model.recommendations != nil {
            Button("Use Recommended for All Roles…") { confirmRecommended(team) }
              .disabled(suggestions(team).isEmpty)
          }
          Divider()
          Button("Delete…", role: .destructive) { confirmDelete(team) }.disabled(teams.count < 2)
        } label: {
          Image(systemName: "ellipsis").font(.system(size: 13)).frame(width: 28, height: 28)
            .contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.tactile(.ghost, radius: 7)).menuIndicator(.hidden).fixedSize()
        .foregroundStyle(Palette.fog).accessibilityLabel("\(team.config.name) crew menu")
      }
      // Undo stays offered until the crew changes again.
      if let undo = model.recommendationUndo, undo.reference == team.reference {
        HStack(spacing: 10) {
          Image(systemName: "checkmark").font(.system(size: 11, weight: .semibold))
          Text(undo.entries.count == 1 ? "1 role uses its recommendation" : "\(undo.entries.count) roles use their recommendation")
          Button("Undo") { model.undoRecommendations() }.buttonStyle(.tactile).foregroundStyle(Palette.brand)
            .font(Typeface.text(12.5, .semibold)).disabled(model.busy)
        }
        .font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        .padding(.horizontal, 12).frame(height: 32)
        .background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
      }
      VStack(spacing: 0) {
        TableHead(trunk: true, speed: showsSpeed)
        if let lead {
          MemberLine(
            model: model, team: team, member: lead, role: role(of: lead), place: others.isEmpty ? .alone : .lead,
            speed: showsSpeed, edit: { openEditor(role(of: lead)) }, remove: nil)
          let base = role(of: lead)?.definition.conversation
          RepliesLine(
            capabilities: model.crews?.models ?? [], value: lead.conversation,
            fallback: base, following: lead.inherits_role_conversation ?? true,
            lead: lead.inherits_role_model ? role(of: lead)?.definition.model : lead.execution.model?.model,
            trunk: !others.isEmpty, speed: showsSpeed, disabled: model.busy || role(of: lead) == nil
          ) { next in
            guard let id = lead.definition?.id else { return }
            // Choosing the role's own value follows it again, like the other cells.
            model.setCrewConversation(team, role: id, conversation: next == base ? nil : next)
          }
        }
        ForEach(others) { member in
          MemberLine(
            model: model, team: team, member: member, role: role(of: member),
            place: member.id == others.last?.id ? .last : .middle, speed: showsSpeed,
            edit: { openEditor(role(of: member)) },
            remove: member.definition == nil ? nil : {
              model.setCrewMembers(
                team, team.config.roles.filter { $0.id != member.id }.compactMap(RoleBinding.init))
            })
        }
        Menu {
          ForEach(missing) { role in
            Button(role.definition.name) {
              model.setCrewMembers(
                team, team.config.roles.compactMap(RoleBinding.init) + [RoleBinding(role: role.reference)])
            }
          }
          if !missing.isEmpty { Divider() }
          Button("New role…") { openEditor(nil, into: team) }
        } label: {
          Label("Add role", systemImage: "plus").font(Typeface.text(13))
            .padding(.horizontal, 8).frame(height: 30).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.tactile(.ghost, radius: 7)).menuIndicator(.hidden).fixedSize()
        .foregroundStyle(Palette.fog)
        .padding(.leading, TableHead.nameInset - 8).padding(.top, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .disabled(model.busy)
      }
    }
  }

  private var rolesPage: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack(spacing: 8) {
        Text("All roles").font(Typeface.text(20, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        SoftButton(title: "New role") { openEditor(nil) }
      }
      RoleTable(
        model: model, roles: roles, speed: showsSpeed, edit: { openEditor($0) },
        delete: { role in
          modal.confirm(
            title: "Delete the ‘\(role.definition.name)’ role?",
            message: "Past task history stays as it is.", action: "Delete"
          ) { model.deleteRole(role) }
        })
    }
  }

  private var showsSpeed: Bool { (model.crews?.models ?? []).contains { !$0.speeds.isEmpty } }
  private func role(of member: Member) -> RoleRevision? {
    roles.first { $0.id == member.definition?.id }
  }

  // Roles whose model or effort differs from their recommendation.
  private func suggestions(_ team: ExecutionSnapshot) -> [(member: Member, now: ModelSetting, pick: RoleRecommendationCandidate)] {
    team.config.roles.compactMap { member in
      guard member.definition != nil, let pick = model.recommendedPick(for: member.name) else { return nil }
      let now = MemberLine.setting(member, role(of: member))
      return MemberLine.differs(now, pick) ? (member, now, pick) : nil
    }
  }
  private func confirmRecommended(_ team: ExecutionSnapshot) {
    let changes = suggestions(team)
    let lines = changes.map { change in
      "\(change.member.name): \(ModelSetting.text(change.now.model, change.now.effort)) → \(ModelSetting.text(change.pick.model, change.pick.effort))"
    }
    modal.confirm(
      title: "Use recommended models?", message: lines.joined(separator: "\n"), action: "Use recommended",
      destructive: false
    ) { model.applyRecommendations(team, roles: changes.compactMap { $0.member.definition?.id }) }
  }
}

// Names a new or copied crew.
private struct NameCard: View {
  let prompt: NamePrompt
  let close: () -> Void
  @State private var text = ""
  @FocusState private var focused: Bool
  private var valid: Bool { !text.trimmingCharacters(in: .whitespaces).isEmpty }

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text(prompt.title).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.black)
      TextField("Name", text: $text).textFieldStyle(.plain).font(Typeface.text(13))
        .padding(.horizontal, 10).frame(height: 32)
        .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(focused ? Palette.brand : Palette.rule))
        .focused($focused).onSubmit(done)
      HStack(spacing: 8) {
        Spacer()
        Button("Cancel", action: close).buttonStyle(DialogButton(kind: .secondary))
          .keyboardShortcut(.cancelAction)
        Button(prompt.action, action: done).buttonStyle(DialogButton(kind: .primary))
          .keyboardShortcut(.defaultAction).disabled(!valid)
      }
    }
    .padding(18).frame(width: 340)
    .onAppear {
      text = prompt.text
      focused = true
    }
  }
  private func done() {
    guard valid else { return }
    close()
    prompt.done(text)
  }
}

private struct NamePrompt {
  let title: String
  let action: String
  var text = ""
  let done: (String) -> Void
  init(title: String, action: String, text: String = "", done: @escaping (String) -> Void) {
    self.title = title
    self.action = action
    self.text = text
    self.done = done
  }
}

private struct ListItem: View {
  let title: String
  let detail: String
  let selected: Bool
  var isDefault = false
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      HStack(spacing: 7) {
        Text(title).font(Typeface.text(13, selected ? .medium : .regular))
          .foregroundStyle(selected ? Palette.black : Palette.ink).lineLimit(1)
        if isDefault { DefaultTag() }
        Spacer(minLength: 6)
        Text(detail).font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.fog)
      }
      .padding(.horizontal, 10).frame(height: 30)
      .background(RoundedRectangle(cornerRadius: 7).fill(selected ? Palette.selection : .clear))
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 7))
    .accessibilityAddTraits(selected ? .isSelected : [])
  }
}

// The crew new tasks start with: a quiet label, since color marks status and actions.
struct DefaultTag: View {
  var body: some View {
    Text("Default").font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.ink)
      .padding(.horizontal, 6).frame(height: 18).background(Capsule().fill(Palette.selection))
      .tip("Default crew for new tasks").accessibilityLabel("Default crew")
  }
}

// Column labels shared by the crew and role tables, so values line up down the page.
private struct TableHead: View {
  static let mark: CGFloat = 38
  static let nameInset: CGFloat = 8 + mark + 8
  let trunk: Bool
  let speed: Bool
  var menu = true
  var body: some View {
    HStack(spacing: 0) {
      Text("Role").padding(.leading, Self.nameInset).frame(maxWidth: .infinity, alignment: .leading)
      Text("Model").padding(.leading, 8).frame(width: ModelCells.modelWidth, alignment: .leading)
      Text("Effort").padding(.leading, 8).frame(width: ModelCells.effortWidth, alignment: .leading)
      if speed {
        Text("Speed").padding(.leading, 8).frame(width: ModelCells.speedWidth, alignment: .leading)
      }
      if menu { Color.clear.frame(width: 28 + 8) }
    }
    .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
    .padding(.trailing, 8).frame(height: 30)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
    .padding(.bottom, 4)
  }
}

private enum TrunkPlace { case alone, lead, middle, last, none }

// The Lead's ring and the trunk that branches to each role, as on the task timeline.
private struct TrunkMark: View {
  let place: TrunkPlace
  let symbol: RoleSymbol
  private let x: CGFloat = 14
  var body: some View {
    ZStack(alignment: .topLeading) {
      switch place {
      case .alone, .lead:
        if place == .lead {
          Path { p in
            p.move(to: CGPoint(x: x, y: 31))
            p.addLine(to: CGPoint(x: x, y: 40))
          }
          .stroke(Palette.trunk, lineWidth: 2)
        }
        ZStack {
          Circle().strokeBorder(Palette.trunk, lineWidth: 2)
          RoleMark(symbol: symbol, size: 11, color: Palette.trunk)
        }
        .frame(width: 22, height: 22).offset(x: x - 11, y: 9)
      case .middle, .last:
        Path { p in
          p.move(to: CGPoint(x: x, y: 0))
          p.addLine(to: CGPoint(x: x, y: 14))
          p.addQuadCurve(to: CGPoint(x: x + 6, y: 20), control: CGPoint(x: x, y: 20))
          p.addLine(to: CGPoint(x: x + 9, y: 20))
          if place == .middle {
            p.move(to: CGPoint(x: x, y: 14))
            p.addLine(to: CGPoint(x: x, y: 40))
          }
        }
        .stroke(Palette.trunk, style: StrokeStyle(lineWidth: 2, lineCap: .round))
        RoleMark(symbol: symbol, size: 14, color: Palette.ink).frame(width: 14, height: 14).offset(x: x + 12, y: 13)
      case .none:
        RoleMark(symbol: symbol, size: 14, color: Palette.ink).frame(width: 14, height: 14).offset(x: x - 7, y: 13)
      }
    }
    .frame(width: TableHead.mark, height: 40, alignment: .topLeading)
  }
}

// One role in a crew. Its cells start from the role's defaults; a value changed
// here applies to this crew only and reads dark until it is reset.
private struct MemberLine: View {
  @ObservedObject var model: AppModel
  let team: ExecutionSnapshot
  let member: Member
  let role: RoleRevision?
  let place: TrunkPlace
  let speed: Bool
  let edit: () -> Void
  let remove: (() -> Void)?
  @State private var hover = false

  private var base: ModelSetting? { role.map { ModelSetting($0.definition) } }
  private var value: ModelSetting { Self.setting(member, role) }
  private var changed: Bool { base.map { $0 != value } ?? false }
  private var pick: RoleRecommendationCandidate? {
    model.recommendedPick(for: member.name).flatMap { Self.differs(value, $0) ? $0 : nil }
  }

  static func setting(_ member: Member, _ role: RoleRevision?) -> ModelSetting {
    let base = role.map { ModelSetting($0.definition) }
    return ModelSetting(
      model: member.inherits_role_model ? base?.model : member.execution.model?.model,
      effort: member.inherits_role_effort ? base?.effort : member.execution.effort?.effort,
      speed: member.inherits_role_speed == false ? member.execution.speed : base?.speed)
  }
  static func differs(_ setting: ModelSetting, _ pick: RoleRecommendationCandidate) -> Bool {
    setting.model != pick.model || setting.effort != pick.effort
  }
  private func useRecommended() {
    guard let id = member.definition?.id else { return }
    model.applyRecommendations(team, roles: [id])
  }

  var body: some View {
    HStack(spacing: 0) {
      TrunkMark(place: place, symbol: member.symbol)
      Button(action: edit) {
        RoleName(name: member.name, lead: place == .lead || place == .alone, unavailable: role?.tool_unavailability)
          .padding(.leading, 8).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
      }
      .buttonStyle(.plain).disabled(role == nil).accessibilityHint("Edit role")
      .overlay(alignment: .trailing) {
        if hover, let pick, let next = pick.model {
          SuggestionChip(model: next, effort: pick.effort, sameModel: next == value.model) { useRecommended() }
            .padding(.trailing, 8).disabled(model.busy)
        }
      }
      ModelCells(
        capabilities: model.crews?.models ?? [], role: member.name, value: value, base: base, speed: speed,
        disabled: model.busy || role == nil, recommended: pick, useRecommended: useRecommended, commit: commit)
      RowMenu(visible: hover, label: member.name) { items }.padding(.leading, 8)
    }
    .padding(.horizontal, 8).frame(height: 40)
    .background(RoundedRectangle(cornerRadius: 8).fill(hover ? Palette.soft : .clear))
    .onHover { hover = $0 }
    .contextMenu { items }
    .accessibilityElement(children: .contain)
    // The row menu shows on hover; VoiceOver reaches the same actions here.
    .accessibilityActions { items }
  }

  @ViewBuilder private var items: some View {
    Button("Edit role…", action: edit).disabled(role == nil)
    if pick != nil {
      Button("Use Recommended", action: useRecommended)
    }
    if changed {
      Button("Reset to role defaults") { commit(base ?? value) }
    }
    if let remove {
      Divider()
      Button("Remove from crew", action: remove)
    }
  }

  // Only differences from the role are stored; a value equal to the role's follows it.
  private func commit(_ next: ModelSetting) {
    guard let id = member.definition?.id, let base else { return }
    model.setCrewExecution(
      team, role: id,
      model: next.model == base.model ? nil : next.model,
      effort: next.effort == base.effort ? nil : next.effort,
      speed: next.speed == base.speed ? nil : next.speed)
  }
}

// A role's own defaults: on the role list and on first run.
struct RoleTable: View {
  @ObservedObject var model: AppModel
  let roles: [RoleRevision]
  var speed = true
  // Opens the role editor and confirms a deletion; without them the table only changes models.
  var edit: ((RoleRevision) -> Void)? = nil
  var delete: ((RoleRevision) -> Void)? = nil

  var body: some View {
    VStack(spacing: 0) {
      TableHead(trunk: false, speed: speed, menu: edit != nil)
      ForEach(roles) { role in
        RoleLine(
          model: model, role: role, speed: speed, edit: edit.map { open in { open(role) } },
          delete: delete.map { confirm in { confirm(role) } })
        if edit != nil, role.reference.id == model.leadRoleReference?.id {
          RepliesLine(
            capabilities: model.crews?.models ?? [], value: role.definition.conversation, fallback: nil,
            following: role.definition.conversation == nil, lead: role.definition.model,
            trunk: false, speed: speed, disabled: model.busy
          ) { next in
            var definition = role.definition
            definition.conversation = next
            model.updateRole(role, definition)
          }
        }
      }
    }
  }
}

private struct RoleLine: View {
  @ObservedObject var model: AppModel
  let role: RoleRevision
  let speed: Bool
  let edit: (() -> Void)?
  let delete: (() -> Void)?
  @State private var hover = false

  private var lead: Bool { role.reference.id == model.leadRoleReference?.id }
  private var usedBy: [ExecutionSnapshot] {
    model.savedTeams.filter { $0.config.roles.contains { $0.definition?.id == role.id } }
  }

  var body: some View {
    HStack(spacing: 0) {
      if lead {
        TrunkMark(place: .alone, symbol: role.definition.symbol)
      } else {
        TrunkMark(place: .none, symbol: role.definition.symbol)
      }
      Group {
        if let edit {
          Button(action: edit) { name }.buttonStyle(.plain)
        } else {
          name
        }
      }
      ModelCells(
        capabilities: model.crews?.models ?? [], role: role.definition.name, value: ModelSetting(role.definition),
        speed: speed, disabled: model.busy, recommended: pick, useRecommended: useRecommended, commit: save)
      if edit != nil {
        RowMenu(visible: hover, label: role.definition.name) { items }.padding(.leading, 8)
      }
    }
    .padding(.horizontal, 8).frame(height: 40)
    .background(RoundedRectangle(cornerRadius: 8).fill(hover && edit != nil ? Palette.soft : .clear))
    .onHover { hover = $0 }
    .contextMenu { if edit != nil { items } }
    .accessibilityElement(children: .contain)
    .accessibilityActions { if edit != nil { items } }
  }

  private var name: some View {
    RoleName(name: role.definition.name, lead: lead, unavailable: role.tool_unavailability)
      .padding(.leading, 8).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
  }

  @ViewBuilder private var items: some View {
    Button("Edit role…") { edit?() }
    if !lead, let delete {
      Divider()
      Button("Delete…", role: .destructive, action: delete).disabled(!usedBy.isEmpty)
      if !usedBy.isEmpty {
        Text("Remove from \(usedBy.map(\.config.name).joined(separator: ", ")) to delete")
      }
    }
  }

  private var pick: RoleRecommendationCandidate? {
    model.recommendedPick(for: role.definition.name).flatMap {
      MemberLine.differs(ModelSetting(role.definition), $0) ? $0 : nil
    }
  }
  // Model and effort together, as the table gives them; a speed the model lacks falls back to Standard.
  private func useRecommended() {
    guard let pick, let next = pick.model else { return }
    let speeds = model.crews?.models.first { $0.model == next }?.speeds ?? []
    var definition = role.definition
    definition.model = next
    definition.effort = pick.effort
    if definition.speed != .standard && !speeds.contains(definition.speed) { definition.speed = .standard }
    model.updateRole(role, definition)
  }

  private func save(_ next: ModelSetting) {
    var definition = role.definition
    definition.model = next.model
    definition.effort = next.effort
    definition.speed = next.speed ?? .standard
    model.updateRole(role, definition)
  }
}

private struct RoleName: View {
  let name: String
  let lead: Bool
  let unavailable: String?
  var body: some View {
    HStack(spacing: 6) {
      Text(name).font(Typeface.text(13.5, .medium)).foregroundStyle(Palette.black).lineLimit(1)
      if let unavailable { CutTag(text: "Unavailable").help(unavailable) }
    }
  }
}

// The row's own menu, shown on hover; the same items open on right-click.
private struct RowMenu<Items: View>: View {
  let visible: Bool
  let label: String
  @ViewBuilder let items: Items
  var body: some View {
    Menu { items } label: {
      Image(systemName: "ellipsis").font(.system(size: 12)).frame(width: 28, height: 28).contentShape(Rectangle())
    }
    .menuStyle(.button).buttonStyle(.tactile(.ghost, radius: 7)).menuIndicator(.hidden).fixedSize()
    .foregroundStyle(Palette.fog).opacity(visible ? 1 : 0)
    .accessibilityLabel("\(label) menu")
  }
}

// A model, effort and speed as they run. Nil effort or speed means one still has to be chosen.
struct ModelSetting: Equatable {
  var model: ModelIdentity?
  var effort: Effort?
  var speed: Speed?
  init(model: ModelIdentity?, effort: Effort?, speed: Speed?) {
    self.model = model
    self.effort = effort
    self.speed = speed
  }
  init(_ definition: RoleDefinition) {
    self.init(model: definition.model, effort: definition.effort, speed: definition.speed)
  }
  static func text(_ model: ModelIdentity?, _ effort: Effort?) -> String {
    [model?.model ?? "none", EffortText.text(effort)].compactMap { $0 }.joined(separator: " · ")
  }
}

// Model, effort and speed menus in fixed columns. Choosing a model the current
// effort or speed does not support leaves that cell to choose before saving;
// no value is substituted. With `base`, values equal to it read gray.
struct ModelCells: View {
  static let modelWidth: CGFloat = 200
  static let effortWidth: CGFloat = 96
  static let speedWidth: CGFloat = 104

  let capabilities: [ModelCapability]
  // The row's role, so VoiceOver can say whose model or effort a cell sets.
  var role = ""
  let value: ModelSetting
  var base: ModelSetting? = nil
  var speed = true
  var disabled = false
  // Offered first in the menu when the row differs from it.
  var recommended: RoleRecommendationCandidate? = nil
  var useRecommended: (() -> Void)? = nil
  let commit: (ModelSetting) -> Void
  @State private var pending: ModelSetting?

  private var shown: ModelSetting { pending ?? value }
  private var capability: ModelCapability? { capabilities.first { $0.model == shown.model } }

  var body: some View {
    HStack(spacing: 0) {
      modelMenu.frame(width: Self.modelWidth, alignment: .leading)
      effortCell.frame(width: Self.effortWidth, alignment: .leading)
      if speed { speedCell.frame(width: Self.speedWidth, alignment: .leading) }
    }
    .disabled(disabled)
    .onChange(of: value) { _, _ in pending = nil }
  }

  private func tone<T: Equatable>(_ field: KeyPath<ModelSetting, T>) -> Color {
    guard let base else { return Palette.ink }
    return shown[keyPath: field] == base[keyPath: field] ? Palette.fog : Palette.black
  }
  private func own<T: Equatable>(_ field: KeyPath<ModelSetting, T>) -> Bool {
    base.map { shown[keyPath: field] != $0[keyPath: field] } ?? false
  }

  private var modelMenu: some View {
    Menu {
      if let recommended, let model = recommended.model, let useRecommended {
        Section("Recommended") {
          Button(action: useRecommended) {
            Label { Text(ModelSetting.text(model, recommended.effort)) } icon: { ProviderDot.image(model.provider) }
          }
        }
        Divider()
      }
      if let base, let model = base.model {
        Button { choose(model) } label: { Checked(on: !own(\.model), title: "Role default (\(model.model))") }
        Divider()
      }
      ModelMenuItems(
        capabilities: capabilities, checked: base == nil || own(\.model) ? shown.model : nil
      ) { choose($0.model) }
    } label: {
      Cell {
        if let model = shown.model {
          ProviderMark(provider: model.provider, size: 6)
          Text(model.model).foregroundStyle(tone(\.model)).lineLimit(1).truncationMode(.middle)
          if let account = ModelMenuItems.accountLabel(model, in: capabilities) {
            Text("· \(account)").foregroundStyle(Palette.fog).lineLimit(1)
          }
        } else {
          // Missing only matters once there are models to choose from.
          Text("Choose a model").foregroundStyle(capabilities.isEmpty ? Palette.fog : Palette.red)
        }
      }
    }
    .cellMenu()
    .tip(own(\.model) ? "Set for this crew only" : "")
    .accessibilityLabel("\(role) model")
    .accessibilityValue(shown.model.map { $0.model } ?? "Not chosen")
  }

  @ViewBuilder private var effortCell: some View {
    switch capability?.effort {
    case .levels(let values):
      Menu {
        if let base, let effort = base.effort, let text = EffortText.text(effort) {
          Button { chooseEffort(effort) } label: { Checked(on: !own(\.effort), title: "Role default (\(text))") }
          Divider()
        }
        ForEach(values, id: \.self) { value in
          Button { chooseEffort(.level(value)) } label: {
            Checked(on: shown.effort == .level(value) && (base == nil || own(\.effort)), title: value)
          }
        }
        ForEach(capability?.unavailable_efforts ?? [], id: \.value) { item in
          Button("\(item.value) (\(item.reason.message))") {}.disabled(true)
        }
      } label: {
        Cell {
          if let text = EffortText.text(shown.effort) {
            Text(text).foregroundStyle(tone(\.effort))
          } else {
            Text("Choose").foregroundStyle(Palette.red)
          }
        }
      }
      .cellMenu()
      .tip(own(\.effort) ? "Set for this crew only" : "")
      .accessibilityLabel("\(role) effort")
      .accessibilityValue(EffortText.text(shown.effort) ?? "Not chosen")
    case .modelDefined:
      Text("Set by model").font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.leading, 8)
    case nil:
      Text("—").font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.leading, 8)
    }
  }

  @ViewBuilder private var speedCell: some View {
    if let capability, !capability.speeds.isEmpty || !capability.unavailable_speeds.isEmpty {
      Menu {
        if let base, let value = base.speed {
          Button { chooseSpeed(value) } label: { Checked(on: !own(\.speed), title: "Role default (\(value.rawValue))") }
          Divider()
        }
        ForEach(Speed.allCases, id: \.self) { value in
          if let blocked = capability.unavailable_speeds.first(where: { $0.value == value }) {
            Button("\(value.rawValue) (\(blocked.message))") {}.disabled(true)
          } else if value == .standard || capability.speeds.contains(value) {
            Button { chooseSpeed(value) } label: {
              Checked(on: shown.speed == value && (base == nil || own(\.speed)), title: value.rawValue)
            }
          }
        }
      } label: {
        Cell {
          if let value = shown.speed {
            Text(value.rawValue).foregroundStyle(tone(\.speed))
          } else {
            Text("Choose").foregroundStyle(Palette.red)
          }
        }
      }
      .cellMenu()
      .tip(own(\.speed) ? "Set for this crew only" : "")
      .accessibilityLabel("\(role) speed")
      .accessibilityValue(shown.speed?.label ?? "Not chosen")
    } else {
      Text("—").font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.leading, 8)
    }
  }

  private func choose(_ model: ModelIdentity) {
    var next = shown
    next.model = model
    let capability = capabilities.first { $0.model == model }
    switch capability?.effort {
    case .modelDefined:
      next.effort = .modelDefined
    case .levels(let values):
      if case .level(let current) = next.effort, values.contains(current) {} else { next.effort = nil }
    case nil:
      next.effort = nil
    }
    if let speed = next.speed, speed != .standard, !(capability?.speeds.contains(speed) ?? false) {
      next.speed = nil
    }
    settle(next)
  }
  private func chooseEffort(_ effort: Effort) {
    var next = shown
    next.effort = effort
    settle(next)
  }
  private func chooseSpeed(_ speed: Speed) {
    var next = shown
    next.speed = speed
    settle(next)
  }
  private func settle(_ next: ModelSetting) {
    if next.model != nil, next.effort != nil, next.speed != nil {
      pending = nil
      if next != value { commit(next) }
    } else {
      pending = next
    }
  }
}

private struct Checked: View {
  let on: Bool
  let title: String
  var body: some View {
    if on { Label(title, systemImage: "checkmark") } else { Text(title) }
  }
}

private struct Cell<Content: View>: View {
  @ViewBuilder let content: Content
  var body: some View {
    HStack(spacing: 6) {
      content
      Image(systemName: "chevron.up.chevron.down").font(.system(size: 7.5, weight: .semibold))
        .foregroundStyle(Palette.fog).accessibilityHidden(true)
    }
    .font(Typeface.text(12.5))
    .padding(.horizontal, 8).frame(height: 28).contentShape(Rectangle())
  }
}

private extension View {
  func cellMenu() -> some View {
    menuStyle(.button).buttonStyle(.tactile(.ghost, radius: 7)).menuIndicator(.hidden).fixedSize()
  }
}

// Effort or speed beside a model name, quieter than the name itself.
private struct Tag: View {
  let text: String
  var body: some View {
    Text(text).font(Typeface.text(12)).foregroundStyle(Palette.fog)
  }
}

// Confirms a crew deletion. Deleting the default with several crews left asks
// which one becomes the default; the host never chooses among several.
private struct DeleteCrewDialog: View {
  @ObservedObject var model: AppModel
  let team: ExecutionSnapshot
  let others: [ExecutionSnapshot]
  let isDefault: Bool
  let close: () -> Void
  @State private var replacement: Int64?

  private var choosing: Bool { isDefault && others.count > 1 }

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      Text("Delete the ‘\(team.config.name)’ crew?").font(Typeface.text(14, .semibold))
        .foregroundStyle(Palette.black)
      Text("Tasks started with this crew and its roles stay. You can't undo this.")
        .font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        .fixedSize(horizontal: false, vertical: true)
      if choosing {
        Text("New default crew").font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.black)
          .padding(.top, 4)
        VStack(spacing: 0) {
          ForEach(others) { other in
            Button {
              replacement = other.reference.id
            } label: {
              HStack(spacing: 10) {
                Circle().strokeBorder(
                  replacement == other.reference.id ? Palette.black : Palette.fog,
                  lineWidth: replacement == other.reference.id ? 5 : 1.5
                ).frame(width: 16, height: 16)
                Text(other.config.name).font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
                Spacer()
              }
              .padding(.horizontal, 10).frame(height: 32).contentShape(Rectangle())
            }
            .buttonStyle(.tactile)
            .accessibilityAddTraits(replacement == other.reference.id ? .isSelected : [])
            if other.id != others.last?.id { Rectangle().fill(Palette.rule).frame(height: 1) }
          }
        }
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
      } else if isDefault, let next = others.first {
        Text("‘\(next.config.name)’ becomes the default crew.").font(Typeface.text(12))
          .foregroundStyle(Palette.fog)
      }
      HStack(spacing: 8) {
        Spacer()
        Button("Cancel", action: close).buttonStyle(DialogButton(kind: .secondary))
          .keyboardShortcut(.cancelAction)
        Button("Delete") {
          model.deleteCrew(team, replacement: choosing ? replacement : nil)
          close()
        }
        .buttonStyle(DialogButton(kind: .destructive))
        .disabled(model.busy || (choosing && replacement == nil))
        .keyboardShortcut(.defaultAction)
      }
      .padding(.top, 6)
    }
    .padding(20).frame(width: 360)
  }
}

// MARK: - Editor

// A role's name, symbol and instructions in a modal card. Models are chosen in
// the tables, except for a new role, which needs one before it can be made.
private struct RoleEditor: View {
  @ObservedObject var model: AppModel
  @EnvironmentObject private var modal: ModalCenter
  let role: RoleRevision?
  let lead: Bool
  // Crews a new role joins; starts with the crew it was added from.
  @State var joining: Set<Int64>
  let close: () -> Void

  @State private var draft = RoleDefinition(name: "", instructions: "")
  @State private var speed: Speed = .standard

  private var capabilities: [ModelCapability] { model.crews?.models ?? [] }
  private var usedBy: [ExecutionSnapshot] {
    guard let role else { return [] }
    return model.savedTeams.filter { $0.config.roles.contains { $0.definition?.id == role.id } }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack(spacing: 10) {
        RoleMark(symbol: draft.symbol, size: 16, color: Palette.ink).frame(width: 22)
        Text(role == nil ? "New role" : "Edit role").font(Typeface.text(15, .semibold))
          .foregroundStyle(Palette.black)
      }
      Field(label: "Name") {
        TextField("Role name", text: $draft.name).textFieldStyle(.plain).font(Typeface.text(13))
          .padding(.horizontal, 10).frame(height: 32).boxed()
      }
      Field(label: "Symbol") { symbols }
      Field(label: "Instructions") {
        TextEditor(text: $draft.instructions).font(Typeface.text(13)).scrollContentBackground(.hidden)
          .padding(6).frame(height: 110).boxed()
      }
      if lead { ConversationField(capabilities: capabilities, value: $draft.conversation) }
      if role == nil {
        ExecutionFields(capabilities: capabilities, model: $draft.model, effort: $draft.effort, speed: $speed)
        if !model.savedTeams.isEmpty { joinList }
      }
      HStack(spacing: 8) {
        if let role, !lead {
          Button {
            modal.confirm(
              title: "Delete the ‘\(role.definition.name)’ role?",
              message: "Past task history stays as it is.", action: "Delete"
            ) { model.deleteRole(role) }
          } label: {
            Image(systemName: "trash").font(.system(size: 12)).frame(width: 28, height: 28)
          }
          .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
          .disabled(!usedBy.isEmpty || model.busy)
          .tip(usedBy.isEmpty ? "Delete" : "Remove from \(usedBy.map(\.config.name).joined(separator: ", ")) to delete")
          .accessibilityLabel("Delete")
        }
        Spacer()
        Button("Cancel", action: close).buttonStyle(DialogButton(kind: .secondary))
          .keyboardShortcut(.cancelAction)
        Button(role == nil ? "Create" : "Save", action: save).buttonStyle(DialogButton(kind: .primary))
          .keyboardShortcut(.defaultAction).disabled(!valid || model.busy)
      }
      .padding(.top, 4)
    }
    .padding(20).frame(width: 440)
    .onAppear(perform: load)
  }

  private var symbols: some View {
    LazyVGrid(columns: Array(repeating: GridItem(.fixed(28), spacing: 4), count: 13), alignment: .leading, spacing: 4) {
      ForEach(pickerSymbols, id: \.self) { symbol in
        Button { draft.symbol = symbol } label: {
          RoleMark(symbol: symbol, size: 14, color: draft.symbol == symbol ? Palette.black : Palette.fog)
            .frame(width: 28, height: 28)
            .background(RoundedRectangle(cornerRadius: 7).fill(draft.symbol == symbol ? Palette.selection : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.tactile)
        .accessibilityLabel(symbol.rawValue)
        .accessibilityAddTraits(draft.symbol == symbol ? .isSelected : [])
      }
    }
  }

  private var joinList: some View {
    Field(label: "Add to crews") {
      HStack(spacing: 14) {
        ForEach(model.savedTeams) { team in
          Toggle(isOn: Binding(
            get: { joining.contains(team.reference.id) },
            set: { if $0 { joining.insert(team.reference.id) } else { joining.remove(team.reference.id) } })
          ) {
            Text(team.config.name).font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
          }
          .toggleStyle(.checkbox)
        }
      }
    }
  }

  private var valid: Bool {
    guard !draft.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return false }
    guard role == nil else { return true }
    guard let chosen = draft.model else { return false }
    return ExecutionFields.supports(capabilities, chosen, draft.effort)
  }

  private func load() {
    draft = role?.definition ?? RoleDefinition(name: "", instructions: "")
    speed = draft.speed
  }

  private func save() {
    var definition = draft
    definition.name = definition.name.trimmingCharacters(in: .whitespacesAndNewlines)
    if let role {
      model.updateRole(role, definition)
    } else {
      definition.speed = speed
      let teams = model.savedTeams.filter { joining.contains($0.reference.id) }
      model.createRole(definition, into: teams) { _ in }
    }
    close()
  }
}

struct ExecutionFields: View {
  let capabilities: [ModelCapability]
  @Binding var model: ModelIdentity?
  @Binding var effort: Effort?
  @Binding var speed: Speed

  private var chosen: ModelCapability? { capabilities.first { $0.model == model } }

  static func supports(_ capabilities: [ModelCapability], _ model: ModelIdentity, _ effort: Effort?) -> Bool {
    guard let capability = capabilities.first(where: { $0.model == model }) else { return false }
    switch capability.effort {
    case .modelDefined: return true
    case .levels(let values):
      if case .level(let value) = effort { return values.contains(value) }
      return false
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack(alignment: .top, spacing: 8) {
        Field(label: "Model") {
          Menu {
            ModelMenuItems(capabilities: capabilities, checked: model) { capability in
                model = capability.model
                if case .levels(let values) = capability.effort,
                  case .level(let current) = effort, values.contains(current)
                {
                } else if case .modelDefined = capability.effort {
                  effort = .modelDefined
                } else {
                  effort = nil
                }
                if !capability.speeds.contains(speed) { speed = .standard }
            }
          } label: {
            HStack(spacing: 8) {
              if let model {
                ProviderMark(provider: model.provider, size: 8)
                Text(model.model).font(Typeface.text(12)).foregroundStyle(Palette.black).lineLimit(1)
                  .truncationMode(.middle)
              } else {
                Text("Choose a model").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
              }
              Spacer(minLength: 4)
              Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .semibold))
                .foregroundStyle(Palette.fog)
            }
            .padding(.horizontal, 10).frame(height: 32).boxed()
          }
          .menuStyle(.button).buttonStyle(.tactile).menuIndicator(.hidden).frame(maxWidth: .infinity)
        }
        Field(label: "effort") {
          effortMenu.frame(width: 84)
        }
      }
      if let chosen, !chosen.speeds.isEmpty || !chosen.unavailable_speeds.isEmpty {
        Field(label: "speed", tip: "Faster speeds use more of your limit") {
          HStack(spacing: 2) {
            ForEach(Speed.allCases, id: \.self) { value in
              let blocked = chosen.unavailable_speeds.first { $0.value == value }
              let usable = value == .standard || chosen.speeds.contains(value)
              Button { speed = value } label: {
                Text(value.rawValue).font(Typeface.text(11.5, speed == value ? .medium : .regular))
                  .foregroundStyle(speed == value ? Palette.black : Palette.fog)
                  .frame(maxWidth: .infinity).frame(height: 26)
                  .background(RoundedRectangle(cornerRadius: 5).fill(speed == value ? Palette.sheet : .clear))
                  .contentShape(Rectangle())
              }
              .buttonStyle(.tactile).disabled(!usable).opacity(usable ? 1 : 0.4)
              .help(blocked?.message ?? "")
            }
          }
          .padding(2).background(RoundedRectangle(cornerRadius: 7).fill(Palette.soft))
        }
      }
    }
  }

  @ViewBuilder private var effortMenu: some View {
    switch chosen?.effort {
    case .levels(let values):
      Menu {
        ForEach(values, id: \.self) { value in Button(value) { effort = .level(value) } }
        ForEach(chosen?.unavailable_efforts ?? [], id: \.value) { item in
          Button("\(item.value) (\(item.reason.message))") {}
            .disabled(true)
        }
      } label: {
        HStack {
          Text(EffortText.text(effort) ?? "Choose").font(Typeface.text(12.5))
            .foregroundStyle(EffortText.text(effort) == nil ? Palette.fog : Palette.black)
          Spacer(minLength: 2)
          Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Palette.fog)
        }
        .padding(.horizontal, 10).frame(height: 32).boxed()
      }
      .menuStyle(.button).buttonStyle(.tactile(.ghost)).menuIndicator(.hidden)
    case .modelDefined:
      Text("Set by model").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        .padding(.horizontal, 10).frame(maxWidth: .infinity, alignment: .leading).frame(height: 32)
        .background(RoundedRectangle(cornerRadius: 7).fill(Palette.paper))
    case nil:
      Text("—").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
        .padding(.horizontal, 10).frame(maxWidth: .infinity, alignment: .leading).frame(height: 32)
        .boxed().opacity(0.5)
    }
  }
}

// The Lead's optional writer for user-facing text. Empty means the Lead writes.
private struct ConversationField: View {
  let capabilities: [ModelCapability]
  @Binding var value: ConversationModel?

  var body: some View {
    Field(label: "Replies", tip: RepliesLine.tip) {
      Menu {
        Button("Same as Lead") { value = nil }
        Divider()
        ModelMenuItems(capabilities: capabilities, checked: value?.model) { capability in
          value = ConversationModel(model: capability.model, effort: RepliesLine.effort(capability))
        }
      } label: {
        HStack(spacing: 8) {
          if let value {
            ProviderMark(provider: value.model.provider, size: 8)
            Text(value.model.model).font(Typeface.text(12.5)).foregroundStyle(Palette.black)
            if let effort = EffortText.text(value.effort) { Tag(text: effort) }
          } else {
            Text("Same as Lead").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
          }
          Spacer(minLength: 4)
          Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Palette.fog)
        }
        .padding(.horizontal, 10).frame(height: 32).boxed()
      }
      .menuStyle(.button).buttonStyle(.tactile).menuIndicator(.hidden)
    }
  }
}

// The Lead's Replies model, as a row under the Lead: it is not a role, has no
// branch and never runs on its own. Empty means the Lead writes its own
// replies and no call is added, shown as the Lead's model, faded.
private struct RepliesLine: View {
  static let tip = "Writes only questions and replies from the Lead's decisions. A separate model adds one call per message."
  let capabilities: [ModelCapability]
  let value: ConversationModel?
  // What the row falls back to: the Lead role's own Replies model, if any.
  let fallback: ConversationModel?
  let following: Bool
  let lead: ModelIdentity?
  let trunk: Bool
  let speed: Bool
  let disabled: Bool
  let commit: (ConversationModel?) -> Void

  var body: some View {
    HStack(spacing: 0) {
      Group {
        if trunk {
          Path { p in
            p.move(to: CGPoint(x: 14, y: 0))
            p.addLine(to: CGPoint(x: 14, y: 30))
          }
          .stroke(Palette.trunk, lineWidth: 2)
        } else {
          Color.clear
        }
      }
      .frame(width: TableHead.mark, height: 30)
      HStack(spacing: 6) {
        Image(systemName: "bubble.left").font(.system(size: 11))
        Text("Replies").font(Typeface.text(12.5))
      }
      .foregroundStyle(Palette.fog).padding(.leading, 8)
      .frame(maxWidth: .infinity, alignment: .leading).tip(Self.tip)
      modelMenu.frame(width: ModelCells.modelWidth, alignment: .leading)
      effortCell.frame(width: ModelCells.effortWidth, alignment: .leading)
      if speed { Color.clear.frame(width: ModelCells.speedWidth) }
      Color.clear.frame(width: 28 + 8)
    }
    .padding(.horizontal, 8).frame(height: 30)
    .disabled(disabled)
    .accessibilityElement(children: .contain)
  }

  private var modelMenu: some View {
    Menu {
      Button { commit(nil) } label: {
        Checked(on: following, title: fallback.map { "Role default (\($0.model.model))" } ?? "Same as Lead")
      }
      Divider()
      ModelMenuItems(capabilities: capabilities, checked: following ? nil : value?.model) { capability in
        commit(ConversationModel(model: capability.model, effort: Self.effort(capability)))
      }
    } label: {
      Cell {
        if let value {
          ProviderMark(provider: value.model.provider, size: 6)
          Text(value.model.model).foregroundStyle(following ? Palette.fog : Palette.black)
            .lineLimit(1).truncationMode(.middle)
        } else if let lead {
          ProviderMark(provider: lead.provider, size: 6).opacity(0.4)
          Text(lead.model).foregroundStyle(Palette.fog).lineLimit(1).truncationMode(.middle)
        } else {
          Text("Same as Lead").foregroundStyle(Palette.fog)
        }
      }
    }
    .cellMenu()
    .accessibilityLabel("Replies model")
    .accessibilityValue(value?.model.model ?? "Same as Lead")
  }

  @ViewBuilder private var effortCell: some View {
    if let value, case .levels(let levels)? = capabilities.first(where: { $0.model == value.model })?.effort {
      Menu {
        ForEach(levels, id: \.self) { level in
          Button { commit(ConversationModel(model: value.model, effort: .level(level))) } label: {
            Checked(on: value.effort == .level(level), title: level)
          }
        }
      } label: {
        Cell { Text(EffortText.text(value.effort) ?? "").foregroundStyle(following ? Palette.fog : Palette.black) }
      }
      .cellMenu().accessibilityLabel("Replies effort")
    } else {
      Color.clear.frame(height: 1)
    }
  }

  // Replies start at medium where the model offers effort levels.
  static func effort(_ capability: ModelCapability) -> Effort {
    switch capability.effort {
    case .modelDefined: .modelDefined
    case .levels(let values): .level(values.contains("medium") ? "medium" : values.first ?? "medium")
    }
  }
}

// MARK: - Shared pieces

private struct Field<Content: View>: View {
  let label: String
  var tip: String? = nil
  @ViewBuilder let content: Content
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 4) {
        Text(label).font(Typeface.text(12, .medium)).foregroundStyle(Palette.fog)
        if let tip {
          Image(systemName: "info.circle").font(.system(size: 10)).foregroundStyle(Palette.fog).tip(tip)
            .accessibilityLabel(tip)
        }
      }
      content
    }
    .frame(maxWidth: .infinity, alignment: .leading)
  }
}

// A secondary action on a quiet fill; `primary` is the one solid button in a view.
struct SoftButton: View {
  let title: String
  var primary = false
  let action: () -> Void
  @Environment(\.isEnabled) private var enabled
  var body: some View {
    Button(action: action) {
      Text(title).font(Typeface.text(12.5, .medium))
        .foregroundStyle(primary ? Palette.onBrand : Palette.black)
        .padding(.horizontal, 12).frame(height: 28)
        .background(RoundedRectangle(cornerRadius: 7).fill(primary ? Palette.brand : Palette.soft))
        .opacity(enabled ? 1 : 0.4)
    }
    .buttonStyle(.tactile)
  }
}


private extension View {
  // Inputs sit on a quiet fill without an outline.
  func boxed() -> some View {
    background(RoundedRectangle(cornerRadius: 7).fill(Palette.soft))
  }
}

// Hovering a crew row that differs from its recommendation: one click uses it.
// It names only what would change, the model or just the effort.
private struct SuggestionChip: View {
  let model: ModelIdentity
  let effort: Effort?
  let sameModel: Bool
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      HStack(spacing: 5) {
        Image(systemName: "arrow.right").font(.system(size: 9, weight: .semibold))
        if sameModel {
          Text(EffortText.text(effort) ?? "").lineLimit(1)
        } else {
          ProviderMark(provider: model.provider, size: 6)
          Text(model.model).lineLimit(1)
        }
      }
      .font(Typeface.text(12)).foregroundStyle(Palette.ink)
      .padding(.horizontal, 8).frame(height: 24)
      .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
      .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.brand, style: StrokeStyle(lineWidth: 1, dash: [3, 2])))
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile)
    .tip("Use the recommended model").accessibilityLabel("Use recommended model \(model.model)")
  }
}

// Every role's candidates in rank order (canvas board 41). The outlined one is
// what the role gets; a faded one this Mac's CLIs do not offer, with why on hover.
private struct RecommendedPage: View {
  let table: RoleRecommendations
  let roles: [RoleRevision]
  private var rows: [RoleRecommendation] { table.roles.filter { !$0.candidates.isEmpty } }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      Text("Recommended").font(Typeface.text(20, .semibold)).foregroundStyle(Palette.black)
      VStack(spacing: 0) {
        HStack(spacing: 0) {
          Text("Role").frame(width: 170, alignment: .leading)
          Text("Models").frame(maxWidth: .infinity, alignment: .leading)
          Text("Effort").frame(width: 72, alignment: .leading)
        }
        .font(Typeface.text(11.5)).foregroundStyle(Palette.fog).padding(.horizontal, 8).frame(height: 30)
        .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
        ForEach(rows, id: \.role) { row in line(row) }
      }
    }
  }

  private func line(_ row: RoleRecommendation) -> some View {
    let pick = row.selected.flatMap { row.candidates.indices.contains($0) ? $0 : nil }
    let symbol = roles.first { $0.definition.name == row.name }?.definition.symbol ?? .sparkles
    return HStack(alignment: .top, spacing: 0) {
      HStack(spacing: 9) {
        RoleMark(symbol: symbol, size: 13, color: Palette.ink)
        Text(row.name).font(Typeface.text(13.5, .medium)).foregroundStyle(Palette.black)
      }
      .frame(width: 170, height: 26, alignment: .leading)
      VStack(alignment: .leading, spacing: 4) {
        Flow(spacing: 4) {
          ForEach(Array(row.candidates.enumerated()), id: \.offset) { index, candidate in
            if index > 0 {
              Image(systemName: "arrow.right").font(.system(size: 8, weight: .semibold)).foregroundStyle(Palette.fog)
                .frame(height: 26)
            }
            CandidateChip(candidate: candidate, picked: index == pick)
          }
        }
        if let reason = row.reason {
          Text(reason).font(Typeface.text(11.5)).foregroundStyle(Palette.fog).padding(.leading, 8)
            .fixedSize(horizontal: false, vertical: true)
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      Text(pick.flatMap { EffortText.text(row.candidates[$0].effort) } ?? "—")
        .font(Typeface.text(12.5)).foregroundStyle(Palette.fog).frame(width: 72, height: 26, alignment: .leading)
    }
    .padding(.horizontal, 8).padding(.vertical, 9)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
    .accessibilityElement(children: .combine)
  }
}

private struct CandidateChip: View {
  let candidate: RoleRecommendationCandidate
  let picked: Bool
  var body: some View {
    HStack(spacing: 6) {
      ProviderMark(provider: candidate.provider, size: 6).opacity(candidate.available ? 1 : 0.4)
      Text(candidate.name)
      if picked { Image(systemName: "checkmark").font(.system(size: 9, weight: .bold)) }
    }
    .font(Typeface.text(12.5, picked ? .semibold : .regular))
    .foregroundStyle(picked ? Palette.black : candidate.available ? Palette.ink : Palette.fog)
    .padding(.horizontal, 9).frame(height: 26)
    .background {
      if picked {
        RoundedRectangle(cornerRadius: 7).fill(Palette.sheet)
          .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.brand, lineWidth: 1.5))
      }
    }
    .tip(candidate.unavailable?.message ?? "")
    .accessibilityLabel(
      candidate.name + (picked ? ", recommended" : candidate.available ? "" : ", unavailable: " + (candidate.unavailable?.message ?? "")))
  }
}

// Wraps its children onto new lines when the row runs out of width.
private struct Flow: Layout {
  var spacing: CGFloat = 4
  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    let width = proposal.width ?? .infinity
    var x: CGFloat = 0, y: CGFloat = 0, line: CGFloat = 0, widest: CGFloat = 0
    for view in subviews {
      let size = view.sizeThatFits(.unspecified)
      if x > 0 && x + size.width > width {
        y += line + spacing
        x = 0
        line = 0
      }
      x += size.width + spacing
      line = max(line, size.height)
      widest = max(widest, x - spacing)
    }
    return CGSize(width: widest, height: y + line)
  }
  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
    var x = bounds.minX, y = bounds.minY, line: CGFloat = 0
    for view in subviews {
      let size = view.sizeThatFits(.unspecified)
      if x > bounds.minX && x + size.width > bounds.maxX {
        y += line + spacing
        x = bounds.minX
        line = 0
      }
      view.place(at: CGPoint(x: x, y: y), proposal: .unspecified)
      x += size.width + spacing
      line = max(line, size.height)
    }
  }
}
