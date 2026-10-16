import SwiftUI

// First run (canvas board 18): one page with no stepper. Connect a provider,
// see its limits, choose models for the default crew's roles, then start.
// Shown only while no provider was connected when the app opened.
struct OnboardingScreen: View {
  @ObservedObject var model: AppModel
  let done: () -> Void
  @State private var firstLimit = 90.0
  @State private var moreRoles = false
  @State private var recommending = false

  private var defaultTeam: ExecutionSnapshot? {
    model.savedTeams.first { $0.reference.id == model.home?.default_team.id }
  }
  // The default crew's roles, Lead first, then the remaining saved roles.
  private var crewRoles: [RoleRevision] {
    let ids = defaultTeam?.config.roles.compactMap { $0.definition?.id } ?? []
    return ids.compactMap { id in model.roleList.first { $0.id == id } }
  }
  private var otherRoles: [RoleRevision] {
    let ids = Set(crewRoles.map(\.id))
    return model.roleList.filter { !ids.contains($0.id) }
  }
  private var limitProviders: [String] {
    var order: [String] = []
    for entry in model.home?.policy.windows ?? [] where !order.contains(entry.provider) {
      order.append(entry.provider)
    }
    return order
  }
  private var ready: Bool {
    !(model.home?.clients.isEmpty ?? true)
      && crewRoles.first.map { $0.definition.model != nil } == true
  }

