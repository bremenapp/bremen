import SwiftUI

// Crews store role membership. Settings are edited in the role list and shared
// by every crew using the role. Name, symbol and instructions open in a role editor.

private typealias Member = ExecutionSnapshot.Configuration.Member

// Glyph order in the symbol picker: the default roles first, then the rest.
let pickerSymbols: [RoleSymbol] = [
  .compass, .layers, .code, .shieldCheck, .cursor, .eye, .pen,
  .nodes, .magnifyingGlass, .sparkles, .flask, .book, .bug,
]

// Roles as rows and crews as columns (the Roles & crews board). A role's model,
// effort and speed change here for every crew using it; a crew is the roles
// checked in its column. The Lead belongs to every crew. The role columns stay
// put and the crew columns scroll sideways once they outgrow the page.
struct RolesCrewsScreen: View {
  @ObservedObject var model: AppModel
  @EnvironmentObject private var modal: ModalCenter
  static let crewWidth: CGFloat = 88
  static let nameWidth: CGFloat = 150
  private static let headHeight: CGFloat = 48
  @State private var crewRoom: CGFloat = 0

  private var teams: [ExecutionSnapshot] { model.savedTeams }
  private var roles: [RoleRevision] { model.roleList }
  private var defaultCrew: Int64? { model.home?.default_team.id }
  private var showsSpeed: Bool { (model.crews?.models ?? []).contains { !$0.speeds.isEmpty } }
  private var crewsWidth: CGFloat { CGFloat(teams.count) * Self.crewWidth + 36 }
  private func isLead(_ role: RoleRevision) -> Bool { role.reference.id == model.leadRoleReference?.id }

  var body: some View {
    VStack(spacing: 0) {
      ScreenBar {
        Text("Roles & crews").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        if model.recommendations != nil {
          // A button like the other secondary actions: a quiet fill, a ranked-list glyph.
          Button(action: showRecommendations) {
            Label("Recommended models", systemImage: "list.number")
              .font(Typeface.text(12.5, .medium)).foregroundStyle(Palette.black)
              .padding(.horizontal, 11).frame(height: 28)
              .background(RoundedRectangle(cornerRadius: 7).fill(Palette.soft))
              .contentShape(RoundedRectangle(cornerRadius: 7))
          }
          .buttonStyle(.tactile)
        }
      }
      ScrollView {
        VStack(alignment: .leading, spacing: 14) {
          undoBanner
          HStack(alignment: .top, spacing: 0) {
            roleColumns.fixedSize(horizontal: true, vertical: false)
            crewColumns
          }
          if let error = model.error {
            Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          }
        }
        .frame(maxWidth: 1080, alignment: .leading)
        .padding(.horizontal, 32).padding(.top, 24).padding(.bottom, 32)
        .frame(maxWidth: .infinity, alignment: .leading)
      }
    }
    .background(Palette.sheet)
    .onAppear { model.loadCrews() }
  }

