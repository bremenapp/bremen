import AppKit
import SwiftUI

struct WorkspaceView: View {
  @ObservedObject var model: AppModel
  @State private var newTask = false
  @State private var settings = false
  @State private var showingTrash = false
  @State private var deleteTask: TaskRow?
  // The changes pane opens by itself once a task has changed files; a user's
  // own toggle for a task wins.
  @State private var paneChoice: [Int64: Bool] = [:]

  var body: some View {
    HStack(spacing: 0) {
      Sidebar(
        model: model, newTask: { newTask = true }, openCrew: { settings = true },
        openTrash: {
          model.refreshTrash()
          showingTrash = true
        }, openLimits: { settings = true }, opened: { newTask = false })
      if newTask || model.selected == nil {
        NewTaskScreen(model: model) { newTask = false }
      } else if let id = model.selected {
        VStack(spacing: 0) {
          TaskHeader(model: model, paneOpen: paneBinding(id), title: title(id)) {
            deleteTask = model.taskRows.first { $0.id == id }
          }
          TrunkView(items: model.trunk, usage: model.report).id(id)
          VStack(alignment: .leading, spacing: 10) {
            if let report = model.report, !report.tokens.isEmpty,
              !model.trunk.contains(where: \.isFinalLead)
            {
              TaskUsageView(report: report).id(id)
            }
            if let error = model.error { ErrorLine(text: error) { model.error = nil } }
            if model.recommendationReadyTask == id {
              Button("역할 추천 확인") {
                model.previewRoleRecommendations(id)
                settings = true
              }
            }
            ResponseCard(model: model)
            Composer(model: model)
          }
          .padding(EdgeInsets(top: 8, leading: 24, bottom: 16, trailing: 24))
        }
        .frame(minWidth: 480, maxWidth: .infinity)
        .background(Palette.sheet)
        if paneBinding(id).wrappedValue {
          ChangesPane(
            changes: model.changes, workspace: model.workspace,
            pullRequest: model.taskRows.first { $0.id == id }?.status?.pull_request_url,
            openAll: model.diff
          )
          .transition(.move(edge: .trailing))
        }
      }
    }
    .background(Palette.sheet)
    .ignoresSafeArea(.container, edges: .top)
    .onChange(of: model.selected) { _, value in if value != nil { newTask = false } }
    .confirmationDialog(
      "작업을 휴지통으로 이동할까요?",
      isPresented: Binding(get: { deleteTask != nil }, set: { if !$0 { deleteTask = nil } }),
      titleVisibility: .visible
    ) {
      Button("휴지통으로 이동", role: .destructive) {
        if let deleteTask { model.trashTask(deleteTask.id) }
        deleteTask = nil
      }
      Button("취소", role: .cancel) { deleteTask = nil }
    } message: {
      Text("실행 중인 작업은 멈춰요. 기록과 Sitta가 만든 작업 폴더는 30일 동안 복구할 수 있고, 원래 프로젝트 폴더는 그대로예요.")
    }
    .sheet(isPresented: $showingTrash) { TrashView(model: model, showing: $showingTrash) }
    .sheet(isPresented: $settings) { SettingsView(model: model, showing: $settings) }
    .sheet(isPresented: $model.showDetail) {
      VStack(alignment: .leading) {
        Text(model.detailTitle).font(.headline)
        TextEditor(text: .constant(model.detail)).font(.system(.body, design: .monospaced))
        Button("닫기") { model.showDetail = false }.keyboardShortcut(.cancelAction)
      }.padding().frame(width: 760, height: 550)
    }
  }

  private func title(_ id: Int64) -> String {
    let request = model.taskRows.first { $0.id == id }?.request ?? ""
    return request.split(separator: "\n").first.map(String.init) ?? request
  }
  private func paneBinding(_ id: Int64) -> Binding<Bool> {
    Binding(
      get: { paneChoice[id] ?? !(model.changes?.files.isEmpty ?? true) },
      set: { paneChoice[id] = $0 })
  }
}

