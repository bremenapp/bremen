import SwiftUI

// The crew screen from the canvas (boards 14 and 15): saved crews as a Lead
// trunk with role branches, the role list, and a 296pt editor on the right.

private typealias Member = ExecutionSnapshot.Configuration.Member

private enum Editing: Equatable {
  case role(Int64, crew: Int64?)
  case new
}

// Glyph order in the symbol picker: the default roles first, then the rest.
let pickerSymbols: [RoleSymbol] = [
  .compass, .layers, .code, .shieldCheck, .cursor, .eye, .pen,
  .nodes, .magnifyingGlass, .sparkles, .flask, .book, .bug,
]

struct CrewScreen: View {
  @ObservedObject var model: AppModel
  @EnvironmentObject private var modal: ModalCenter
  @State private var editing: Editing?
  @State private var recommending = false

  private var teams: [ExecutionSnapshot] { model.savedTeams }
  private var roles: [RoleRevision] { model.roleList }

  private func ask(_ prompt: NamePrompt) {
    modal.present { NameCard(prompt: prompt, close: modal.dismiss) }
  }
  private func confirmDelete(_ team: ExecutionSnapshot) {
    modal.present {
      DeleteCrewDialog(
        model: model, team: team, others: teams.filter { $0.id != team.id },
        isDefault: team.reference.id == model.home?.default_team.id, close: modal.dismiss)
    }
  }

  var body: some View {
    VStack(spacing: 0) {
      ScreenBar {
        Text("크루").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        CrewButton(title: "모델 추천") { recommending = true }
          .popover(isPresented: $recommending, arrowEdge: .bottom) {
            RecommendStart(model: model) { recommending = false }
          }
      }
      columns
    }
  }

  private var columns: some View {
    HStack(spacing: 0) {
      ScrollView {
        VStack(alignment: .leading, spacing: 22) {
          if model.roleRecommendation != nil { RecommendResults(model: model) }
          crewsSection
          rolesSection
          if let error = model.error {
            Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          }
        }
        .padding(.horizontal, 24).padding(.top, 6).padding(.bottom, 24)
      }
      .frame(minWidth: 420, maxWidth: .infinity)
      Rectangle().fill(Palette.rule).frame(width: 1)
      Group {
        switch editing {
        case .role(let id, let crew):
          if let role = roles.first(where: { $0.id == id }) {
            RoleEditor(
              model: model, role: role, crew: teams.first { $0.reference.id == crew },
              lead: role.reference.id == model.leadRoleReference?.id,
              close: { editing = nil }
            ).id("\(id)-\(crew ?? 0)-\(role.reference.revision)")
          } else {
            EditorHint()
          }
        case .new:
          RoleEditor(model: model, role: nil, crew: nil, lead: false) { editing = nil }
        case nil:
          EditorHint()
        }
      }
      .frame(width: 296)
    }
    .background(Palette.sheet)
    .onAppear { model.loadCrews() }
  }

  private var crewsSection: some View {
    VStack(alignment: .leading, spacing: 8) {
      SectionHead(title: "저장한 크루", add: "새 크루") {
        ask(NamePrompt(title: "새 크루", action: "만들기") { name in
          guard let lead = model.leadRoleReference else { return }
          model.createCrew(name: name, bindings: [RoleBinding(role: lead, required: true)])
        })
      }
      ForEach(teams) { team in
        CrewRow(
          model: model, team: team, isDefault: team.reference.id == model.home?.default_team.id,
          selected: editing, select: { editing = $0 },
          copy: {
            ask(NamePrompt(title: "크루 복제", action: "복제", text: team.config.name + " 사본") {
              model.copyCrew(team, name: $0)
            })
          },
          delete: teams.count > 1 ? { confirmDelete(team) } : nil)
        Rectangle().fill(Palette.rule).frame(height: 1)
      }
      Text("리드가 계획하고 다른 역할의 결과를 확인해요. 리드는 빠질 수 없고, 다른 역할은 넣거나 뺄 수 있어요. 모델이 함께 보이면 이 크루에서만 바꾼 값이에요.")
        .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        .fixedSize(horizontal: false, vertical: true)
    }
  }