  var body: some View {
    HStack(spacing: 0) {
      brand.frame(width: 358)
      Rectangle().fill(Palette.rule).frame(width: 1)
      ScrollView {
        VStack(alignment: .leading, spacing: 28) {
          section("연결") {
            if let state = model.cliUpdates {
              ForEach(state.rows) { row in
                ProviderConnection(
                  model: model, row: row, state: state, firstLimit: $firstLimit,
                  first: row.id == state.rows.first?.id,
                  configure: { SettingsWindowController.shared.show(model) })
              }
              // Installing a CLI takes a while; show what is running and let it stop.
              if let status = state.busy {
                HStack(spacing: 6) {
                  ProgressView().controlSize(.small)
                  Text(status).font(Typeface.text(12)).foregroundStyle(Palette.ink)
                  if state.downloading {
                    Button("취소") { model.cancelCLIUpdate() }.buttonStyle(.tactile(.ghost))
                      .font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black).underline()
                      .disabled(model.busy)
                  }
                }
                .padding(.top, 4)
              }
            } else {
              ProgressView().controlSize(.small)
            }
          }
          section("사용 한도") {
            if limitProviders.isEmpty {
              Text("연결하면 각 AI가 알려 준 한도 구간이 여기에 보여요. 어느 구간이든 상한에 닿으면 새로 시작하기 전에 물어요.")
                .font(Typeface.text(12)).foregroundStyle(Palette.fog)
                .fixedSize(horizontal: false, vertical: true)
            } else {
              ForEach(limitProviders, id: \.self) { provider in
                ProviderLimits(model: model, provider: provider, first: provider == limitProviders.first)
              }
              Text("끌거나 숫자를 입력하세요. 각 AI가 알려 준 한도 구간만 보이고, 어느 구간이든 상한에 닿으면 새로 시작하기 전에 물어요.")
                .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
                .fixedSize(horizontal: false, vertical: true)
            }
          }
          section("역할 모델", trailing: recommendButton) {
            if crewRoles.isEmpty {
              Text("연결하면 역할마다 쓸 모델을 고를 수 있어요.").font(Typeface.text(12))
                .foregroundStyle(Palette.fog)
            }
            ForEach(Array(crewRoles.enumerated()), id: \.element.id) { index, role in
              RoleModelRow(model: model, role: role, lead: index == 0, last: index == crewRoles.count - 1)
            }
            if !otherRoles.isEmpty {
              Button {
                withAnimation(Motion.ease) { moreRoles.toggle() }
              } label: {
                HStack(spacing: 8) {
                  Image(systemName: moreRoles ? "chevron.down" : "chevron.right")
                    .font(.system(size: 9, weight: .semibold))
                  Text("다른 역할 \(otherRoles.count)개의 모델").foregroundStyle(Palette.ink)
                  Text(otherRoles.map(\.definition.name).joined(separator: ", ")).foregroundStyle(Palette.fog)
                    .lineLimit(1)
                }
                .font(Typeface.text(12.5)).frame(height: 30).contentShape(Rectangle())
              }
              .buttonStyle(.tactile)
              if moreRoles {
                ForEach(otherRoles) { role in
                  RoleModelRow(model: model, role: role, lead: false, last: true, branch: false)
                }
              }
            }
            if !crewRoles.isEmpty {
              Text("추천 받기를 누르면 연결한 모델이 역할마다 모델과 effort를 이유와 함께 골라 줘요. 고른 것만 적용해요.")
                .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
                .fixedSize(horizontal: false, vertical: true)
            }
          }
          if let error = model.error {
            Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          }
          HStack {
            Spacer()
            Button(action: done) {
              Text("시작하기").font(Typeface.text(13, .semibold)).foregroundStyle(Palette.sheet)
                .padding(.horizontal, 18).frame(height: 34)
                .background(RoundedRectangle(cornerRadius: 7).fill(Palette.black))
                .opacity(ready ? 1 : 0.35)
            }
            .buttonStyle(.tactile(.solid, radius: 8)).disabled(!ready)
            .help(ready ? "" : "제공사를 연결하고 Lead의 모델을 고르면 시작할 수 있어요")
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
      model.checkCLIUpdates(force: false)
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
      Text("연결된 AI를 확인하고, 어디까지 쓸지와 역할마다 쓸 모델을 정하면 바로 시작해요.")
        .font(Typeface.text(13)).foregroundStyle(Palette.ink).lineSpacing(3)
        .fixedSize(horizontal: false, vertical: true).padding(.top, 22)
      Spacer()
      ZStack(alignment: .bottom) {
        Branch().stroke(Palette.lime, style: StrokeStyle(lineWidth: 4, lineCap: .round))
          .frame(height: 30)
        Mascot(size: 88).offset(x: -40, y: -16)
      }
      .frame(height: 120).padding(.horizontal, -28)
      Text("구독 계정은 각 CLI의 공식 로그인을 그대로 써요. Sitta 계정은 없어요.")
        .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        .fixedSize(horizontal: false, vertical: true).padding(.top, 28)
    }
    .padding(.horizontal, 28).padding(.bottom, 28)
    .frame(maxHeight: .infinity)
    .background(Palette.paper)
  }

  private var recommendButton: some View {
    Button {
      recommending = true
    } label: {
      Text("추천 받기").font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
        .padding(.horizontal, 10).frame(height: 26)
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.rule))
        .contentShape(Rectangle())
    }
    .buttonStyle(.tactile)
    .disabled(model.crews?.models.isEmpty ?? true)
    .popover(isPresented: $recommending, arrowEdge: .bottom) {
      RecommendStart(model: model) { recommending = false }
    }
  }

  private func section<Content: View, Trailing: View>(
    _ title: String, trailing: Trailing = EmptyView(), @ViewBuilder content: () -> Content
  ) -> some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack {
        Text(title).font(Typeface.text(14, .bold)).foregroundStyle(Palette.black)
        Spacer()
        trailing
      }
      Rectangle().fill(Palette.rule).frame(height: 1)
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

// One role's default model and effort, saved as soon as both are valid.
private struct RoleModelRow: View {
  @ObservedObject var model: AppModel
  let role: RoleRevision
  let lead: Bool
  let last: Bool
  var branch = true
  @State private var pendingModel: ModelIdentity?
  @State private var pendingEffort: Effort?

  private var capabilities: [ModelCapability] { model.crews?.models ?? [] }
  private var shownModel: ModelIdentity? { pendingModel ?? role.definition.model }
  private var shownEffort: Effort? { pendingModel == nil ? role.definition.effort : pendingEffort }
  private var capability: ModelCapability? { capabilities.first { $0.model == shownModel } }