private struct ErrorLine: View {
  let text: String
  let close: () -> Void
  var body: some View {
    HStack(alignment: .top, spacing: 8) {
      Image(systemName: "exclamationmark.triangle").font(.system(size: 12))
      Text(text).font(Typeface.text(12.5)).textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
      Button(action: close) { Image(systemName: "xmark").font(.system(size: 10, weight: .semibold)) }
        .buttonStyle(.plain).help("닫기")
    }
    .foregroundStyle(Palette.red)
  }
}

private struct TrashView: View {
  @ObservedObject var model: AppModel
  @Binding var showing: Bool
  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      Text("휴지통").font(.title2.bold())
      Text("삭제한 날부터 30일 동안 복구할 수 있습니다. 기간이 지나면 앱이 실행 중일 때 기록과 전용 작업 폴더를 정리합니다.").foregroundStyle(
        .secondary)
      ScrollView {
        LazyVStack(alignment: .leading, spacing: 12) {
          ForEach(model.trash?.tasks ?? []) { row in
            HStack {
              VStack(alignment: .leading) {
                Text(row.task.request).lineLimit(3)
                Text(
                  "복구 기한: "
                    + Date(timeIntervalSince1970: Double(row.expires_ms) / 1000).formatted()
                ).font(.caption)
              }
              Spacer()
              Button("복구") { model.restoreTask(row.task.id) }
                .disabled(
                  model.busy || model.closing || row.purging
                    || Double(row.expires_ms) <= Date().timeIntervalSince1970 * 1000)
            }
          }
        }
      }
      if model.trash?.tasks.isEmpty != false { Text("휴지통이 비어 있습니다.") }
      HStack {
        Button("새로 고침") { model.refreshTrash() }
        if model.trash?.tasks.count == 50, let last = model.trash?.tasks.last {
          Button("이전 작업") { model.refreshTrash(before: last.task.id) }
        }
        Spacer()
        Button("닫기") { showing = false }.keyboardShortcut(.cancelAction)
      }
    }.padding().frame(width: 650, height: 460)
  }
}