  private var rolesSection: some View {
    VStack(alignment: .leading, spacing: 8) {
      SectionHead(title: "역할", add: "새 역할") { editing = .new }
      LazyVGrid(columns: [GridItem(.adaptive(minimum: 200), spacing: 10)], spacing: 10) {
        ForEach(roles) { role in
          RoleCard(
            model: model, role: role, lead: role.reference.id == model.leadRoleReference?.id,
            selected: editing == .role(role.id, crew: nil)
          ) { editing = .role(role.id, crew: nil) }
        }
      }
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
      Text(prompt.title).font(Typeface.text(14, .bold)).foregroundStyle(Palette.black)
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

private struct SectionHead: View {
  let title: String
  let add: String
  let action: () -> Void
  var body: some View {
    HStack {
      Text(title).font(Typeface.text(13, .bold)).foregroundStyle(Palette.black)
      Spacer()
      Button(action: action) {
        Image(systemName: "plus").font(.system(size: 12, weight: .medium)).foregroundStyle(Palette.fog)
          .frame(width: 26, height: 26).contentShape(Rectangle())
      }
      .buttonStyle(.tactile).help(add).accessibilityLabel(add)
    }
  }
}

private struct EditorHint: View {
  var body: some View {
    VStack(spacing: 8) {
      Image(systemName: "person.2").font(.system(size: 18)).foregroundStyle(Palette.faint)
      Text("역할을 고르면 여기서 고쳐요").font(Typeface.text(12)).foregroundStyle(Palette.fog)
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }
}

// MARK: - Crew rows

private struct CrewRow: View {
  @ObservedObject var model: AppModel
  let team: ExecutionSnapshot
  let isDefault: Bool
  let selected: Editing?
  let select: (Editing) -> Void
  let copy: () -> Void
  // Nil while this is the only saved crew: the last one cannot be deleted.
  let delete: (() -> Void)?

  private var lead: Member? {
    team.config.orchestrator.flatMap { id in team.config.roles.first { $0.id == id } }
  }
  private var others: [Member] { team.config.roles.filter { $0.id != team.config.orchestrator } }
  private var missing: [RoleRevision] {
    let inside = Set(team.config.roles.compactMap { $0.definition?.id })
    return model.roleList.filter { !inside.contains($0.id) }
  }

  var body: some View {
    HStack(alignment: .top, spacing: 8) {
      VStack(alignment: .leading, spacing: 4) {
        Text(team.config.name).font(Typeface.text(13, .bold)).foregroundStyle(Palette.black)
          .lineLimit(1)
        if isDefault {
          Text("기본").font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.sheet)
            .padding(.horizontal, 6).padding(.vertical, 1)
            .background(Capsule().fill(Palette.black))
        }
      }
      .frame(width: 84, alignment: .leading).padding(.top, 6)
      if let lead {
        Chip(member: lead, team: team, lead: true, selected: isSelected(lead)) {
          if let id = lead.definition?.id { select(.role(id, crew: team.reference.id)) }
        }
      }
      CrewFlow(spacing: 6) {
        ForEach(others) { member in
          Chip(
            member: member, team: team, lead: false, selected: isSelected(member),
            remove: member.definition == nil ? nil : { remove(member) }
          ) {
            if let id = member.definition?.id { select(.role(id, crew: team.reference.id)) }
          }
        }
        Menu {
          ForEach(missing) { role in
            Button(role.definition.name) { add(role) }
          }
          if !missing.isEmpty { Divider() }
          Button("새 역할 만들기") { select(.new) }
        } label: {
          HStack(spacing: 4) {
            Image(systemName: "plus").font(.system(size: 10, weight: .semibold))
            Text("역할").font(Typeface.text(12))
          }
          .foregroundStyle(Palette.fog).padding(.horizontal, 9).frame(height: 30)
          .overlay(
            RoundedRectangle(cornerRadius: 6).strokeBorder(
              Palette.faint, style: StrokeStyle(lineWidth: 1, dash: [3, 2])))
          .contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.tactile(.ghost)).menuIndicator(.hidden).fixedSize()
        .disabled(model.busy).help("이 크루에 역할 넣기")
      }
      .padding(.leading, 16)
      .background(alignment: .topLeading) { Bough().stroke(Palette.ink, lineWidth: 2).frame(width: 18, height: 30).offset(x: -4) }
      Menu {
        Button("기본 크루로 지정") { model.makeDefaultCrew(team) }.disabled(isDefault)
        Button("복제…", action: copy)
        Divider()
        Button("삭제…", role: .destructive) { delete?() }.disabled(delete == nil)
      } label: {
        Image(systemName: "ellipsis").font(.system(size: 12)).foregroundStyle(Palette.fog)
          .frame(width: 26, height: 30)
      }
      .menuStyle(.button).buttonStyle(.tactile(.ghost)).menuIndicator(.hidden).fixedSize()
      .accessibilityLabel("\(team.config.name) 크루 메뉴")
    }
    .padding(.vertical, 10)
  }

  private func isSelected(_ member: Member) -> Bool {
    guard let id = member.definition?.id else { return false }
    return selected == .role(id, crew: team.reference.id)
  }
  private func remove(_ member: Member) {
    model.setCrewMembers(
      team, team.config.roles.filter { $0.id != member.id }.compactMap(RoleBinding.init))
  }
  private func add(_ role: RoleRevision) {
    model.setCrewMembers(
      team, team.config.roles.compactMap(RoleBinding.init) + [RoleBinding(role: role.reference)])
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
      Text("‘\(team.config.name)’ 크루를 삭제할까요?").font(Typeface.text(14, .bold))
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
        CrewButton(title: "취소", action: close)
        Button {
          model.deleteCrew(team, replacement: choosing ? replacement : nil)
          close()
        } label: {
          Text("삭제").font(Typeface.text(12.5, .semibold)).foregroundStyle(.white)
            .padding(.horizontal, 12).frame(height: 28)
            .background(RoundedRectangle(cornerRadius: 5).fill(Palette.red))
            .opacity(choosing && replacement == nil ? 0.4 : 1)
        }
        .buttonStyle(.tactile).disabled(model.busy || (choosing && replacement == nil))
        .keyboardShortcut(.defaultAction)
      }
      .padding(.top, 6)
    }
    .padding(20).frame(width: 360)
  }
}

// The fork from the Lead chip into the branch chips.
private struct Bough: Shape {
  func path(in rect: CGRect) -> Path {
    var p = Path()
    p.move(to: CGPoint(x: 0, y: 15))
    p.addLine(to: CGPoint(x: 6, y: 15))
    p.addQuadCurve(to: CGPoint(x: 16, y: 8), control: CGPoint(x: 11, y: 15))
    p.move(to: CGPoint(x: 6, y: 15))
    p.addQuadCurve(to: CGPoint(x: 16, y: 22), control: CGPoint(x: 11, y: 15))
    return p
  }
}

private struct Chip: View {
  let member: Member
  let team: ExecutionSnapshot
  let lead: Bool
  let selected: Bool
  var remove: (() -> Void)? = nil
  let action: () -> Void
  @State private var hover = false

