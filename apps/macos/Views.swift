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
        }, openLimits: { settings = true })
      if let id = model.selected {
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
      } else {
        EmptyTask(open: model.opened && !model.closing) { newTask = true }
      }
    }
    .background(Palette.sheet)
    .ignoresSafeArea(.container, edges: .top)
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
    .sheet(isPresented: $newTask) { NewTaskView(model: model, showing: $newTask) }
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

private struct EmptyTask: View {
  let open: Bool
  let start: () -> Void
  var body: some View {
    VStack(spacing: 14) {
      Text("새 작업을 시작하거나 왼쪽에서 작업을 고르세요").font(Typeface.text(14)).foregroundStyle(Palette.fog)
      Button("새 작업", action: start).disabled(!open)
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .background(Palette.sheet)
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

private struct NewTaskView: View {
  @ObservedObject var model: AppModel
  @Binding var showing: Bool
  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      Text("새 작업").font(.title2.bold())
      HStack {
        Text(model.project.isEmpty ? "프로젝트를 선택하세요" : model.project).lineLimit(2).textSelection(
          .enabled)
        Spacer()
        Button("폴더 선택") { model.pickFolder() }
      }
      Picker("팀", selection: $model.selectedTeam) {
        ForEach(model.teams) { team in
          Text(team.config["name"].text).tag(team.id)
        }
      }
      let git = model.projectInfo?.git
      Picker("작업 위치", selection: $model.workspaceMode) {
        Text("직접 선택하세요").tag("")
        Text("현재 폴더").tag("current")
        if git != nil { Text("새 Git worktree").tag("git_worktree") }
      }
      if model.workspaceMode == "git_worktree", let git {
        Picker("시작 지점", selection: $model.base) {
          ForEach(git.branches) { branch in
            Text(
              branch.name + (branch.default ? " (기본 브랜치)" : branch.current ? " (현재 브랜치)" : "")
            ).tag(branch.name)
          }
        }
        Text(
          git.uncommitted > 0
            ? "원본 폴더의 커밋하지 않은 변경 \(git.uncommitted)개 파일은 이 작업에 들어가지 않습니다."
            : "선택한 브랜치의 커밋에서 새 작업 공간을 만듭니다."
        ).font(.caption)
      } else if model.workspaceMode == "current" {
        Text(
          git == nil
            ? "Git 저장소가 아니어서 현재 폴더에서만 작업합니다."
            : "현재 폴더에서 커밋하지 않은 변경 \(git?.uncommitted ?? 0)개 파일과 함께 작업합니다."
        ).font(.caption)
      }
      Text("작업 요청").font(.headline)
      TextEditor(text: $model.newRequest).frame(height: 150).border(Color.secondary.opacity(0.3))
        .accessibilityLabel("새 작업 요청")
      Text("보내면 작업을 만들고 바로 실행합니다. 저장된 작업을 다시 열 때는 실행하지 않습니다.").font(.caption)
        .foregroundStyle(.secondary)
      if let error = model.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
      HStack {
        Button("닫기") { showing = false }.keyboardShortcut(.cancelAction)
        Spacer()
        if model.busy { ProgressView().controlSize(.small) }
        Button("보내고 실행") { model.createTask { showing = false } }
          .disabled(
            model.busy || model.project.isEmpty || model.workspaceMode.isEmpty
              || model.newRequest.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
    }.padding(24).frame(width: 600)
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
                Text("\(row.id.role) · \(row.modelLabel)")
                if let reported = row.id.reportedModel, reported != row.id.assigned.model {
                  Text("배정 모델: \(row.id.assigned.model)").foregroundStyle(.secondary)
                }
                Text("\(row.id.assigned.provider) · \(row.id.assigned.product) · \(row.id.billing.label) · effort \(row.effortLabel)")
                  .foregroundStyle(.secondary)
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
