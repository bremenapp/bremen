import AppKit
import SwiftUI

struct WorkspaceView: View {
  @ObservedObject var model: AppModel
  @State private var newTask = false
  @State private var settings = false
  @State private var showingTrash = false
  @State private var showingUsage = false
  @State private var deleteTask: TaskRow?

  var body: some View {
    VStack(spacing: 0) {
      HSplitView {
        VStack(alignment: .leading, spacing: 12) {
          HStack {
            Text("작업").font(.title2.bold())
            Spacer()
            Button {
              model.refreshHome()
            } label: {
              Image(systemName: "arrow.clockwise")
            }.help("작업 목록 새로 고침")
          }
          Button("새 작업") { newTask = true }.disabled(!model.opened || model.busy || model.closing)
          ScrollView {
            LazyVStack(alignment: .leading, spacing: 8) {
              ForEach(model.taskRows) { task in
                Button {
                  model.openTask(task.id, prepare: !task.prepared)
                } label: {
                  VStack(alignment: .leading, spacing: 4) {
                    Text(task.request).lineLimit(3).frame(
                      maxWidth: .infinity, alignment: .leading)
                    Text("#\(task.id) · \(stateName(task.state))").font(.caption)
                      .foregroundStyle(.secondary)
                    if !task.prepared { Text("선택하면 실행 준비").font(.caption) }
                  }.padding(8).background(
                    model.selected == task.id ? Color.accentColor.opacity(0.12) : Color.clear
                  ).cornerRadius(6)
                }.buttonStyle(.plain).disabled(model.busy || model.closing)
                  .contextMenu { Button("휴지통으로 이동", role: .destructive) { deleteTask = task } }
              }
            }
          }
          if model.taskRows.count == 50, let last = model.taskRows.last {
            Button("이전 작업") { model.refreshHome(before: last.id) }
          }
          Spacer(minLength: 0)
          Button("사용률") { showingUsage = true }
            .popover(isPresented: $showingUsage) { ProviderUsageView(usage: model.home?.usage ?? []).padding().frame(width: 360) }
          Button("연결 및 팀 설정") { settings = true }.disabled(!model.opened || model.closing)
          Button("휴지통") {
            model.refreshTrash()
            showingTrash = true
          }.disabled(!model.opened || model.closing)
          Text(model.storageLabel).font(.caption).foregroundStyle(.secondary).help(
            model.storageHelp)
          if model.storage?.error != nil {
            Text("저장 공간 확인 필요").font(.caption).foregroundStyle(.orange).help(model.storageHelp)
          }
          Text("기능 검증용 화면").font(.caption).foregroundStyle(.secondary)
        }.padding().frame(minWidth: 220, idealWidth: 260, maxWidth: 330)
        TaskView(model: model).frame(minWidth: 520)
      }
      if model.busy { ProgressView().progressViewStyle(.linear) }
      if model.closing {
        Text("작업을 멈추고 종료 상태를 저장하고 있습니다…").frame(maxWidth: .infinity, alignment: .leading).padding(
          10)
      } else if let error = model.error {
        HStack(alignment: .top) {
          Text(error).textSelection(.enabled).foregroundStyle(.red).frame(
            maxWidth: .infinity, alignment: .leading)
          Button("닫기") { model.error = nil }
        }.padding(10)
      }
    }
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
      Text("실행 중인 작업은 멈춥니다. 기록과 Sitta 전용 작업 폴더는 30일 동안 복구할 수 있습니다. 원래 프로젝트 폴더는 유지됩니다.")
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

private func stateName(_ value: String) -> String {
  [
    "Ready": "준비", "Running": "실행 중", "Stopping": "정리 중", "Waiting": "대기",
    "Blocked": "확인 필요", "Interrupted": "중단", "Completed": "완료",
  ][value] ?? value
}

private struct TaskView: View {
  @ObservedObject var model: AppModel
  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      if let id = model.selected {
        HStack {
          Text("작업 #\(id)").font(.title2.bold())
          Spacer()
          Button("변경 보기") { model.diff() }.disabled(
            !model.canAct || (model.control?.running ?? false))
          Button("새로 연결") { model.openTask(id) }.disabled(model.busy || model.closing)
        }
        Text(
          (model.control?.status ?? "").isEmpty
            ? ((model.control?.running ?? false) ? "실행 중" : "명시적으로 실행하거나 메시지를 보내세요")
            : (model.control?.status ?? "")
        )
        .foregroundStyle(.secondary).textSelection(.enabled)
        if !model.connected { Text("작업 상태를 확인할 때까지 실행과 승인을 사용할 수 없습니다.").font(.caption) }
        if !model.historyNotice.isEmpty {
          Text(model.historyNotice).font(.caption).foregroundStyle(.secondary)
        }
        HStack {
          Button("이전 기록") { model.history(before: model.firstSequence) }.disabled(
            !model.canAct || !model.historyHasPrevious || model.firstSequence <= 1)
          if model.browsingHistory {
            Button("다음 기록") { model.history(before: model.lastSequence + 101) }.disabled(
              !model.canAct || !model.historyHasMore)
            Button("최신 기록") { model.openTask(id) }.disabled(model.busy || model.closing)
          } else {
            Button("기록 페이지 보기") { model.history(before: model.lastSequence + 1) }.disabled(
              !model.canAct || model.lastSequence == 0)
          }
        }
        ScrollView {
          LazyVStack(alignment: .leading, spacing: 12) {
            ForEach(model.events) { entry in
              VStack(alignment: .leading, spacing: 4) {
                Text("\(entry.source) · \(entry.kind)").font(.caption).foregroundStyle(.secondary)
                if !entry.notice.isEmpty {
                  Text(entry.notice).font(.caption).foregroundStyle(.secondary)
                }
                if !entry.text.isEmpty {
                  Text(entry.text).textSelection(.enabled).frame(
                    maxWidth: .infinity, alignment: .leading)
                }
                if !entry.detail.isEmpty {
                  DisclosureGroup("상세") {
                    Text(entry.detail).textSelection(.enabled).font(.caption)
                  }
                }
                if let reference = entry.reference {
                  Button("실행 근거 보기") { model.inspect(reference) }.disabled(!model.canAct)
                }
              }.padding(10).background(Color(nsColor: .controlBackgroundColor)).cornerRadius(6)
            }
            if let report = model.report {
              TaskUsageView(report: report).id(model.selected)
            }
          }
        }
        if model.control?.pending != nil { ApprovalView(model: model) }
        if !(model.control?.question ?? "").isEmpty {
          Text((model.control?.question ?? "")).font(.headline).textSelection(.enabled)
        }
        HStack {
          Button("실행") { model.action(.run) }.disabled(
            !model.canAct || !(model.control?.can_run ?? false))
          Button("취소") { model.action(.cancel) }.disabled(
            !model.canAct || !(model.control?.can_cancel ?? false))
          if model.control?.recovery != nil {
            Button("중단된 실행 확인") { model.action(.recover) }.disabled(
              !model.canAct || (model.control?.running ?? false))
          }
          Spacer()
          if (model.control?.pending_messages ?? 0) > 0 {
            Text("대기 메시지 \((model.control?.pending_messages ?? 0))개").font(.caption)
          }
        }
        TextEditor(text: $model.draft).frame(minHeight: 70, maxHeight: 100).border(
          Color.secondary.opacity(0.3)
        )
        .accessibilityLabel("후속 메시지")
        HStack {
          Text("메시지는 다음 실행 경계에서 반영됩니다. 즉시 멈추려면 취소하세요.").font(.caption).foregroundStyle(.secondary)
          Spacer()
          Button(model.control?.question == nil ? "메시지 보내기" : "답변 보내기") { model.sendMessage() }
            .disabled(
              !model.canAct || model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
      } else {
        Spacer()
        Text("프로젝트와 팀을 선택해 작업을 만드세요").font(.title2)
        Text("저장된 작업을 열어도 모델이 자동으로 실행되지는 않습니다.").foregroundStyle(.secondary)
        Spacer()
      }
    }.padding()
  }
}

private struct ApprovalView: View {
  @ObservedObject var model: AppModel
  var cleanup: Bool { model.control?.pending?.kind.contains("cleanup") ?? false }
  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      Text(cleanup ? "실행 종료 확인" : "실행 승인 요청").font(.headline)
      if cleanup {
        Text("이 실행의 제공사 작업과 분리·원격 쓰기가 모두 끝났음을 확인한 경우에만 종료를 확인하세요.").font(.caption)
      }
      ScrollView {
        Text(model.control?.pending?.detail.pretty ?? "").font(
          .system(.caption, design: .monospaced)
        )
        .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
      }
      .frame(maxHeight: 170)
      HStack {
        Button(cleanup ? "종료 미확인" : "거부") { model.action(.respond(false)) }
        Button(cleanup ? "모두 종료됨 확인" : "이 요청 허용") { model.action(.respond(true)) }
      }.disabled(!model.canAct)
    }.padding(12).background(Color.orange.opacity(0.08)).cornerRadius(8)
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
                Text("\(row.id.role) · \(row.modelLabel)")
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

private struct RoleDefaultsView: View {
  @ObservedObject var model: AppModel
  let role: RoleRevision
  @State private var selectedModel: JSON = .null
  @State private var effort = ""
  @State private var speed = Speed.standard
  private var modelIndex: Int { model.catalog.firstIndex { $0["model"] == selectedModel } ?? -1 }
  private var chosen: JSON { model.catalog.first { $0["model"] == selectedModel } ?? .null }
  private func load() {
    selectedModel = model.catalog.first { entry in
      guard let identity = role.definition.model else { return false }
      return entry["model"]["provider"].text == identity.provider && entry["model"]["account"].text == identity.account
        && entry["model"]["product"].text == identity.product && entry["model"]["model"].text == identity.model
    }?["model"] ?? .null
    if case .level(let value) = role.definition.effort { effort = value } else { effort = "" }
    speed = role.definition.speed
  }
  var body: some View {
    DisclosureGroup(role.definition.name + " 기본값") {
      Picker("모델", selection: Binding(get: { modelIndex }, set: {
        selectedModel = model.catalog.indices.contains($0) ? model.catalog[$0]["model"] : .null
        effort = ""
      })) {
        Text("선택 필요").tag(-1)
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
      if !chosen["speeds"].items.isEmpty {
        Picker("Speed", selection: Binding(get: { speed.rawValue }, set: { speed = Speed(rawValue: $0) ?? speed })) {
          SpeedChoices(capability: chosen)
        }
      } else if chosen != .null && speed != .standard {
        Text("이 모델은 이전 speed 선택을 지원하지 않습니다.").font(.caption)
        Button("이전 speed 선택 해제") { speed = .standard }
      }
      Button("역할 기본값 저장") {
        let value: JSON = chosen["effort"]["kind"].text == "model_defined"
          ? .object(["kind": .string("model_defined")])
          : .object(["kind": .string("level"), "value": .string(effort)])
        model.setRoleDefaults(role, identity: chosen["model"], effort: value, speed: speed)
      }.disabled(model.busy || chosen == .null
        || (chosen["effort"]["kind"].text == "levels" && !chosen["effort"]["values"].items.map(\.text).contains(effort))
        || (!chosen["speeds"].items.isEmpty && !chosen["speeds"].items.map(\.text).contains(speed.rawValue))
        || (chosen["speeds"].items.isEmpty && speed != .standard))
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