private struct SettingsView: View {
  @ObservedObject var model: AppModel
  @Binding var showing: Bool
  @State private var provider = "codex"
  @State private var executable = ""
  @State private var percent = 90.0
  @State private var teamID: Int64 = 0
  @State private var modelIndex = -1
  @State private var effort = ""
  @State private var copyName = ""
  @State private var limits: [String: Double] = [:]
  var team: TeamRow? { model.teams.first { $0.id == teamID } }
  var chosen: JSON {
    model.catalog.indices.contains(modelIndex) ? model.catalog[modelIndex] : .null
  }
  var currentEffort: String {
    let value = (team?.config ?? .null)["preferences"]["effort"]["value"]
    return value["kind"].text == "model_defined" ? "모델 기본" : value["value"].text
  }
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 14) {
        Text("연결 및 팀 설정").font(.title2.bold())
        Text("공식 CLI에 로그인된 구독을 사용합니다. 연결 확인은 모델을 호출하지 않으며 API 과금은 차단됩니다.").font(.caption)
        GroupBox("제공사 연결") {
          VStack(alignment: .leading, spacing: 10) {
            Picker("제공사", selection: $provider) {
              Text("Codex").tag("codex")
              Text("Claude Code").tag("claude")
              Text("Antigravity").tag("gemini")
            }
            HStack {
              TextField("CLI 실행 파일", text: $executable)
              Button("파일 선택") {
                let panel = NSOpenPanel()
                panel.canChooseFiles = true
                panel.canChooseDirectories = false
                panel.showsHiddenFiles = true
                if panel.runModal() == .OK { executable = panel.url?.path ?? "" }
              }
            }
            HStack {
              Text("처음 연결할 때 모든 한도 구간의 사용률 상한 (%)")
              TextField("상한", value: $percent, format: .number).frame(width: 70)
            }
            Text("동일 계정의 외부 사용과 전파 지연 때문에 정확한 절대 상한을 보장하지는 않습니다.").font(.caption).foregroundStyle(
              .secondary)
            Button("연결 확인 및 저장") {
              model.connect(provider: provider, executable: executable, percent: percent)
            }
            .disabled(model.busy || executable.isEmpty)
            Text(
              "저장된 연결: "
                + (model.home?.clients ?? []).map(\.provider).joined(separator: ", ")
            )
            .font(.caption).foregroundStyle(.secondary)
            Text("실행할 때 계정과 한도를 다시 확인합니다. 연결 변경은 실행 중인 작업이 없을 때만 가능합니다.").font(.caption)
          }.padding(8)
        }
        GroupBox("계정 사용률") { ProviderUsageView(usage: model.home?.usage ?? []) }
        GroupBox("Claude 추가 크레딧") {
          VStack(alignment: .leading) {
            Toggle("추가 크레딧 사용 허용", isOn: Binding(
              get: { model.home?.policy.allow_claude_credits == true },
              set: { model.setClaudeCredits($0) }))
              .disabled(model.busy)
            Text("Claude 구독의 usage credits로 Fast를 실행하도록 허용합니다. 계정에서 크레딧이 켜져 있고 CLI가 가용 여부를 확인한 경우에만 선택할 수 있습니다. 상한은 Anthropic 계정 설정을 따르며 비용은 추정으로 표시합니다.")
              .font(.caption).foregroundStyle(.secondary)
          }.padding(8)
        }
        RoleRecommendationsView(model: model) { showing = false }
        RoleSpeedsView(model: model, team: team)
        GroupBox("사용률 상한") {
          VStack(alignment: .leading, spacing: 8) {
            let windows = model.home?.policy.windows ?? []
            if windows.isEmpty { Text("연결한 계정이 보고한 한도 구간이 없습니다.").font(.caption) }
            ForEach(Array(windows.enumerated()), id: \.offset) { _, entry in
              let key = entry.provider + "\u{0}" + entry.window
              let value = Binding(
                get: { limits[key] ?? entry.percent }, set: { limits[key] = $0.rounded() })
              HStack {
                Text("\(entry.provider) \(entry.window)").frame(width: 170, alignment: .leading)
                Slider(value: value, in: 1...100, step: 1)
                  .accessibilityLabel("\(entry.provider) \(entry.window) 사용률 상한")
                TextField("상한", value: value, format: .number).frame(width: 52)
                Text("%")
              }
            }
            HStack {
              Text("실행 중인 작업은 다음 모델 호출이나 명령부터 새 상한을 적용합니다.").font(.caption)
                .foregroundStyle(.secondary)
              Spacer()
              Button("상한 저장") {
                var byProvider: [String: [String: Double]] = [:]
                for entry in windows {
                  let key = entry.provider + "\u{0}" + entry.window
                  if let value = limits[key], value != entry.percent {
                    byProvider[entry.provider, default: [:]][entry.window] = min(max(value, 1), 100)
                  }
                }
                model.setLimits(byProvider.map { (provider: $0.key, limits: $0.value) })
                limits = [:]
              }.disabled(model.busy || limits.isEmpty)
            }
          }.padding(8)
        }
        GroupBox("팀") {
          VStack(alignment: .leading, spacing: 10) {
            Picker("팀", selection: $teamID) {
              ForEach(model.teams) { Text($0.config["name"].text).tag($0.id) }
            }
            Text(
              "현재 기본 모델: "
                + ((team?.config ?? .null)["preferences"]["model"]["value"]["model"].text.isEmpty
                  ? "선택 필요"
                  : (team?.config ?? .null)["preferences"]["model"]["value"]["model"].text)
            ).font(.caption)
            if !currentEffort.isEmpty { Text("현재 effort: " + currentEffort).font(.caption) }
            Picker("기본 모델", selection: $modelIndex) {
              Text("직접 선택하세요").tag(-1)
              ForEach(Array(model.catalog.enumerated()), id: \.offset) { index, entry in
                Text("\(entry["model"]["product"].text) · \(entry["model"]["model"].text)").tag(
                  index)
              }
            }
            if chosen["effort"]["kind"].text == "levels" {
              Picker("Effort", selection: $effort) {
                Text("직접 선택하세요").tag("")
                ForEach(chosen["effort"]["values"].items.map(\.text), id: \.self) {
                  Text($0).tag($0)
                }
                ForEach(Array(chosen["unavailable_efforts"].items.enumerated()), id: \.offset) { _, item in
                  Text(item["value"].text + " · "
                    + (EffortUnavailableReason(rawValue: item["reason"].text)?.message
                      ?? "Sitta에서 사용할 수 없습니다."))
                    .foregroundStyle(.secondary)
                    .tag(item["value"].text)
                    .disabled(true)
                }
              }
            } else if chosen != .null {
              Text("이 모델은 별도의 effort 설정을 제공하지 않습니다.").font(.caption)
            }
            HStack {
              Button("팀 기본 모델 저장") {
                let value: JSON =
                  chosen["effort"]["kind"].text == "model_defined"
                  ? .object(["kind": .string("model_defined")])
                  : .object(["kind": .string("level"), "value": .string(effort)])
                if let team { model.configureTeam(team, model: chosen["model"], effort: value) }
              }.disabled(
                model.busy || chosen == .null
                  || (chosen["effort"]["kind"].text == "levels"
                    && !chosen["effort"]["values"].items.map(\.text).contains(effort)))
              Button("기본 팀으로 지정") { model.defaultTeam(teamID) }.disabled(
                model.busy || team == nil)
            }
            Text("저장한 구성은 새 작업에 적용됩니다. 기존 작업과 역할별 개별 설정은 유지됩니다. 이 값은 제품 추천이 아닌 직접 선택입니다.").font(
              .caption
            ).foregroundStyle(.secondary)
            HStack {
              TextField("복제할 팀 이름", text: $copyName)
              Button("팀 복제") { if let team { model.copyTeam(team, name: copyName) } }.disabled(
                model.busy || team == nil
                  || copyName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
          }.padding(8)
        }
        if let error = model.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
        HStack {
          if model.busy { ProgressView().controlSize(.small) }
          Spacer()
          Button("닫기") { showing = false }.keyboardShortcut(.cancelAction)
        }
      }.padding(24)
    }.frame(width: 650, height: 680)
      .onAppear {
        teamID = model.home?.default_team.id ?? 0
        loadExecutable()
        model.refreshRoles()
      }
      .onChange(of: provider) { _, _ in loadExecutable() }
      .onChange(of: modelIndex) { _, _ in effort = "" }
      .onChange(of: model.catalog) { _, _ in
        modelIndex = -1
        effort = ""
      }
      .onChange(of: teamID) { _, _ in
        modelIndex = -1
        effort = ""
      }
  }
  private func loadExecutable() {
    executable =
      model.home?.clients.first { $0.provider == provider }?.executable
      ?? ""
  }
}