  private var roleColumns: some View {
    VStack(spacing: 0) {
      TableHead(speed: showsSpeed, nameWidth: Self.nameWidth)
        .frame(height: Self.headHeight, alignment: .bottom)
      ForEach(roles) { role in
        RoleLine(
          model: model, role: role, speed: showsSpeed, nameWidth: Self.nameWidth, edit: { openEditor(role) },
          delete: { confirmDeleteRole(role) })
        if isLead(role) {
          RepliesLine(
            capabilities: model.crews?.models ?? [], value: role.definition.conversation,
            following: role.definition.conversation == nil, lead: role.definition.model,
            nameWidth: Self.nameWidth, disabled: model.busy
          ) { next in
            var definition = role.definition
            definition.conversation = next
            model.updateRole(role, definition)
          }
        }
      }
      Button { openEditor(nil) } label: {
        Label("New role", systemImage: "plus").font(Typeface.text(13))
          .padding(.horizontal, 8).frame(height: 30).contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
      .padding(.leading, TableHead.nameInset - 8).padding(.top, 6)
      .frame(maxWidth: .infinity, alignment: .leading)
      .disabled(model.busy)
    }
  }

  // Rows line up with the role columns by height: 40 per role, 30 for Replies.
  private var crewColumns: some View {
    ScrollView(.horizontal) {
      VStack(alignment: .leading, spacing: 0) {
        HStack(alignment: .bottom, spacing: 0) {
          ForEach(teams) { crewHeader($0) }
          newCrewButton
        }
        .frame(height: Self.headHeight, alignment: .bottom)
        ForEach(roles) { role in
          HStack(spacing: 0) { ForEach(teams) { team in membership(role, in: team) } }
          if isLead(role) { Color.clear.frame(width: 1, height: 30) }
        }
      }
    }
    .scrollIndicators(.automatic)
    .background { GeometryReader { proxy in Color.clear.onAppear { crewRoom = proxy.size.width }
      .onChange(of: proxy.size.width) { _, width in crewRoom = width } } }
    // Crews past the edge fade out instead of being cut.
    .overlay(alignment: .trailing) {
      if crewsWidth > crewRoom + 1 {
        LinearGradient(colors: [Palette.sheet.opacity(0), Palette.sheet], startPoint: .leading, endPoint: .trailing)
          .frame(width: 28).allowsHitTesting(false)
      }
    }
  }

  // MARK: Crews as columns

  private func crewHeader(_ team: ExecutionSnapshot) -> some View {
    let isDefault = team.reference.id == defaultCrew
    return Menu {
      Button {
        model.makeDefaultCrew(team)
      } label: {
        if isDefault { Label("Default Crew", systemImage: "checkmark") } else { Text("Make Default") }
      }
      .disabled(isDefault)
      Button("Duplicate…") {
        ask(NamePrompt(title: "Duplicate crew", action: "Duplicate", text: team.config.name + " copy") {
          model.copyCrew(team, name: $0)
        })
      }
      Divider()
      Button("Delete…", role: .destructive) { confirmDelete(team) }.disabled(teams.count < 2)
    } label: {
      VStack(spacing: 3) {
        if isDefault { DefaultTag() }
        Text(team.config.name).font(Typeface.text(11.5, .medium)).foregroundStyle(Palette.ink).lineLimit(1)
      }
      .frame(width: Self.crewWidth - 8).padding(.bottom, 7).contentShape(Rectangle())
    }
    .menuStyle(.button).buttonStyle(.tactile(.ghost, radius: 7)).menuIndicator(.hidden)
    .frame(width: Self.crewWidth)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
    .padding(.bottom, 4)
    .accessibilityLabel("\(team.config.name) crew menu")
  }

  private var newCrewButton: some View {
    Button {
      ask(NamePrompt(title: "New crew", action: "Create") { name in
        guard let lead = model.leadRoleReference else { return }
        model.createCrew(name: name, bindings: [RoleBinding(role: lead, required: true)])
      })
    } label: {
      Image(systemName: "plus").font(.system(size: 12)).frame(width: 28, height: 28)
    }
    .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
    .frame(width: 36).padding(.bottom, 5)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
    .padding(.bottom, 4)
    .tip("New crew").accessibilityLabel("New crew").disabled(model.busy)
  }

  // A role is in a crew when its column is checked. The Lead is always in.
  private func membership(_ role: RoleRevision, in team: ExecutionSnapshot) -> some View {
    let lead = role.reference.id == model.leadRoleReference?.id
    let inside = team.config.roles.contains { $0.definition?.id == role.id }
    return Button {
      let bindings = team.config.roles.compactMap(RoleBinding.init)
      if inside {
        model.setCrewMembers(team, bindings.filter { $0.role.id != role.id })
      } else {
        model.setCrewMembers(team, bindings + [RoleBinding(role: role.reference)])
      }
    } label: {
      Image(systemName: inside ? "checkmark.circle.fill" : "circle")
        .font(.system(size: 15)).foregroundStyle(inside ? Palette.brand : Palette.branch)
        .frame(width: Self.crewWidth, height: 40).contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.ghost, radius: 8))
    .disabled(lead || model.busy)
    .accessibilityLabel("\(role.definition.name) in \(team.config.name)")
    .accessibilityValue(inside ? "On" : "Off")
  }

