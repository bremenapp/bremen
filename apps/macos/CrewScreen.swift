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
}

struct CrewScreen: View {
  @ObservedObject var model: AppModel
  @EnvironmentObject private var modal: ModalCenter
  @State private var page: CrewPage?
  @State private var recommending = false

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
        Text("크루").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        Button {
          ask(NamePrompt(title: "새 크루", action: "만들기") { name in
            guard let lead = model.leadRoleReference else { return }
            model.createCrew(name: name, bindings: [RoleBinding(role: lead, required: true)])
          })
        } label: {
          Image(systemName: "plus").font(.system(size: 13)).frame(width: 28, height: 28)
        }
        .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
        .tip("새 크루").accessibilityLabel("새 크루").disabled(model.busy)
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
        ListItem(title: "모든 역할", detail: "\(roles.count)", selected: shown == .roles) { page = .roles }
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
        if isDefault { DefaultDot(size: 8) }
        Spacer()
        Menu {
          Button {
            model.makeDefaultCrew(team)
          } label: {
            if isDefault { Label("기본 크루", systemImage: "checkmark") } else { Text("기본 크루로 지정") }
          }
          .disabled(isDefault)
          Button("복제…") {
            ask(NamePrompt(title: "크루 복제", action: "복제", text: team.config.name + " 사본") {
              model.copyCrew(team, name: $0)
            })
          }
          Divider()
          Button("삭제…", role: .destructive) { confirmDelete(team) }.disabled(teams.count < 2)
        } label: {
          Image(systemName: "ellipsis").font(.system(size: 13)).frame(width: 28, height: 28)
            .contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.tactile(.ghost, radius: 7)).menuIndicator(.hidden).fixedSize()
        .foregroundStyle(Palette.fog).accessibilityLabel("\(team.config.name) 크루 메뉴")
      }
      VStack(spacing: 0) {
        TableHead(trunk: true, speed: showsSpeed)
        if let lead {
          MemberLine(
            model: model, team: team, member: lead, role: role(of: lead), place: others.isEmpty ? .alone : .lead,
            speed: showsSpeed, edit: { openEditor(role(of: lead)) }, remove: nil)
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
          Button("새 역할…") { openEditor(nil, into: team) }
        } label: {
          Label("역할 추가", systemImage: "plus").font(Typeface.text(13))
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
        Text("모든 역할").font(Typeface.text(20, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        SoftButton(title: "모델 추천") { recommending = true }
          .disabled(model.crews?.models.isEmpty ?? true)
          .popover(isPresented: $recommending, arrowEdge: .bottom) {
            RecommendStart(model: model) { recommending = false }
          }
        SoftButton(title: "새 역할") { openEditor(nil) }
      }
      if model.roleRecommendation != nil { RecommendResults(model: model) }
      RoleTable(
        model: model, roles: roles, speed: showsSpeed, edit: { openEditor($0) },
        delete: { role in
          modal.confirm(
            title: "‘\(role.definition.name)’ 역할을 삭제할까요?",
            message: "지난 작업 기록은 그대로 남아요.", action: "삭제"
          ) { model.deleteRole(role) }
        })
    }
  }

  private var showsSpeed: Bool { (model.crews?.models ?? []).contains { !$0.speeds.isEmpty } }
  private func role(of member: Member) -> RoleRevision? {
    roles.first { $0.id == member.definition?.id }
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
      TextField("이름", text: $text).textFieldStyle(.plain).font(Typeface.text(13))
        .padding(.horizontal, 10).frame(height: 32)
        .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(focused ? Palette.black : Palette.rule))
        .focused($focused).onSubmit(done)
      HStack(spacing: 8) {
        Spacer()
        Button("취소", action: close).buttonStyle(DialogButton(kind: .secondary))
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
        if isDefault { DefaultDot(size: 6) }
        Spacer(minLength: 6)
        Text(detail).font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.faint)
      }
      .padding(.horizontal, 10).frame(height: 30)
      .background(RoundedRectangle(cornerRadius: 7).fill(selected ? Palette.selection : .clear))
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 7))
    .accessibilityAddTraits(selected ? .isSelected : [])
  }
}