private struct TaskUsageView: View {
  let report: TaskUsageReport
  @State private var expanded = false
  var body: some View {
    DisclosureGroup(isExpanded: $expanded) {
      VStack(alignment: .leading, spacing: 10) {
        Text("호출 수는 배정 모델에 보낸 턴 요청 수이며 재시도와 연속 요청을 포함합니다. 제공사 내부 호출 수와 전송 여부가 불확실한 기록은 미보고로 둡니다.")
          .font(.caption).foregroundStyle(.secondary)
        Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 8) {
          GridRow {
            Text("역할 · 모델 / 과금 경로")
            Text("호출")
            Text("입력")
            Text("출력")
          }.font(.caption.bold())
          ForEach(report.rows) { row in
            GridRow {
              VStack(alignment: .leading, spacing: 3) {
                Text("\(row.roleLabel) · \(row.modelLabel)")
                if let reported = row.id.reportedModel, reported != row.id.assigned.model {
                  Text("배정 모델: \(row.id.assigned.model)").foregroundStyle(.secondary)
                }
                Text("\(row.id.assigned.provider) · \(row.id.assigned.product) · \(row.id.billing.label) · effort \(row.effortLabel)")
                  .foregroundStyle(.secondary)
                Text("요청 speed: " + (row.id.speed?.label ?? "미보고"))
                if row.speedObservations.isEmpty { Text("실제 적용 speed: 확인 불가").foregroundStyle(.secondary) }
                ForEach(Array(row.speedObservations.enumerated()), id: \.offset) { _, observation in
                  Text("적용: " + (observation.applied?.label ?? "확인 불가") + (observation.reason.map { " · " + $0 } ?? ""))
                  if observation.billing == "claude_usage_credits", observation.estimated_cost == nil { Text("Claude usage credits · 비용 추정 미보고") }
                  if let cost = observation.estimated_cost {
                    Text("Claude usage credits · 확인된 Fast 요청 비용: " + cost.label)
                  }
                }
                if row.incomplete { Text("미완료 · 확인된 소계").foregroundStyle(.secondary) }
              }
              Text(row.callsLabel)
              Text(TaskUsageReport.count(row.input))
              Text(TaskUsageReport.count(row.output))
            }
            GridRow {
              VStack(alignment: .leading, spacing: 3) {
                if row.meters.isEmpty { Text("토큰·비용 미보고") }
                ForEach(Array(row.meters.enumerated()), id: \.offset) { _, meter in
                  Text("캐시 읽기 \(TaskUsageReport.count(meter.cached_input_tokens)) · 캐시 생성 \(TaskUsageReport.count(meter.cache_creation_input_tokens)) · 추론 \(TaskUsageReport.count(meter.reasoning_output_tokens))")
                  Text("비용: \(meter.cost?.label ?? "미보고")\(meter.is_final ? "" : " · 미완료")")
                }
              }.foregroundStyle(.secondary).gridCellColumns(4)
            }
          }
        }.font(.caption).textSelection(.enabled)
        Text("캐시·추론 토큰은 입력·출력의 세부값입니다. 비용은 보고별로 표시하며 미보고분은 포함하지 않습니다.")
          .font(.caption).foregroundStyle(.secondary)
      }.padding(.top, 8)
    } label: {
      Text(report.summary).font(.caption).lineLimit(expanded ? nil : 1).help(report.summary)
    }
    .padding(10).background(Color(nsColor: .controlBackgroundColor)).cornerRadius(6)
  }
}


