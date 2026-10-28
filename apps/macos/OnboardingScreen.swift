import SwiftUI

// First run (the First run board): the settings screen's provider list under a
// welcome, then the default crew's role models and Get started. Shown only
// while no provider was connected when the app opened.
struct OnboardingScreen: View {
  let model: AppModel
  let done: () -> Void

  private var ready: Bool {
    !(model.home?.clients.isEmpty ?? true)
      && model.roleList.first { $0.reference.id == model.leadRoleReference?.id }?.definition.model != nil
  }

  var body: some View {
    VStack(spacing: 0) {
      ScreenBar()
      if let error = model.error {
        ErrorLine(text: error, opensSettings: model.errorOpensSettings) { model.error = nil }
          .padding(.horizontal, 24).padding(.vertical, 10)
      }
      ScrollView {
        VStack(alignment: .leading, spacing: 26) {
          HStack(spacing: 14) {
            ProductBadge(size: 48)
            VStack(alignment: .leading, spacing: 2) {
              Text("Set up \(Product.name)").font(Typeface.text(26, .semibold)).kerning(-0.5).foregroundStyle(Palette.black)
              Text("Uses the CLIs and logins already on this Mac.").font(Typeface.text(13)).foregroundStyle(Palette.fog)
            }
          }
          section("Providers") { ProvidersList(model: model) }
          // The dots name the connected providers the recommendations come from.
          section("Role models", providers: model.recommendations == nil ? [] : connected) { RoleModels(model: model) }
          HStack {
            Spacer()
            Button(action: done) {
              Text("Get started").font(Typeface.text(13, .semibold)).foregroundStyle(Palette.onBrand)
                .padding(.horizontal, 18).frame(height: 34)
                .background(RoundedRectangle(cornerRadius: 7).fill(Palette.brand))
                .opacity(ready ? 1 : 0.35)
            }
            .buttonStyle(.tactile(.solid, radius: 8)).disabled(!ready)
            .tip(ready ? "" : "Connect a provider and choose the Lead's model to start")
          }
        }
        .frame(maxWidth: 680, alignment: .leading)
        .padding(EdgeInsets(top: 12, leading: 24, bottom: 32, trailing: 24))
        .frame(maxWidth: .infinity)
      }
    }
    .background(Palette.sheet)
    .onAppear { model.loadCrews() }
    .onChange(of: model.home?.clients.count) { _, _ in model.loadCrews() }
  }

  private var connected: [String] {
    var seen: [String] = []
    for client in model.home?.clients ?? [] where client.account != nil && !seen.contains(client.provider) {
      seen.append(client.provider)
    }
    return seen
  }

  private func section<Content: View>(
    _ title: String, providers: [String] = [], @ViewBuilder content: () -> Content
  ) -> some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack(spacing: 8) {
        Text(title).font(Typeface.text(20, .semibold)).kerning(-0.3).foregroundStyle(Palette.black)
        ForEach(providers, id: \.self) { ProviderMark(provider: $0, size: 7) }
      }
      content()
    }
  }
}

// Each role's default model, effort and speed: the default crew first, then the
// remaining roles behind a disclosure. Later changes happen on the crew screen.
private struct RoleModels: View {
  let model: AppModel
  @State private var more = false

  private var defaultTeam: ExecutionSnapshot? {
    model.savedTeams.first { $0.reference.id == model.home?.default_team.id }
  }
  private var crewRoles: [RoleRevision] {
    let ids = defaultTeam?.config.roles.compactMap { $0.definition?.id } ?? []
    return ids.compactMap { id in model.roleList.first { $0.id == id } }
  }
  private var otherRoles: [RoleRevision] {
    let ids = Set(crewRoles.map(\.id))
    return model.roleList.filter { !ids.contains($0.id) }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      if crewRoles.isEmpty {
        Text("Available after you connect").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
      } else {
        RoleTable(
          model: model, roles: more ? crewRoles + otherRoles : crewRoles,
          speed: (model.crews?.models ?? []).contains { !$0.speeds.isEmpty })
        HStack {
          if !otherRoles.isEmpty {
            Button {
              withAnimation(Motion.ease) { more.toggle() }
            } label: {
              Label(more ? "Collapse" : "Show \(otherRoles.count) more roles", systemImage: more ? "chevron.up" : "chevron.down")
                .font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
                .padding(.horizontal, 8).frame(height: 28).contentShape(Rectangle())
            }
            .buttonStyle(.tactile(.ghost, radius: 7))
          }
          Spacer()
        }
      }
    }
  }
}