// The crew new tasks start with, in the brand's lime.
private struct DefaultDot: View {
  let size: CGFloat
  var body: some View {
    Circle().fill(Palette.lime).frame(width: size, height: size)
      .overlay(Circle().strokeBorder(Palette.black.opacity(0.12), lineWidth: 0.5))
      .tip("새 작업의 기본 크루").accessibilityLabel("기본 크루")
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
      Text("역할").padding(.leading, Self.nameInset).frame(maxWidth: .infinity, alignment: .leading)
      Text("모델").padding(.leading, 8).frame(width: ModelCells.modelWidth, alignment: .leading)
      Text("effort").padding(.leading, 8).frame(width: ModelCells.effortWidth, alignment: .leading)
      if speed {
        Text("speed").padding(.leading, 8).frame(width: ModelCells.speedWidth, alignment: .leading)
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
  private var value: ModelSetting {
    ModelSetting(
      model: member.inherits_role_model ? base?.model : member.execution.model?.model,
      effort: member.inherits_role_effort ? base?.effort : member.execution.effort?.effort,
      speed: member.inherits_role_speed == false ? member.execution.speed : base?.speed)
  }
  private var changed: Bool { base.map { $0 != value } ?? false }

  var body: some View {
    HStack(spacing: 0) {
      TrunkMark(place: place, symbol: member.symbol)
      Button(action: edit) {
        RoleName(name: member.name, lead: place == .lead || place == .alone, unavailable: role?.tool_unavailability)
          .padding(.leading, 8).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
      }
      .buttonStyle(.plain).disabled(role == nil).accessibilityHint("역할 편집")
      ModelCells(
        capabilities: model.crews?.models ?? [], value: value, base: base, speed: speed,
        disabled: model.busy || role == nil, commit: commit)
      RowMenu(visible: hover, label: member.name) { items }.padding(.leading, 8)
    }
    .padding(.horizontal, 8).frame(height: 40)
    .background(RoundedRectangle(cornerRadius: 8).fill(hover ? Palette.soft : .clear))
    .onHover { hover = $0 }
    .contextMenu { items }
    .accessibilityElement(children: .contain)
  }

  @ViewBuilder private var items: some View {
    Button("역할 편집…", action: edit).disabled(role == nil)
    if changed {
      Button("역할 기본값으로 재설정") { commit(base ?? value) }
    }
    if let remove {
      Divider()
      Button("크루에서 제거", action: remove)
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
        capabilities: model.crews?.models ?? [], value: ModelSetting(role.definition), speed: speed,
        disabled: model.busy, commit: save)
      if edit != nil {
        RowMenu(visible: hover, label: role.definition.name) { items }.padding(.leading, 8)
      }
    }
    .padding(.horizontal, 8).frame(height: 40)
    .background(RoundedRectangle(cornerRadius: 8).fill(hover && edit != nil ? Palette.soft : .clear))
    .onHover { hover = $0 }
    .contextMenu { if edit != nil { items } }
    .accessibilityElement(children: .contain)
  }

  private var name: some View {
    RoleName(name: role.definition.name, lead: lead, unavailable: role.tool_unavailability)
      .padding(.leading, 8).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
  }

  @ViewBuilder private var items: some View {
    Button("역할 편집…") { edit?() }
    if !lead, let delete {
      Divider()
      Button("삭제…", role: .destructive, action: delete).disabled(!usedBy.isEmpty)
      if !usedBy.isEmpty {
        Text("\(usedBy.map(\.config.name).joined(separator: ", "))에서 제거하면 삭제할 수 있어요")
      }
    }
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
      if lead {
        Image(systemName: "lock.fill").font(.system(size: 8)).foregroundStyle(Palette.faint)
          .tip("Lead는 크루에서 뺄 수 없어요")
      }
      if let unavailable { CutTag(text: "쓸 수 없음").help(unavailable) }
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
    .accessibilityLabel("\(label) 메뉴")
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
}

// Model, effort and speed menus in fixed columns. Choosing a model the current
// effort or speed does not support leaves that cell to choose before saving;
// no value is substituted. With `base`, values equal to it read gray.
struct ModelCells: View {
  static let modelWidth: CGFloat = 200
  static let effortWidth: CGFloat = 96
  static let speedWidth: CGFloat = 104

  let capabilities: [ModelCapability]
  let value: ModelSetting
  var base: ModelSetting? = nil
  var speed = true
  var disabled = false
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
      if let base, let model = base.model {
        Button { choose(model) } label: { Checked(on: !own(\.model), title: "역할 기본값 (\(model.model))") }
        Divider()
      }
      ForEach(capabilities, id: \.model) { capability in
        Button { choose(capability.model) } label: {
          Checked(on: shown.model == capability.model && (base == nil || own(\.model)), title: capability.model.model)
        }
      }
    } label: {
      Cell {
        if let model = shown.model {
          Circle().fill(Palette.provider(model.provider)).frame(width: 6, height: 6)
          Text(model.model).foregroundStyle(tone(\.model)).lineLimit(1).truncationMode(.middle)
        } else {
          Text("모델 고르기").foregroundStyle(Palette.red)
        }
      }
    }
    .cellMenu()
    .tip(own(\.model) ? "이 크루에서만 바꾼 값" : "")
  }