private struct ProviderUsageView: View {
  let usage: [ProviderUsage]
  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      if usage.isEmpty { Text("확인한 사용률이 없습니다.").foregroundStyle(.secondary) }
      ForEach(Array(usage.enumerated()), id: \.offset) { _, provider in
        VStack(alignment: .leading, spacing: 5) {
          HStack {
            Text(["openai": "Codex", "anthropic": "Claude", "google": "Antigravity"][provider.provider] ?? provider.provider).bold()
            if let plan = provider.plan, !plan.isEmpty {
              Text(plan).font(.caption).padding(.horizontal, 6).padding(.vertical, 2)
                .background(.quaternary, in: Capsule())
            }
            Spacer()
            if let observed = provider.observedMS {
              Text(Date(timeIntervalSince1970: Double(observed) / 1000), format: .dateTime.month().day().hour().minute())
                .font(.caption).foregroundStyle(.secondary).help("최근 사용률 확인 시각")
            }
          }
          ForEach(Array(provider.windows.enumerated()), id: \.offset) { _, window in
            HStack {
              Text(window.window)
              Spacer()
              Text(window.used_percent.map { String(format: "%.1f%%", $0) } ?? "확인 불가")
              Text(Date(timeIntervalSince1970: Double(window.observed_ms) / 1000), format: .dateTime.hour().minute())
                .foregroundStyle(.secondary)
            }.font(.caption)
          }
        }
      }
    }.padding(8)
  }
}

private struct SpeedChoices: View {
  let capability: JSON
  var body: some View {
    ForEach(capability["speeds"].items.map(\.text), id: \.self) { value in
      Text(Speed(rawValue: value)?.label ?? value).tag(value)
    }
    ForEach(Array(capability["unavailable_speeds"].items.enumerated()), id: \.offset) { _, item in
      let value = Speed(rawValue: item["value"].text) ?? .standard
      Text(value.label + " · " + UnavailableSpeed(value: value, reason: item["reason"].text, provider_reason: item["provider_reason"].text).message)
        .tag(item["value"].text).disabled(true)
    }
  }
}

