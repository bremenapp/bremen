import SwiftUI

// First run (canvas board 18): one page with no stepper. Connect a provider,
// see its limits, choose models for the default crew's roles, then start.
// Shown only while no provider was connected when the app opened.
struct OnboardingScreen: View {
  @ObservedObject var model: AppModel
  let done: () -> Void

  private var limitProviders: [String] {
    var order: [String] = []
    for entry in model.home?.policy.windows ?? [] where !order.contains(entry.provider) {
      order.append(entry.provider)
    }
    return order
  }
  private var ready: Bool {
    !(model.home?.clients.isEmpty ?? true)
      && model.roleList.first { $0.reference.id == model.leadRoleReference?.id }?.definition.model != nil
  }

  var body: some View {
    HStack(spacing: 0) {
      brand.frame(width: 358)
      Rectangle().fill(Palette.rule).frame(width: 1)
      ScrollView {
        VStack(alignment: .leading, spacing: 28) {
          section("Connections") {
            ConnectionsTab(model: model)
          }
          section("Usage limits", tip: "When any window reaches its cap, Sitta asks before starting new work") {
            if limitProviders.isEmpty {
              Text("Available after you connect").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
            } else {
              ForEach(limitProviders, id: \.self) { provider in
                ProviderLimits(model: model, provider: provider, first: provider == limitProviders.first)
              }
            }
          }
          section("Role models") {
            RoleModels(model: model)
          }
          if let error = model.error {
            Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          }
          HStack {
            Spacer()
            Button(action: done) {
              Text("Get started").font(Typeface.text(13, .semibold)).foregroundStyle(Palette.sheet)
                .padding(.horizontal, 18).frame(height: 34)
                .background(RoundedRectangle(cornerRadius: 7).fill(Palette.black))
                .opacity(ready ? 1 : 0.35)
            }
            .buttonStyle(.tactile(.solid, radius: 8)).disabled(!ready)
            .help(ready ? "" : "Connect a provider and choose the Lead's model to start")
          }
        }
        .padding(EdgeInsets(top: 44, leading: 48, bottom: 28, trailing: 48))
        .frame(maxWidth: 780, alignment: .leading)
      }
      .frame(maxWidth: .infinity)
      .background(Palette.sheet)
    }
    .onAppear {
      model.loadCrews()
    }
    .onChange(of: model.home?.clients.count) { _, _ in model.loadCrews() }
  }

  private var brand: some View {
    VStack(alignment: .leading, spacing: 0) {
      Color.clear.frame(height: 40)
      HStack(spacing: 8) {
        Mascot(size: 40)
        Text("sitta").font(Typeface.text(26, .heavy)).tracking(-1.2)
          .foregroundStyle(Palette.black)
      }
      .padding(.top, 20)
      Spacer()
      ZStack(alignment: .bottom) {
        Branch().stroke(Palette.lime, style: StrokeStyle(lineWidth: 4, lineCap: .round))
          .frame(height: 30)
        Mascot(size: 88).offset(x: -40, y: -16)
      }
      .frame(height: 120).padding(.horizontal, -28)
      Text("No Sitta account. Each CLI uses its own login.")
        .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        .fixedSize(horizontal: false, vertical: true).padding(.top, 28)
    }
    .padding(.horizontal, 28).padding(.bottom, 28)
    .frame(maxHeight: .infinity)
    .background(Palette.paper)
  }

  private func section<Content: View>(
    _ title: String, tip: String? = nil, @ViewBuilder content: () -> Content
  ) -> some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack(spacing: 5) {
        Text(title).font(Typeface.text(15, .semibold)).foregroundStyle(Palette.black)
        if let tip {
          Image(systemName: "info.circle").font(.system(size: 11)).foregroundStyle(Palette.faint).tip(tip)
            .accessibilityLabel(tip)
        }
      }
      content()
    }
  }
}

// The lime branch the nuthatch sits on.
private struct Branch: Shape {
  func path(in rect: CGRect) -> Path {
    var p = Path()
    p.move(to: CGPoint(x: 0, y: rect.maxY - 6))
    p.addQuadCurve(
      to: CGPoint(x: rect.maxX, y: rect.maxY - 14),
      control: CGPoint(x: rect.midX, y: rect.maxY + 2))
    p.move(to: CGPoint(x: rect.maxX * 0.62, y: rect.maxY - 8))
    p.addQuadCurve(
      to: CGPoint(x: rect.maxX * 0.78, y: rect.minY + 4),
      control: CGPoint(x: rect.maxX * 0.7, y: rect.minY + 10))
    return p
  }
}

// Each role's default model, effort and speed: the default crew first, then the
// remaining roles behind a disclosure. Later changes happen on the crew screen.
private struct RoleModels: View {
  @ObservedObject var model: AppModel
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