  // MARK: Recommendations

  private func showRecommendations() {
    modal.present { RecommendationsCard(model: model, close: modal.dismiss) }
  }

  // Undo stays offered while the changed roles keep the revisions apply returned.
  @ViewBuilder private var undoBanner: some View {
    if let undo = model.recommendationUndo, model.canUndoRecommendations {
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
  }

  // MARK: Dialogs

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
  private func confirmDeleteRole(_ role: RoleRevision) {
    modal.confirm(
      title: "Delete the ‘\(role.definition.name)’ role?",
      message: "Past task history stays as it is.", action: "Delete"
    ) { model.deleteRole(role) }
  }
  private func openEditor(_ role: RoleRevision?) {
    modal.present {
      RoleEditor(
        model: model, role: role, lead: role != nil && role?.reference.id == model.leadRoleReference?.id,
        joining: [], close: modal.dismiss)
    }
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

// The crew new tasks start with: a quiet label, since color marks status and actions.
struct DefaultTag: View {
  var body: some View {
    Text("Default").font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.ink)
      .padding(.horizontal, 6).frame(height: 18).background(Capsule().fill(Palette.selection))
      .tip("Default crew for new tasks").accessibilityLabel("Default crew")
  }
}

// Column labels shared by the role tables, so values line up down the page.
private struct TableHead: View {
  static let mark: CGFloat = 38
  static let nameInset: CGFloat = 8 + mark + 8
  let speed: Bool
  // Nil lets the name column take the room left.
  var nameWidth: CGFloat? = nil
  var menu = true
  var body: some View {
    HStack(spacing: 0) {
      Text("Role").padding(.leading, Self.nameInset).nameColumn(nameWidth.map { Self.nameInset + $0 })
      Text("Model").padding(.leading, 8).frame(width: ModelCells.modelWidth, alignment: .leading)
      Text(speed ? "Effort · speed" : "Effort").padding(.leading, 8).frame(width: ModelCells.tuneWidth, alignment: .leading)
      if menu { Color.clear.frame(width: 28 + 8) }
    }
    .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
    .padding(.trailing, 8).frame(height: 30)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
    .padding(.bottom, 4)
  }
}

// The Lead's ring, or a role's symbol, at the start of its row.
private struct TrunkMark: View {
  let lead: Bool
  let symbol: RoleSymbol
  var body: some View {
    Group {
      if lead {
        ZStack {
          Circle().strokeBorder(Palette.trunk, lineWidth: 2)
          RoleMark(symbol: symbol, size: 11, color: Palette.trunk)
        }
        .frame(width: 22, height: 22)
      } else {
        RoleMark(symbol: symbol, size: 14, color: Palette.ink).frame(width: 14, height: 14)
      }
    }
    .frame(width: 28, height: 40).frame(width: TableHead.mark, alignment: .leading)
  }
}

private extension View {
  func nameColumn(_ width: CGFloat?) -> some View {
    frame(width: width, alignment: .leading).frame(maxWidth: width == nil ? .infinity : nil, alignment: .leading)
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
      TableHead(speed: speed, menu: edit != nil)
      ForEach(roles) { role in
        RoleLine(
          model: model, role: role, speed: speed, edit: edit.map { open in { open(role) } },
          delete: delete.map { confirm in { confirm(role) } })
        if edit != nil, role.reference.id == model.leadRoleReference?.id {
          RepliesLine(
            capabilities: model.crews?.models ?? [], value: role.definition.conversation,
            following: role.definition.conversation == nil, lead: role.definition.model,
            disabled: model.busy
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
  var nameWidth: CGFloat? = nil
  let edit: (() -> Void)?
  let delete: (() -> Void)?
  @State private var hover = false

  private var lead: Bool { role.reference.id == model.leadRoleReference?.id }
  private var usedBy: [ExecutionSnapshot] {
    model.savedTeams.filter { $0.config.roles.contains { $0.definition?.id == role.id } }
  }

  var body: some View {
    HStack(spacing: 0) {
      TrunkMark(lead: lead, symbol: role.definition.symbol)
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
      .padding(.leading, 8).nameColumn(nameWidth.map { 8 + $0 }).contentShape(Rectangle())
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
      ModelSetting(role.definition).differs(from: $0) ? $0 : nil
    }
  }
  private func useRecommended() {
    model.applyRecommendations(roles: [role.id])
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
  func differs(from pick: RoleRecommendationCandidate) -> Bool {
    model != pick.model || effort != pick.effort
  }
  static func text(_ model: ModelIdentity?, _ effort: Effort?) -> String {
    [model?.model ?? "none", EffortText.text(effort)].compactMap { $0 }.joined(separator: " · ")
  }
}

// A model menu, and one menu for effort and speed. Choosing a model the current
// effort or speed does not support leaves that cell to choose before saving;
// no value is substituted. Standard speed goes unsaid.
struct ModelCells: View {
  static let modelWidth: CGFloat = 200
  static let tuneWidth: CGFloat = 132

  let capabilities: [ModelCapability]
  // The row's role, so VoiceOver can say whose model or effort a cell sets.
  var role = ""
  let value: ModelSetting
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
      tuneCell.frame(width: Self.tuneWidth, alignment: .leading)
    }
    .disabled(disabled)
    .onChange(of: value) { _, _ in pending = nil }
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
      ModelMenuItems(
        capabilities: capabilities, checked: shown.model
      ) { choose($0.model) }
    } label: {
      Cell {
        if let model = shown.model {
          ProviderMark(provider: model.provider, size: 6)
          Text(model.model).foregroundStyle(Palette.ink).lineLimit(1).truncationMode(.middle)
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
    .accessibilityLabel("\(role) model")
    .accessibilityValue(shown.model.map { $0.model } ?? "Not chosen")
  }

  private var speeds: Bool {
    speed && !(capability.map { $0.speeds.isEmpty && $0.unavailable_speeds.isEmpty } ?? true)
  }
  private var levels: [String]? {
    if case .levels(let values)? = capability?.effort { values } else { nil }
  }

  @ViewBuilder private var tuneCell: some View {
    if levels != nil || speeds {
      Menu {
        if let levels {
          Section("Effort") {
            ForEach(levels, id: \.self) { value in
              Button { chooseEffort(.level(value)) } label: {
                Checked(on: shown.effort == .level(value), title: value)
              }
            }
            ForEach(capability?.unavailable_efforts ?? [], id: \.value) { item in
              Button("\(item.value) (\(item.reason.message))") {}.disabled(true)
            }
          }
        }
        if speeds, let capability {
          Section("Speed") {
            ForEach(Speed.allCases, id: \.self) { value in
              if let blocked = capability.unavailable_speeds.first(where: { $0.value == value }) {
                Button("\(value.label) (\(blocked.message))") {}.disabled(true)
              } else if value == .standard || capability.speeds.contains(value) {
                Button { chooseSpeed(value) } label: { Checked(on: shown.speed == value, title: value.label) }
              }
            }
          }
        }
      } label: {
        Cell {
          if speeds, let value = shown.speed, value != .standard {
            tuneText + Text(" · " + value.label).foregroundColor(Palette.ink)
          } else if speeds, shown.speed == nil {
            tuneText + Text(" · Speed").foregroundColor(Palette.red)
          } else {
            tuneText
          }
        }
      }
      .cellMenu()
      .accessibilityLabel("\(role) effort and speed")
      .accessibilityValue([EffortText.text(shown.effort) ?? "Effort not chosen", shown.speed?.label].compactMap { $0 }.joined(separator: ", "))
    } else {
      tuneText.font(Typeface.text(12.5)).padding(.leading, 8)
    }
  }

  private var tuneText: Text {
    switch capability?.effort {
    case .levels:
      if let text = EffortText.text(shown.effort) { Text(text).foregroundColor(Palette.ink) }
      else { Text("Choose").foregroundColor(Palette.red) }
    case .modelDefined: Text("Set by model").foregroundColor(Palette.fog)
    case nil: Text("—").foregroundColor(Palette.fog)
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
        Spacer()
        // Every crew this role is in takes the change.
        if !usedBy.isEmpty {
          Text(usedBy.map(\.config.name).joined(separator: ", ")).font(Typeface.text(12)).foregroundStyle(Palette.fog)
            .lineLimit(1).truncationMode(.tail).tip("Crews using this role")
        }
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
      ExecutionFields(
        capabilities: capabilities, model: $draft.model, effort: $draft.effort,
        speed: role == nil ? $speed : $draft.speed,
        recommended: role.flatMap { model.recommendedPick(for: $0.definition.name) })
      if lead { ConversationField(capabilities: capabilities, value: $draft.conversation) }
      if role == nil, !model.savedTeams.isEmpty { joinList }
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
    guard let chosen = draft.model else { return role != nil }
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
  // Offered first in the model menu when the fields differ from it.
  var recommended: RoleRecommendationCandidate? = nil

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
            if let recommended, let next = recommended.model, next != model || recommended.effort != effort {
              Section("Recommended") {
                Button {
                  model = next
                  effort = recommended.effort
                  if speed != .standard, !(capabilities.first { $0.model == next }?.speeds.contains(speed) ?? false) {
                    speed = .standard
                  }
                } label: {
                  Label { Text(ModelSetting.text(next, recommended.effort)) } icon: { ProviderDot.image(next.provider) }
                }
              }
              Divider()
            }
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
        Field(label: "Effort") {
          effortMenu.frame(width: 84)
        }
      }
      if let chosen, !chosen.speeds.isEmpty || !chosen.unavailable_speeds.isEmpty {
        Field(label: "Speed", tip: "Faster speeds use more of your limit") {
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
  let following: Bool
  let lead: ModelIdentity?
  var nameWidth: CGFloat? = nil
  let disabled: Bool
  let commit: (ConversationModel?) -> Void

  var body: some View {
    HStack(spacing: 0) {
      Color.clear.frame(width: TableHead.mark, height: 30)
      HStack(spacing: 6) {
        Image(systemName: "bubble.left").font(.system(size: 11))
        Text("Replies").font(Typeface.text(12.5))
      }
      .foregroundStyle(Palette.fog).padding(.leading, 8)
      .nameColumn(nameWidth.map { 8 + $0 }).tip(Self.tip)
      modelMenu.frame(width: ModelCells.modelWidth, alignment: .leading)
      effortCell.frame(width: ModelCells.tuneWidth, alignment: .leading)
      Color.clear.frame(width: 28 + 8)
    }
    .padding(.horizontal, 8).frame(height: 30)
    .disabled(disabled)
    .accessibilityElement(children: .contain)
  }

  private var modelMenu: some View {
    Menu {
      Button { commit(nil) } label: {
        Checked(on: following, title: "Same as Lead")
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

// Each role's candidates in rank order (the Recommended models board). The
// outlined one is what Apply sets; the filled one with Now is what the role
// uses, or a last chip when that model isn't a candidate; one chip can be both.
// A faded one this Mac's CLIs do not offer, with why on hover. Apply changes
// one role in every crew using it; Apply all takes the rest.
// The marks Sitta gives its default roles, for a row whose role the user lacks.
enum StarterSymbol {
  static func symbol(_ key: String) -> RoleSymbol {
    switch key {
    case "orchestrator": .compass
    case "architecture": .layers
    case "implementation": .code
    case "verification": .shieldCheck
    case "design": .eye
    case "writing": .pen
    case "diagram": .nodes
    default: .sparkles
    }
  }
}

private struct RecommendationsCard: View {
  @ObservedObject var model: AppModel
  let close: () -> Void
  // Every role the table recommends, in its order (the Recommended models
  // board). A default role the user doesn't have shows too, with Add in place
  // of Apply.
  private var rows: [(role: RoleRevision?, recommendation: RoleRecommendation)] {
    (model.recommendations?.roles ?? []).filter { !$0.candidates.isEmpty }.map { recommendation in
      (model.roleList.first { $0.definition.name == recommendation.name }, recommendation)
    }
  }
  private var differing: [RoleRevision] {
    rows.compactMap { row in
      guard let role = row.role else { return nil }
      return model.recommendedPick(for: role.definition.name).flatMap { ModelSetting(role.definition).differs(from: $0) ? role : nil }
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      Text("Recommended").font(Typeface.text(20, .semibold)).foregroundStyle(Palette.black)
      VStack(spacing: 0) {
        HStack(spacing: 0) {
          Text("Role").frame(width: 150, alignment: .leading)
          Text("Candidates, in order").frame(maxWidth: .infinity, alignment: .leading)
          ChipLegend().padding(.trailing, 8)
          Color.clear.frame(width: 84)
        }
        .font(Typeface.text(11.5)).foregroundStyle(Palette.fog).padding(.horizontal, 8).frame(height: 30)
        .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
        ForEach(rows, id: \.recommendation.role) { line($0.role, $0.recommendation) }
      }
      HStack(spacing: 8) {
        Spacer()
        Button("Apply all") { model.applyRecommendations(roles: differing.map(\.id)) }
          .buttonStyle(DialogButton(kind: .secondary)).disabled(differing.isEmpty || model.busy)
        Button("Done", action: close).buttonStyle(DialogButton(kind: .primary))
          .keyboardShortcut(.defaultAction)
      }
    }
    .padding(22).frame(width: 860)
  }

  private func line(_ role: RoleRevision?, _ recommendation: RoleRecommendation) -> some View {
    let now = role.map { ModelSetting($0.definition) } ?? ModelSetting(model: nil, effort: nil, speed: nil)
    let pick = model.recommendedPick(for: recommendation.name)
    let same = pick.map { !now.differs(from: $0) } ?? false
    let picked = recommendation.selected.flatMap { recommendation.candidates.indices.contains($0) ? $0 : nil }
    let inUse = now.model.flatMap { model in recommendation.candidates.firstIndex { $0.runs(model) } }
    return HStack(alignment: .top, spacing: 0) {
      HStack(spacing: 9) {
        RoleMark(symbol: role?.definition.symbol ?? StarterSymbol.symbol(recommendation.role), size: 13, color: Palette.ink)
        Text(recommendation.name).font(Typeface.text(13.5, .medium))
          .foregroundStyle(role == nil ? Palette.fog : Palette.black)
      }
      .frame(width: 150, height: 26, alignment: .leading)
      VStack(alignment: .leading, spacing: 4) {
        Flow(spacing: 4) {
          // Each arrow wraps with the candidate after it, so a line never ends on one.
          ForEach(Array(recommendation.candidates.enumerated()), id: \.offset) { index, candidate in
            HStack(spacing: 4) {
              if index > 0 {
                Image(systemName: "arrow.right").font(.system(size: 8, weight: .semibold)).foregroundStyle(Palette.fog)
              }
              CandidateChip(
                name: candidate.name, provider: candidate.provider, picked: index == picked,
                effort: index == picked ? candidate.effort : now.effort, inUse: index == inUse, nowEffort: now.effort,
                faded: !candidate.available, why: candidate.unavailable?.message)
            }
          }
          // A model the list doesn't rank still shows, apart from the order.
          if inUse == nil, let model = now.model {
            CandidateChip(name: displayName(model), provider: model.provider, picked: false, effort: now.effort, inUse: true, nowEffort: now.effort)
              .padding(.leading, 12)
          }
        }
        if let reason = recommendation.reason {
          Text(reason).font(Typeface.text(11.5)).foregroundStyle(Palette.fog).padding(.leading, 9)
            .fixedSize(horizontal: false, vertical: true)
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      action(role, key: recommendation.role, pick: pick, same: same).frame(width: 84, height: 26, alignment: .trailing)
    }
    .padding(.horizontal, 8).padding(.vertical, 10)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
  }

  // Another role's list may name the model; otherwise its ID.
  private func displayName(_ model: ModelIdentity) -> String {
    for row in self.model.recommendations?.roles ?? [] {
      if let match = row.candidates.first(where: { $0.runs(model) }) { return match.name }
    }
    return model.model
  }

  @ViewBuilder private func action(_ role: RoleRevision?, key: String, pick: RoleRecommendationCandidate?, same: Bool) -> some View {
    if let role { action(role, pick: pick, same: same) } else if pick != nil {
      SoftButton(title: "Add") { model.addRecommendedRole(key) }.disabled(model.busy)
        .tip("Add this role with its recommendation. It joins no crew.")
    }
  }

  @ViewBuilder private func action(_ role: RoleRevision, pick: RoleRecommendationCandidate?, same: Bool) -> some View {
    if same, model.canUndoRecommendation(role: role.id) {
      Button("Undo") { model.undoRecommendations(roles: [role.id]) }
        .buttonStyle(.tactile).font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.brand)
        .disabled(model.busy)
    } else if same {
      Image(systemName: "checkmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(Palette.fog)
        .tip("Uses its recommendation").accessibilityLabel("Uses its recommendation")
    } else if pick != nil {
      SoftButton(title: "Apply") { model.applyRecommendations(roles: [role.id]) }.disabled(model.busy)
    }
  }
}

extension RoleRecommendationCandidate {
  // The same model, whichever account runs it.
  func runs(_ identity: ModelIdentity) -> Bool {
    model.map { $0.provider == identity.provider && $0.model == identity.model } ?? (model_id == identity.model)
  }
}

// One model in a role's order. The recommendation glows in the action blue,
// with its effort; the model in use has a dashed edge. One chip can be both:
// when only the effort changes, the effort in use is struck through.
private struct CandidateChip: View {
  let name: String
  let provider: String
  let picked: Bool
  let effort: Effort?
  // The role runs this model, at nowEffort.
  let inUse: Bool
  let nowEffort: Effort?
  var faded = false
  var why: String? = nil
  private var changedEffort: String? {
    picked && inUse && nowEffort != effort ? EffortText.text(nowEffort) : nil
  }
  private var label: Text {
    guard picked || inUse, let level = EffortText.text(effort) else { return Text(name) }
    guard let changedEffort else { return Text(name + " · " + level) }
    return Text(name + " · ")
      + Text(changedEffort).strikethrough().foregroundColor(Palette.fog).fontWeight(.regular)
      + Text(" " + level)
  }
  var body: some View {
    HStack(spacing: 6) {
      ProviderMark(provider: provider, size: 6).opacity(faded ? 0.4 : 1)
      label
    }
    .font(Typeface.text(12.5, picked ? .semibold : .regular))
    .foregroundStyle(picked || inUse ? Palette.black : faded ? Palette.fog : Palette.ink)
    .padding(.horizontal, 9).frame(height: 26)
    .background { ChipFace(picked: picked, inUse: inUse) }
    .tip(why ?? "")
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(
      [name, picked ? "recommended" : nil, inUse ? "in use" + (changedEffort.map { " at " + $0 } ?? "") : nil,
       faded ? "unavailable: " + (why ?? "") : nil].compactMap { $0 }.joined(separator: ", "))
  }
}

// The chip's face, shared with the legend above the table.
private struct ChipFace: View {
  let picked: Bool
  let inUse: Bool
  var radius: CGFloat = 7
  var body: some View {
    let shape = RoundedRectangle(cornerRadius: radius)
    if picked {
      shape.fill(Palette.brass.opacity(0.14))
        .overlay(shape.strokeBorder(Palette.brass, lineWidth: 1.5))
        .shadow(color: Palette.brass.opacity(0.55), radius: 9)
        .shadow(color: Palette.brass.opacity(0.3), radius: 2)
    } else if inUse {
      shape.strokeBorder(Palette.fog, style: StrokeStyle(lineWidth: 1, dash: [3, 2.5]))
    }
  }
}

// Says once what the two chip faces mean.
private struct ChipLegend: View {
  var body: some View {
    HStack(spacing: 14) {
      item(picked: true, "Recommended")
      item(picked: false, "In use")
    }
    .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
  }
  private func item(picked: Bool, _ title: String) -> some View {
    HStack(spacing: 6) {
      ChipFace(picked: picked, inUse: !picked, radius: 4).frame(width: 18, height: 12)
      Text(title)
    }
  }
}

// Wraps its children onto new lines when the row runs out of width.
struct Flow: Layout {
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