private struct RoleRecommendationsView: View {
  @ObservedObject var model: AppModel
  let started: @MainActor @Sendable () -> Void
  @State private var modelIndex = -1
  @State private var effort = ""
  private var chosen: JSON { model.catalog.indices.contains(modelIndex) ? model.catalog[modelIndex] : .null }
  var body: some View {
    GroupBox("역할별 모델 추천") {
      VStack(alignment: .leading, spacing: 10) {
        Text("연결된 모델이 모든 역할의 모델·effort를 추천합니다. 구독 사용량과 설정한 한도를 적용하며, 확인한 항목만 직접 적용합니다.")
          .font(.caption).foregroundStyle(.secondary)
        Picker("추천에 사용할 모델", selection: $modelIndex) {
          Text("선택 필요").tag(-1)
          ForEach(Array(model.catalog.enumerated()), id: \.offset) { index, entry in
            Text(entry["model"]["product"].text + " · " + entry["model"]["model"].text).tag(index)
          }
        }.onChange(of: modelIndex) { _, _ in effort = "" }
        if chosen["effort"]["kind"].text == "levels" {
          Picker("Effort", selection: $effort) {
            Text("선택 필요").tag("")
            ForEach(chosen["effort"]["values"].items.map(\.text), id: \.self) { Text($0).tag($0) }
          }
        }
        Button("추천 작업 시작") {
          let value: JSON = chosen["effort"]["kind"].text == "model_defined"
            ? .object(["kind": .string("model_defined")])
            : .object(["kind": .string("level"), "value": .string(effort)])
          model.recommendRoles(identity: chosen["model"], effort: value, done: started)
        }.disabled(model.busy || chosen == .null
          || (chosen["effort"]["kind"].text == "levels" && !chosen["effort"]["values"].items.map(\.text).contains(effort)))
        if let preview = model.roleRecommendation {
          Text("모델의 추천입니다. 성능 평가표가 아니며, 적용하면 역할 기본값을 따르는 크루의 이후 작업에도 반영됩니다.")
            .font(.caption).foregroundStyle(.secondary)
          ForEach(preview.roles) { choice in
            let role = model.roles.first { $0.id == choice.id }
            VStack(alignment: .leading, spacing: 5) {
              Text("\(role?.definition.name ?? "삭제된 역할") · \(choice.model.product) · \(choice.model.model)").bold()
              Text("Effort: " + choice.effortLabel).font(.caption)
              Text(choice.reason).font(.caption).textSelection(.enabled)
              if role?.reference == choice.role {
                Button("이 역할에 적용") { model.applyRoleRecommendation(choice) }.disabled(model.busy)
              } else {
                Text("역할 설정이 변경되어 이 추천을 다시 적용할 수 없습니다.").font(.caption).foregroundStyle(.secondary)
              }
            }.padding(.vertical, 4)
          }
        }
      }.padding(8)
    }
  }
}