  @ViewBuilder private var effortCell: some View {
    switch capability?.effort {
    case .levels(let values):
      Menu {
        if let base, let effort = base.effort, let text = EffortText.text(effort) {
          Button { chooseEffort(effort) } label: { Checked(on: !own(\.effort), title: "역할 기본값 (\(text))") }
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
            Text("고르기").foregroundStyle(Palette.red)
          }
        }
      }
      .cellMenu()
      .tip(own(\.effort) ? "이 크루에서만 바꾼 값" : "")
    case .modelDefined:
      Text("모델이 정함").font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.leading, 8)
    case nil:
      Text("—").font(Typeface.text(12.5)).foregroundStyle(Palette.faint).padding(.leading, 8)
    }
  }

  @ViewBuilder private var speedCell: some View {
    if let capability, !capability.speeds.isEmpty || !capability.unavailable_speeds.isEmpty {
      Menu {
        if let base, let value = base.speed {
          Button { chooseSpeed(value) } label: { Checked(on: !own(\.speed), title: "역할 기본값 (\(value.rawValue))") }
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
            Text("고르기").foregroundStyle(Palette.red)
          }
        }
      }
      .cellMenu()
      .tip(own(\.speed) ? "이 크루에서만 바꾼 값" : "")
    } else {
      Text("—").font(Typeface.text(12.5)).foregroundStyle(Palette.faint).padding(.leading, 8)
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
        .foregroundStyle(Palette.faint)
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
      Text("‘\(team.config.name)’ 크루를 삭제할까요?").font(Typeface.text(14, .semibold))
        .foregroundStyle(Palette.black)
      Text("이 크루로 시작한 작업과 크루에 있던 역할은 그대로 남아요. 삭제한 크루는 되돌릴 수 없어요.")
        .font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        .fixedSize(horizontal: false, vertical: true)
      if choosing {
        Text("새 기본 크루").font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.black)
          .padding(.top, 4)
        VStack(spacing: 0) {
          ForEach(others) { other in
            Button {
              replacement = other.reference.id
            } label: {
              HStack(spacing: 10) {
                Circle().strokeBorder(
                  replacement == other.reference.id ? Palette.black : Palette.faint,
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
        Text("‘\(next.config.name)’ 크루가 새 기본 크루가 돼요.").font(Typeface.text(12))
          .foregroundStyle(Palette.fog)
      }
      HStack(spacing: 8) {
        Spacer()
        Button("취소", action: close).buttonStyle(DialogButton(kind: .secondary))
          .keyboardShortcut(.cancelAction)
        Button("삭제") {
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
        Text(role == nil ? "새 역할" : "역할 편집").font(Typeface.text(15, .semibold))
          .foregroundStyle(Palette.black)
      }
      Field(label: "이름") {
        TextField("역할 이름", text: $draft.name).textFieldStyle(.plain).font(Typeface.text(13))
          .padding(.horizontal, 10).frame(height: 32).boxed()
      }
      Field(label: "기호") { symbols }
      Field(label: "지침") {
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
              title: "‘\(role.definition.name)’ 역할을 삭제할까요?",
              message: "지난 작업 기록은 그대로 남아요.", action: "삭제"
            ) { model.deleteRole(role) }
          } label: {
            Image(systemName: "trash").font(.system(size: 12)).frame(width: 28, height: 28)
          }
          .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
          .disabled(!usedBy.isEmpty || model.busy)
          .tip(usedBy.isEmpty ? "삭제" : "\(usedBy.map(\.config.name).joined(separator: ", "))에서 제거하면 삭제할 수 있어요")
          .accessibilityLabel("삭제")
        }
        Spacer()
        Button("취소", action: close).buttonStyle(DialogButton(kind: .secondary))
          .keyboardShortcut(.cancelAction)
        Button(role == nil ? "만들기" : "저장", action: save).buttonStyle(DialogButton(kind: .primary))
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
    Field(label: "추가할 크루") {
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
        Field(label: "모델") {
          Menu {
            ForEach(capabilities, id: \.model) { capability in
              Button(capability.model.model) {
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
            }
          } label: {
            HStack(spacing: 8) {
              if let model {
                Circle().fill(Palette.provider(model.provider)).frame(width: 8, height: 8)
                Text(model.model).font(Typeface.text(12)).foregroundStyle(Palette.black).lineLimit(1)
                  .truncationMode(.middle)
              } else {
                Text("모델 고르기").font(Typeface.text(12.5)).foregroundStyle(Palette.faint)
              }
              Spacer(minLength: 4)
              Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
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
        Field(label: "speed", tip: "빠를수록 한도를 더 써요") {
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
          Text(EffortText.text(effort) ?? "고르기").font(Typeface.text(12.5))
            .foregroundStyle(EffortText.text(effort) == nil ? Palette.faint : Palette.black)
          Spacer(minLength: 2)
          Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Palette.fog)
        }
        .padding(.horizontal, 10).frame(height: 32).boxed()
      }
      .menuStyle(.button).buttonStyle(.tactile(.ghost)).menuIndicator(.hidden)
    case .modelDefined:
      Text("모델이 정함").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        .padding(.horizontal, 10).frame(maxWidth: .infinity, alignment: .leading).frame(height: 32)
        .background(RoundedRectangle(cornerRadius: 7).fill(Palette.paper))
    case nil:
      Text("—").font(Typeface.text(12.5)).foregroundStyle(Palette.faint)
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
    Field(label: "대화 모델", tip: "답과 질문만 이 모델이 써요. 따로 고르면 메시지마다 호출이 하나 늘어요") {
      Menu {
        Button("판단 모델과 같음") { value = nil }
        Divider()
        ForEach(capabilities, id: \.model) { capability in
          Button(capability.model.model) {
            let effort: Effort =
              switch capability.effort {
              case .modelDefined: .modelDefined
              case .levels(let values): .level(values.contains("medium") ? "medium" : values.first ?? "medium")
              }
            value = ConversationModel(model: capability.model, effort: effort)
          }
        }
      } label: {
        HStack(spacing: 8) {
          if let value {
            Circle().fill(Palette.provider(value.model.provider)).frame(width: 8, height: 8)
            Text(value.model.model).font(Typeface.text(12.5)).foregroundStyle(Palette.black)
            if let effort = EffortText.text(value.effort) { Tag(text: effort) }
          } else {
            Text("판단 모델과 같음").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
          }
          Spacer(minLength: 4)
          Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Palette.fog)
        }
        .padding(.horizontal, 10).frame(height: 32).boxed()
      }
      .menuStyle(.button).buttonStyle(.tactile).menuIndicator(.hidden)
    }
  }
}

// MARK: - Recommendations

struct RecommendStart: View {
  @ObservedObject var model: AppModel
  let started: () -> Void
  @State private var chosen: ModelIdentity?
  @State private var effort: Effort?

  private var capabilities: [ModelCapability] { model.crews?.models ?? [] }

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text("모델 추천").font(Typeface.text(14, .semibold)).foregroundStyle(Palette.black)
        .tip("고른 모델이 역할마다 모델과 effort를 골라요. 사용량과 한도가 적용돼요")
      ExecutionFields(
        capabilities: capabilities, model: $chosen, effort: $effort, speed: .constant(.standard))
      HStack {
        Spacer()
        SoftButton(title: "추천 받기", primary: true) {
          guard let chosen,
            let identity = try? JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(chosen)),
            let effort, let value = try? JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(effort))
          else { return }
          model.recommendRoles(identity: identity, effort: value) { started() }
        }
        .disabled(model.busy || chosen.map { !ExecutionFields.supports(capabilities, $0, effort) } ?? true)
      }
    }
    .padding(18).frame(width: 340)
  }
}