  var body: some View {
    HStack(spacing: 10) {
      mark.frame(width: 44, alignment: .leading)
      Text(role.definition.name).font(Typeface.text(13, .semibold)).foregroundStyle(Palette.black)
        .lineLimit(1).frame(width: 118, alignment: .leading)
      Menu {
        ForEach(capabilities, id: \.model) { capability in
          Button(capability.model.model) { choose(capability) }
        }
      } label: {
        HStack(spacing: 8) {
          if let shownModel {
            Circle().fill(Palette.provider(shownModel.provider)).frame(width: 7, height: 7)
            Text(shownModel.model).font(Typeface.mono(12)).foregroundStyle(Palette.black).lineLimit(1)
          } else {
            Text("모델 고르기").font(Typeface.text(12.5)).foregroundStyle(lead ? Palette.red : Palette.faint)
          }
          Spacer(minLength: 4)
          Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Palette.fog)
        }
        .padding(.horizontal, 10).frame(height: 32)
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
        .contentShape(Rectangle())
      }
      .menuStyle(.button).buttonStyle(.tactile).menuIndicator(.hidden)
      .disabled(capabilities.isEmpty || model.busy)
      effortMenu.frame(width: 100)
    }
    .frame(minHeight: 36)
  }

  @ViewBuilder private var mark: some View {
    HStack(spacing: 4) {
      if lead {
        Circle().fill(Palette.sheet).overlay(Circle().strokeBorder(Palette.trunk, lineWidth: 2.5))
          .overlay(RoleMark(symbol: role.definition.symbol, size: 10, color: Palette.trunk))
          .frame(width: 20, height: 20)
      } else {
        if branch {
          Elbow(last: last).stroke(Palette.trunk, lineWidth: 2).frame(width: 18, height: 36)
            .padding(.leading, 9)
        }
        RoleMark(symbol: role.definition.symbol, size: 13)
      }
    }
  }

  @ViewBuilder private var effortMenu: some View {
    switch capability?.effort {
    case .levels(let values):
      Menu {
        ForEach(values, id: \.self) { value in Button(value) { chooseEffort(.level(value)) } }
      } label: {
        HStack {
          Text(EffortText.text(shownEffort) ?? "고르기").font(Typeface.mono(12))
            .foregroundStyle(shownEffort == nil ? Palette.red : Palette.black)
          Spacer(minLength: 2)
          Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Palette.fog)
        }
        .padding(.horizontal, 10).frame(height: 32)
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
        .contentShape(Rectangle())
      }
      .menuStyle(.button).buttonStyle(.tactile).menuIndicator(.hidden).disabled(model.busy)
    case .modelDefined:
      Text("모델이 정함").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
    case nil:
      Color.clear.frame(height: 32)
    }
  }

  private func choose(_ capability: ModelCapability) {
    switch capability.effort {
    case .modelDefined:
      save(capability.model, .modelDefined)
    case .levels(let values):
      if case .level(let current) = role.definition.effort, values.contains(current) {
        save(capability.model, .level(current))
      } else {
        // Keep the choice until a supported effort is picked; never substitute one.
        pendingModel = capability.model
        pendingEffort = nil
      }
    }
  }
  private func chooseEffort(_ effort: Effort) {
    guard let shownModel else { return }
    save(shownModel, effort)
  }
  private func save(_ identity: ModelIdentity, _ effort: Effort) {
    var definition = role.definition
    definition.model = identity
    definition.effort = effort
    if let capability = capabilities.first(where: { $0.model == identity }),
      !capability.speeds.contains(definition.speed)
    {
      definition.speed = .standard
    }
    pendingModel = nil
    pendingEffort = nil
    model.updateRole(role, definition)
  }
}

// The trunk segment beside a crew role: down from the Lead, then out to it.
private struct Elbow: Shape {
  let last: Bool
  func path(in rect: CGRect) -> Path {
    var p = Path()
    p.move(to: CGPoint(x: 0, y: 0))
    p.addLine(to: CGPoint(x: 0, y: rect.midY - 6))
    p.addQuadCurve(to: CGPoint(x: 6, y: rect.midY), control: CGPoint(x: 0, y: rect.midY))
    p.addLine(to: CGPoint(x: rect.maxX, y: rect.midY))
    if !last {
      p.move(to: CGPoint(x: 0, y: rect.midY - 6))
      p.addLine(to: CGPoint(x: 0, y: rect.maxY))
    }
    return p
  }
}
