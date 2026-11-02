import SwiftUI

struct TeamsScreen: View {
  let model: AppModel
  @State private var rolesTab = false
  @State private var selectedTeam: Int64?
  @State private var selectedRole: Int64?
  @State private var adding = false
  @State private var name = ""
  var body: some View {
    VStack(spacing: 0) {
      ScreenBar {
        Text("Teams").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        Spacer()
      }
      HStack(spacing: 0) {
        VStack(alignment: .leading, spacing: 12) {
          HStack(spacing: 12) {
            Button("Teams") { rolesTab = false }
              .foregroundStyle(rolesTab ? Palette.fog : Palette.black)
            Button("Roles") { rolesTab = true }
              .foregroundStyle(rolesTab ? Palette.black : Palette.fog)
          }.buttonStyle(.plain).font(Typeface.text(13, .semibold)).padding(.bottom, 12)
          if rolesTab {
            ForEach(model.roleList) { role in
              row(role.definition.name, selected: selectedRole == role.id, symbol: role.definition.symbol) { selectedRole = role.id }
            }
          } else {
            ForEach(model.savedTeams) { team in
              row(team.config.name, selected: selectedTeam == team.id, symbol: .nodes) { selectedTeam = team.id }
            }
            Button { adding = true; name = "" } label: { Label("New team", systemImage: "plus") }
              .buttonStyle(.tactile(.ghost)).font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.top, 8)
          }
          Spacer()
        }.padding(20).frame(width: 240)
        Rectangle().fill(Palette.rule).frame(width: 1)
        if rolesTab, let role = model.roleList.first(where: { $0.id == selectedRole }) ?? model.roleList.first {
          RoleDetail(model: model, role: role).id("\(role.id)-\(role.reference.revision)")
        } else if !rolesTab, let team = model.savedTeams.first(where: { $0.id == selectedTeam }) ?? model.savedTeams.first {
          teamDetail(team)
        } else { Spacer() }
      }
    }.background(Palette.sheet).onAppear { model.loadCrews() }
      .alert("New team", isPresented: $adding) {
        TextField("Team name", text: $name)
        Button("Cancel", role: .cancel) {}
        Button("Create") {
          if let lead = model.leadRoleReference {
            model.createCrew(name: name, bindings: [RoleBinding(role: lead)]) { selectedTeam = $0.id }
          }
        }.disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
  }
  private func row(_ name: String, selected: Bool, symbol: RoleSymbol, action: @escaping () -> Void) -> some View {
    Button(action: action) {
      HStack(spacing: 9) {
        RoleMark(symbol: symbol, size: 14, color: Palette.ink)
        Text(name).font(Typeface.text(13)).foregroundStyle(Palette.ink)
        Spacer()
      }.padding(8).background(RoundedRectangle(cornerRadius: 8).fill(selected ? Palette.soft : .clear))
    }.buttonStyle(.plain)
  }
  private func teamDetail(_ team: ExecutionSnapshot) -> some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 24) {
        Text(team.config.name).font(Typeface.text(24, .semibold)).foregroundStyle(Palette.black)
        Text("Roles").font(Typeface.text(12, .semibold)).foregroundStyle(Palette.fog)
        ForEach(model.roleList) { role in
          let included = team.config.roles.contains { $0.definition?.id == role.id }
          let lead = role.id == model.leadRoleReference?.id
          Toggle(isOn: Binding(get: { included }, set: { include in
            let current = team.config.roles.compactMap(RoleBinding.init)
            model.setCrewMembers(team, include ? current + [RoleBinding(role: role.reference)] : current.filter { $0.role.id != role.id })
          })) {
            HStack {
              RoleMark(symbol: role.definition.symbol, size: 15, color: Palette.ink)
              Text(role.definition.name).font(Typeface.text(13))
              Spacer()
              Text(role.definition.model?.model ?? "").font(Typeface.text(12)).foregroundStyle(Palette.fog)
            }
          }.toggleStyle(.checkbox).disabled(lead || model.busy)
        }
        Text("Changes apply to new tasks.").font(Typeface.text(12)).foregroundStyle(Palette.fog)
      }.padding(32).frame(maxWidth: 720, alignment: .leading).frame(maxWidth: .infinity, alignment: .leading)
    }
  }
}
private struct RoleDetail: View {
  let model: AppModel
  let role: RoleRevision
  @State private var draft = RoleDefinition(name: "", instructions: "")
  private var capabilities: [ModelCapability] {
    (model.crews?.models ?? []).filter { $0.model.provider != "antigravity" }
  }
  private var capability: ModelCapability? { capabilities.first { $0.model == draft.model } }
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 22) {
        TextField("Role name", text: $draft.name).textFieldStyle(.plain).font(Typeface.text(24, .semibold))
        Text("Instructions").font(Typeface.text(12, .semibold)).foregroundStyle(Palette.fog)
        TextEditor(text: $draft.instructions).font(Typeface.text(13)).scrollContentBackground(.hidden)
          .padding(10).frame(height: 240).overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.rule))
        HStack(spacing: 32) {
          VStack(alignment: .leading, spacing: 10) {
            Text("Model").font(Typeface.text(12, .semibold)).foregroundStyle(Palette.fog)
            Menu(draft.model?.model ?? "Choose model") {
              ForEach(Array(capabilities.enumerated()), id: \.offset) { _, capability in
                Button(capability.model.model) {
                  draft.model = capability.model
                  draft.effort = capability.default_effort
                }
              }
            }.menuStyle(.borderlessButton).fixedSize()
          }
          VStack(alignment: .leading, spacing: 10) {
            Text("Effort").font(Typeface.text(12, .semibold)).foregroundStyle(Palette.fog)
            Menu(EffortText.text(draft.effort)?.capitalized ?? "Default") {
              if case .levels(let levels) = capability?.effort {
                ForEach(levels, id: \.self) { level in Button(level.capitalized) { draft.effort = .level(level) } }
              }
            }.menuStyle(.borderlessButton).fixedSize()
          }
        }.font(Typeface.text(13)).foregroundStyle(Palette.ink)
        Text("Shared by every team using this role. Existing tasks keep their settings.")
          .font(Typeface.text(12)).foregroundStyle(Palette.fog)
        Button("Save") { model.updateRole(role, draft) }.buttonStyle(CardButton(primary: true))
          .disabled(model.busy || draft == role.definition || draft.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }.padding(32).frame(maxWidth: 760, alignment: .leading).frame(maxWidth: .infinity, alignment: .leading)
    }.onAppear { draft = role.definition }
  }
}