private struct RoleDefaultsView: View {
  @ObservedObject var model: AppModel
  let role: RoleRevision
  var conversation = false
  @State private var selectedModel: JSON = .null
  @State private var effort = ""
  @State private var speed = Speed.standard
  private var modelIndex: Int { model.catalog.firstIndex { $0["model"] == selectedModel } ?? -1 }
  private var chosen: JSON { model.catalog.first { $0["model"] == selectedModel } ?? .null }
  private func load() {
    selectedModel = model.catalog.first { entry in
      guard let identity = conversation ? role.definition.conversation?.model : role.definition.model else { return false }
      return entry["model"]["provider"].text == identity.provider && entry["model"]["account"].text == identity.account
        && entry["model"]["product"].text == identity.product && entry["model"]["model"].text == identity.model
    }?["model"] ?? .null
    if case .level(let value) = (conversation ? role.definition.conversation?.effort : role.definition.effort) { effort = value } else { effort = "" }
    speed = role.definition.speed
  }
  var body: some View {
    DisclosureGroup(conversation ? "Lead 대화 모델" : role.definition.name + " 기본값") {
      if conversation { Text("질문과 최종 응답의 문장만 작성합니다. 비워 두면 Lead가 직접 쓰며 호출이 늘지 않습니다.").font(.caption).foregroundStyle(.secondary) }
      Picker("모델", selection: Binding(get: { modelIndex }, set: {
        selectedModel = model.catalog.indices.contains($0) ? model.catalog[$0]["model"] : .null
        effort = ""
      })) {
        Text(conversation ? "Lead 모델이 직접 작성" : "선택 필요").tag(-1)
        ForEach(Array(model.catalog.enumerated()), id: \.offset) { index, entry in
          Text(entry["model"]["product"].text + " · " + entry["model"]["model"].text).tag(index)
        }
      }
      if chosen["effort"]["kind"].text == "levels" {
        Picker("Effort", selection: $effort) {
          Text("선택 필요").tag("")
          ForEach(chosen["effort"]["values"].items.map(\.text), id: \.self) { Text($0).tag($0) }
          ForEach(Array(chosen["unavailable_efforts"].items.enumerated()), id: \.offset) { _, item in
            Text(item["value"].text + " · " + (EffortUnavailableReason(rawValue: item["reason"].text)?.message ?? "사용 불가"))
              .tag(item["value"].text).disabled(true)
          }
        }
      }
      if !conversation && !chosen["speeds"].items.isEmpty {
        Picker("Speed", selection: Binding(get: { speed.rawValue }, set: { speed = Speed(rawValue: $0) ?? speed })) {
          SpeedChoices(capability: chosen)
        }
      } else if !conversation && chosen != .null && speed != .standard {
        Text("이 모델은 이전 speed 선택을 지원하지 않습니다.").font(.caption)
        Button("이전 speed 선택 해제") { speed = .standard }
      }
      Button(conversation ? "대화 모델 저장" : "역할 기본값 저장") {
        let value: JSON = chosen["effort"]["kind"].text == "model_defined"
          ? .object(["kind": .string("model_defined")])
          : .object(["kind": .string("level"), "value": .string(effort)])
        if conversation { model.setRoleConversation(role, identity: chosen["model"], effort: value) }
        else { model.setRoleDefaults(role, identity: chosen["model"], effort: value, speed: speed) }
      }.disabled(model.busy || (!conversation && chosen == .null)
        || (chosen["effort"]["kind"].text == "levels" && !chosen["effort"]["values"].items.map(\.text).contains(effort))
        || (!conversation && !chosen["speeds"].items.isEmpty && !chosen["speeds"].items.map(\.text).contains(speed.rawValue))
        || (!conversation && chosen["speeds"].items.isEmpty && speed != .standard))
    }.onAppear { load() }.onChange(of: role) { _, _ in load() }
  }
}

private struct RoleSpeedsView: View {
  @ObservedObject var model: AppModel
  let team: TeamRow?
  var body: some View {
    GroupBox("역할 실행 설정") {
      VStack(alignment: .leading, spacing: 10) {
        Text("새 작업의 시작 시점에 고정됩니다. 크루 덮어쓰기를 해제하면 역할 기본값을 사용합니다.")
          .font(.caption).foregroundStyle(.secondary)
        ForEach(model.roles) { role in
          RoleDefaultsView(model: model, role: role)
          if role.definition.name == "Lead" { RoleDefaultsView(model: model, role: role, conversation: true) }
        }
        if let team {
          ForEach(Array(team.config["roles"].items.enumerated()), id: \.offset) { _, member in
            let selected = (member["execution"]["model"] == .null ? team.config["preferences"]["model"] : member["execution"]["model"])["value"]
            let available = model.catalog.first { $0["model"] == selected } ?? .null
            if member["definition"] != .null && !available["speeds"].items.isEmpty {
              Picker(member["name"].text + " · 이 크루", selection: Binding(
                get: { member["inherits_role_speed"].flag ? "" : member["execution"]["speed"].text },
                set: { model.setCrewSpeed(team, member: member, speed: Speed(rawValue: $0)) })) {
                  Text("역할 기본값").tag("")
                  SpeedChoices(capability: available)
              }.disabled(model.busy)
            }
          }
        }
      }.padding(8)
    }
  }
}