  // A crew override, shown next to the name; inherited values stay hidden.
  private var override: (model: ModelIdentity?, effort: Effort?)? {
    let model = member.inherits_role_model ? nil : member.execution.model?.model
    let effort = member.inherits_role_effort ? nil : member.execution.effort?.effort
    return model == nil && effort == nil ? nil : (model, effort)
  }

  var body: some View {
    HStack(spacing: 6) {
      if lead {
        Circle().fill(Palette.sheet).overlay(Circle().strokeBorder(Palette.trunk, lineWidth: 2.5))
          .overlay(RoleMark(symbol: member.symbol, size: 10, color: Palette.trunk))
          .frame(width: 18, height: 18)
      } else {
        RoleMark(symbol: member.symbol, size: 13)
      }
      Text(member.name).font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.black)
        .lineLimit(1)
      if let override {
        HStack(spacing: 4) {
          if let model = override.model {
            Circle().fill(Palette.provider(model.provider)).frame(width: 6, height: 6)
            Text(model.model)
          }
          if let effort = EffortText.text(override.effort) { Text(effort) }
        }
        .font(Typeface.mono(11)).foregroundStyle(Palette.black)
      }
      if lead {
        Image(systemName: "lock.fill").font(.system(size: 8)).foregroundStyle(Palette.faint)
          .help("리드는 모든 크루에 항상 있어요")
      } else if let remove, hover || selected {
        Button(action: remove) {
          Image(systemName: "xmark").font(.system(size: 8, weight: .bold)).foregroundStyle(Palette.fog)
            .frame(width: 16, height: 16).background(RoundedRectangle(cornerRadius: 4).fill(Palette.soft))
        }
        .buttonStyle(.tactile).help("이 크루에서 빼기").accessibilityLabel("\(member.name) 빼기")
      }
    }
    .padding(.leading, lead ? 5 : 8).padding(.trailing, 10).frame(height: 30)
    .background(RoundedRectangle(cornerRadius: 6).fill(Palette.sheet))
    .overlay(
      RoundedRectangle(cornerRadius: 6).strokeBorder(
        selected ? Palette.black : Palette.rule, lineWidth: selected ? 2 : 1))
    .contentShape(Rectangle())
    .onTapGesture(perform: action)
    .onHover { hover = $0 }
    .accessibilityElement(children: .contain)
    .accessibilityAddTraits(.isButton)
    .accessibilityLabel(member.name)
  }
}