private struct RecommendResults: View {
  @ObservedObject var model: AppModel
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack {
        Text("모델 추천").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
          .tip("모델이 낸 추천이에요. 적용하면 역할 기본값을 따르는 크루의 다음 작업부터 반영돼요")
        Spacer()
        LinkLike(title: "닫기") { model.roleRecommendation = nil }
      }
      ForEach(model.roleRecommendation?.roles ?? []) { choice in
        let role = model.roleList.first { $0.id == choice.id }
        HStack(alignment: .top, spacing: 10) {
          RoleMark(symbol: role?.definition.symbol ?? .sparkles, size: 14).frame(width: 18).padding(.top, 2)
          VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
              Text(role?.definition.name ?? "삭제된 역할").font(Typeface.text(13, .medium))
                .foregroundStyle(Palette.black)
              Circle().fill(Palette.provider(choice.model.provider)).frame(width: 6, height: 6)
              Text(choice.model.model).font(Typeface.text(11.5)).foregroundStyle(Palette.black)
              Tag(text: choice.effortLabel)
            }
            Text(choice.reason).font(Typeface.text(12)).foregroundStyle(Palette.ink)
              .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
          }
          Spacer(minLength: 8)
          if role?.reference == choice.role {
            SoftButton(title: "적용") { model.applyRoleRecommendation(choice) }.disabled(model.busy)
          } else {
            Text("역할이 바뀜").font(Typeface.text(12)).foregroundStyle(Palette.fog)
              .help("추천 뒤에 역할이 바뀌어 적용할 수 없어요")
          }
        }
        .padding(.vertical, 6)
      }
    }
    .padding(14)
    .background(RoundedRectangle(cornerRadius: 10).fill(Palette.soft))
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
          Image(systemName: "info.circle").font(.system(size: 10)).foregroundStyle(Palette.faint).tip(tip)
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
        .foregroundStyle(primary ? Palette.sheet : Palette.black)
        .padding(.horizontal, 12).frame(height: 28)
        .background(RoundedRectangle(cornerRadius: 7).fill(primary ? Palette.black : Palette.soft))
        .opacity(enabled ? 1 : 0.4)
    }
    .buttonStyle(.tactile)
  }
}

private struct LinkLike: View {
  let title: String
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      Text(title).font(Typeface.text(12, .medium)).foregroundStyle(Palette.fog)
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