// MARK: - Role cards

private struct RoleCard: View {
  @ObservedObject var model: AppModel
  let role: RoleRevision
  let lead: Bool
  let selected: Bool
  let action: () -> Void

  var body: some View {
    Button(action: action) {
      VStack(alignment: .leading, spacing: 8) {
        HStack(spacing: 8) {
          SymbolRing(symbol: role.definition.symbol, lead: lead)
          Text(role.definition.name).font(Typeface.text(13, .bold)).foregroundStyle(Palette.black)
            .lineLimit(1)
        }
        Text(role.definition.instructions).font(Typeface.text(12)).foregroundStyle(Palette.fog)
          .lineLimit(2, reservesSpace: true).frame(maxWidth: .infinity, alignment: .leading)
        HStack(spacing: 6) {
          ModelSummary(model: role.definition.model, effort: role.definition.effort, speed: role.definition.speed)
          if let reason = role.tool_unavailability { CutTag(text: "쓸 수 없음").help(reason) }
        }
      }
      .padding(14)
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(RoundedRectangle(cornerRadius: 10).fill(Palette.sheet))
      .overlay(
        RoundedRectangle(cornerRadius: 10).strokeBorder(
          selected ? Palette.black : Palette.rule, lineWidth: selected ? 2 : 1))
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile)
  }
}

private struct SymbolRing: View {
  let symbol: RoleSymbol
  var lead = false
  var body: some View {
    Group {
      if lead {
        Circle().fill(Palette.sheet).overlay(Circle().strokeBorder(Palette.trunk, lineWidth: 2.5))
          .overlay(RoleMark(symbol: symbol, size: 13, color: Palette.trunk))
          .frame(width: 26, height: 26)
      } else {
        RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.rule)
          .overlay(RoleMark(symbol: symbol, size: 15))
      }
    }
    .frame(width: 30, height: 30)
  }
}

private struct ModelSummary: View {
  let model: ModelIdentity?
  let effort: Effort?
  let speed: Speed
  var body: some View {
    HStack(spacing: 6) {
      if let model {
        Circle().fill(Palette.provider(model.provider)).frame(width: 6, height: 6)
        Text(model.model).font(Typeface.mono(11.5)).foregroundStyle(Palette.black).lineLimit(1)
        if let effort = EffortText.text(effort) { Tag(text: effort) }
        if speed != .standard { Tag(text: speed.label.lowercased()) }
      } else {
        Text("모델 고르기").font(Typeface.text(11.5)).foregroundStyle(Palette.red)
      }
    }
  }
}

private struct Tag: View {
  let text: String
  var body: some View {
    Text(text).font(Typeface.mono(10, .medium)).foregroundStyle(Palette.fog)
      .padding(.horizontal, 4).overlay(RoundedRectangle(cornerRadius: 3).strokeBorder(Palette.rule))
  }
}

// MARK: - Editor

private struct RoleEditor: View {
  @ObservedObject var model: AppModel
  @EnvironmentObject private var modal: ModalCenter
  let role: RoleRevision?
  // Editing from a crew chip can change that crew's own model, effort and speed.
  let crew: ExecutionSnapshot?
  let lead: Bool
  let close: () -> Void

  @State private var draft = RoleDefinition(name: "", instructions: "")
  @State private var crewOnly = false
  @State private var crewModel: ModelIdentity?
  @State private var crewEffort: Effort?
  @State private var crewSpeed: Speed = .standard
  @State private var joinCrews: Set<Int64> = []

  private var member: Member? {
    crew?.config.roles.first { $0.definition?.id == role?.id }
  }
  private var usedBy: [ExecutionSnapshot] {
    guard let role else { return [] }
    return model.savedTeams.filter { $0.config.roles.contains { $0.definition?.id == role.id } }
  }
  private var capabilities: [ModelCapability] { model.crews?.models ?? [] }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      header
      ScrollView {
        VStack(alignment: .leading, spacing: 14) {
          // The core's reason, shown as given; the role stays editable.
          if let reason = role?.tool_unavailability {
            Label(reason, systemImage: "nosign").font(Typeface.text(12)).foregroundStyle(Palette.fog)
              .fixedSize(horizontal: false, vertical: true)
          }
          if crew != nil, member != nil { scope }
          if !crewOnly {
            Field(label: "기호") { symbols }
            Field(label: "이름") {
              TextField("역할 이름", text: $draft.name).textFieldStyle(.plain).font(Typeface.text(13))
                .padding(.horizontal, 10).frame(height: 32).boxed()
            }
          }
          ExecutionFields(
            capabilities: capabilities,
            model: crewOnly ? $crewModel : $draft.model,
            effort: crewOnly ? $crewEffort : $draft.effort,
            speed: crewOnly ? $crewSpeed : $draft.speed)
          if lead && !crewOnly { ConversationField(capabilities: capabilities, value: $draft.conversation) }
          if !crewOnly {
            Field(label: "지침", note: "이 역할의 모델에게 그대로 전달돼요") {
              TextEditor(text: $draft.instructions).font(Typeface.text(12.5)).scrollContentBackground(.hidden)
                .padding(6).frame(minHeight: 92).boxed()
            }
          }
          if role == nil { joinList } else { usedList }
        }
      }
      footer
    }
    .padding(EdgeInsets(top: 0, leading: 18, bottom: 18, trailing: 18))
    .onAppear(perform: load)
  }

  private var header: some View {
    HStack(spacing: 8) {
      SymbolRing(symbol: draft.symbol, lead: lead)
      Text(role == nil ? "새 역할" : (draft.name.isEmpty ? "이름 없음" : draft.name))
        .font(Typeface.text(15, .bold)).foregroundStyle(Palette.black).lineLimit(1)
      Spacer()
      if lead {
        Label("지울 수 없음", systemImage: "lock.fill").font(Typeface.text(11)).foregroundStyle(Palette.fog)
      } else if role != nil {
        Button {
          modal.confirm(
            title: "\(role?.definition.name ?? "") 역할을 삭제할까요?",
            message: "지난 작업 기록에는 그대로 남아요. 삭제한 역할은 되돌릴 수 없어요.", action: "삭제"
          ) {
            if let role { model.deleteRole(role) }
            close()
          }
        } label: {
          Image(systemName: "trash").font(.system(size: 12)).foregroundStyle(Palette.fog)
            .frame(width: 26, height: 26)
        }
        .buttonStyle(.tactile).disabled(!usedBy.isEmpty || model.busy)
        .help(usedBy.isEmpty ? "삭제" : "쓰는 크루에서 먼저 빼 주세요")
        .accessibilityLabel("삭제")
      }
    }
    .frame(height: Toolbar.height)
  }

  private var scope: some View {
    Field(label: "바꿀 곳") {
      SlidingSegments(
        options: [(false, "역할 기본값"), (true, "\(crew?.config.name ?? "") 크루만")], selection: $crewOnly)
    }
  }

  private var symbols: some View {
    LazyVGrid(columns: Array(repeating: GridItem(.fixed(28), spacing: 6), count: 6), alignment: .leading, spacing: 4) {
      ForEach(pickerSymbols, id: \.self) { symbol in
        Button { draft.symbol = symbol } label: {
          RoleMark(symbol: symbol, size: 15).frame(width: 28, height: 28)
            .overlay(
              RoundedRectangle(cornerRadius: 6).strokeBorder(
                draft.symbol == symbol ? Palette.black : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.tactile)
        .accessibilityLabel(symbol.rawValue)
        .accessibilityAddTraits(draft.symbol == symbol ? .isSelected : [])
      }
    }
  }

  private var usedList: some View {
    Field(label: "쓰는 크루", note: usedBy.isEmpty || lead ? nil : "삭제하려면 먼저 이 크루들에서 빼 주세요") {
      VStack(spacing: 0) {
        if usedBy.isEmpty {
          Text("아직 어느 크루에도 없어요").font(Typeface.text(12)).foregroundStyle(Palette.fog)
            .frame(maxWidth: .infinity, alignment: .leading).padding(10)
        }
        ForEach(usedBy) { team in
          let member = team.config.roles.first { $0.definition?.id == role?.id }
          HStack(spacing: 6) {
            Text(team.config.name).font(Typeface.text(12.5)).foregroundStyle(Palette.ink).lineLimit(1)
            if let member, let binding = RoleBinding(member), binding.model != nil || binding.effort != nil || binding.speed != nil {
              if let model = binding.model {
                Circle().fill(Palette.provider(model.provider)).frame(width: 6, height: 6)
                Text(model.model).font(Typeface.mono(11)).foregroundStyle(Palette.black).lineLimit(1)
              }
              if let effort = EffortText.text(binding.effort) { Tag(text: effort) }
              if let speed = binding.speed { Tag(text: speed.label.lowercased()) }
              Spacer(minLength: 4)
              LinkLike(title: "되돌리기") {
                if let id = role?.id { model.setCrewExecution(team, role: id, model: nil, effort: nil, speed: nil) }
              }
            } else {
              Spacer(minLength: 4)
              Text("역할 설정").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
            }
            if !lead, let member {
              LinkLike(title: "빼기") {
                model.setCrewMembers(
                  team, team.config.roles.filter { $0.id != member.id }.compactMap(RoleBinding.init))
              }
            }
          }
          .padding(.horizontal, 10).frame(minHeight: 36)
          if team.id != usedBy.last?.id { Rectangle().fill(Palette.rule).frame(height: 1) }
        }
      }
      .boxed()
    }
  }

  private var joinList: some View {
    Field(label: "크루에 넣기", note: "만든 뒤에도 크루에서 넣고 뺄 수 있어요") {
      VStack(spacing: 0) {
        ForEach(model.savedTeams) { team in
          Toggle(isOn: Binding(
            get: { joinCrews.contains(team.reference.id) },
            set: { if $0 { joinCrews.insert(team.reference.id) } else { joinCrews.remove(team.reference.id) } })
          ) {
            Text(team.config.name).font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
          }
          .toggleStyle(.checkbox).padding(.horizontal, 10).frame(height: 32)
          .frame(maxWidth: .infinity, alignment: .leading)
          if team.id != model.savedTeams.last?.id { Rectangle().fill(Palette.rule).frame(height: 1) }
        }
      }
      .boxed()
    }
  }

  private var footer: some View {
    VStack(alignment: .trailing, spacing: 6) {
      HStack(spacing: 8) {
        Spacer()
        CrewButton(title: "취소", action: close)
        CrewButton(title: role == nil ? "만들기" : "저장", primary: true, action: save)
          .disabled(!valid || model.busy)
      }
      if role == nil && !valid {
        Text("이름과 모델을 정하면 만들 수 있어요").font(Typeface.text(11)).foregroundStyle(Palette.fog)
      }
    }
  }

  private var valid: Bool {
    if crewOnly { return true }
    guard !draft.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, let chosen = draft.model
    else { return false }
    return ExecutionFields.supports(capabilities, chosen, draft.effort)
  }

  private func load() {
    if let role {
      draft = role.definition
    } else {
      draft = RoleDefinition(name: "", instructions: "")
    }
    if let member, let binding = RoleBinding(member) {
      crewModel = binding.model ?? role?.definition.model
      crewEffort = binding.effort ?? role?.definition.effort
      crewSpeed = binding.speed ?? role?.definition.speed ?? .standard
      crewOnly = binding.model != nil || binding.effort != nil || binding.speed != nil
    }
  }

  private func save() {
    if crewOnly, let crew, let role {
      model.setCrewExecution(
        crew, role: role.id,
        model: crewModel == role.definition.model ? nil : crewModel,
        effort: crewEffort == role.definition.effort ? nil : crewEffort,
        speed: crewSpeed == role.definition.speed ? nil : crewSpeed)
    } else if let role {
      model.updateRole(role, draft)
    } else {
      var definition = draft
      definition.name = definition.name.trimmingCharacters(in: .whitespacesAndNewlines)
      let teams = model.savedTeams.filter { joinCrews.contains($0.reference.id) }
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
                Text(model.model).font(Typeface.mono(12)).foregroundStyle(Palette.black).lineLimit(1)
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
          .menuStyle(.button).buttonStyle(.tactile).menuIndicator(.hidden)
        }
        Field(label: "effort") {
          effortMenu.frame(width: 84)
        }
      }
      if let chosen, !chosen.speeds.isEmpty || !chosen.unavailable_speeds.isEmpty {
        Field(label: "speed", note: "빠를수록 같은 일에 한도를 더 써요. 이 모델과 계정이 지원하는 값만 고를 수 있어요.") {
          HStack(spacing: 2) {
            ForEach(Speed.allCases, id: \.self) { value in
              let blocked = chosen.unavailable_speeds.first { $0.value == value }
              let usable = value == .standard || chosen.speeds.contains(value)
              Button { speed = value } label: {
                Text(value.label).font(Typeface.mono(11.5, speed == value ? .medium : .regular))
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
          Text(EffortText.text(effort) ?? "고르기").font(Typeface.mono(12.5))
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
        .background(RoundedRectangle(cornerRadius: 6).fill(Palette.paper))
    case nil:
      Text("—").font(Typeface.mono(12.5)).foregroundStyle(Palette.faint)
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
    Field(
      label: "대화 모델",
      note: "사용자에게 보내는 답과 질문만 이 모델이 써요. 판단은 위 모델이 해요. 따로 고르면 메시지마다 호출이 하나 늘어요."
    ) {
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
            Text(value.model.model).font(Typeface.mono(12.5)).foregroundStyle(Palette.black)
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
      Text("역할 모델 추천").font(Typeface.text(14, .bold)).foregroundStyle(Palette.black)
      Text("고른 모델이 역할마다 모델과 effort를 이유와 함께 골라 줘요. 구독 사용량과 설정한 한도가 적용되고, 고른 것만 적용해요.")
        .font(Typeface.text(12)).foregroundStyle(Palette.ink).fixedSize(horizontal: false, vertical: true)
      ExecutionFields(
        capabilities: capabilities, model: $chosen, effort: $effort, speed: .constant(.standard))
      HStack {
        Spacer()
        CrewButton(title: "추천 받기", primary: true) {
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
        Text("모델 추천").font(Typeface.text(13, .bold)).foregroundStyle(Palette.black)
        Spacer()
        LinkLike(title: "닫기") { model.roleRecommendation = nil }
      }
      Text("모델이 낸 추천이에요. 성능을 잰 결과가 아니에요. 적용하면 역할 기본값을 따르는 크루의 다음 작업부터 반영돼요.")
        .font(Typeface.text(11.5)).foregroundStyle(Palette.fog).fixedSize(horizontal: false, vertical: true)
      ForEach(model.roleRecommendation?.roles ?? []) { choice in
        let role = model.roleList.first { $0.id == choice.id }
        HStack(alignment: .top, spacing: 10) {
          RoleMark(symbol: role?.definition.symbol ?? .sparkles, size: 14).frame(width: 18).padding(.top, 2)
          VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
              Text(role?.definition.name ?? "삭제된 역할").font(Typeface.text(12.5, .semibold))
                .foregroundStyle(Palette.black)
              Circle().fill(Palette.provider(choice.model.provider)).frame(width: 6, height: 6)
              Text(choice.model.model).font(Typeface.mono(11.5)).foregroundStyle(Palette.black)
              Tag(text: choice.effortLabel)
            }
            Text(choice.reason).font(Typeface.text(12)).foregroundStyle(Palette.ink)
              .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
          }
          Spacer(minLength: 8)
          if role?.reference == choice.role {
            CrewButton(title: "적용") { model.applyRoleRecommendation(choice) }.disabled(model.busy)
          } else {
            Text("역할이 바뀌어 적용할 수 없어요").font(Typeface.text(11)).foregroundStyle(Palette.fog)
              .frame(width: 110, alignment: .trailing)
          }
        }
        .padding(.vertical, 6)
      }
    }
    .padding(14)
    .background(RoundedRectangle(cornerRadius: 10).strokeBorder(Palette.rule))
  }
}

// MARK: - Shared pieces

private struct Field<Content: View>: View {
  let label: String
  var note: String? = nil
  @ViewBuilder let content: Content
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(label).font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.black)
      content
      if let note {
        Text(note).font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
          .fixedSize(horizontal: false, vertical: true)
      }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
  }
}

private struct CrewButton: View {
  let title: String
  var primary = false
  let action: () -> Void
  @Environment(\.isEnabled) private var enabled
  var body: some View {
    Button(action: action) {
      Text(title).font(Typeface.text(12.5, .medium))
        .foregroundStyle(primary ? Palette.sheet : Palette.ink)
        .padding(.horizontal, 10).frame(height: 28)
        .background(RoundedRectangle(cornerRadius: 5).fill(primary ? Palette.black : Palette.sheet))
        .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(primary ? Palette.black : Palette.rule))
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
      Text(title).font(Typeface.text(12, .medium)).underline().foregroundStyle(Palette.black)
    }
    .buttonStyle(.tactile)
  }
}

private extension View {
  func boxed() -> some View {
    background(RoundedRectangle(cornerRadius: 6).fill(Palette.sheet))
      .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
  }
}

private struct CrewFlow: Layout {
  var spacing: CGFloat
  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    arrange(proposal.width ?? .infinity, subviews).size
  }
  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
    for (index, point) in arrange(bounds.width, subviews).points.enumerated() {
      subviews[index].place(at: CGPoint(x: bounds.minX + point.x, y: bounds.minY + point.y), proposal: .unspecified)
    }
  }
  private func arrange(_ width: CGFloat, _ subviews: Subviews) -> (size: CGSize, points: [CGPoint]) {
    var points: [CGPoint] = []
    var x: CGFloat = 0
    var y: CGFloat = 0
    var line: CGFloat = 0
    var widest: CGFloat = 0
    for view in subviews {
      let size = view.sizeThatFits(.unspecified)
      if x > 0 && x + size.width > width {
        x = 0
        y += line + spacing
        line = 0
      }
      points.append(CGPoint(x: x, y: y))
      x += size.width + spacing
      widest = max(widest, x - spacing)
      line = max(line, size.height)
    }
    return (CGSize(width: widest, height: y + line), points)
  }
}
