import AppKit
import SwiftUI

struct WorkspaceView: View {
  @ObservedObject var model: AppModel
  @State private var newTask = false
  @State private var settings = false
  @State private var showingTrash = false
  @State private var deleteTask: JSON = .null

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
              ForEach(model.taskRows, id: \.selfID) { task in
                Button {
                  model.openTask(task["id"].int, prepare: !task["prepared"].flag)
                } label: {
                  VStack(alignment: .leading, spacing: 4) {
                    Text(task["request"].text).lineLimit(3).frame(
                      maxWidth: .infinity, alignment: .leading)
                    Text("#\(task["id"].int) · \(stateName(task["state"].text))").font(.caption)
                      .foregroundStyle(.secondary)
                    if !task["prepared"].flag { Text("선택하면 실행 준비").font(.caption) }
                  }.padding(8).background(
                    model.selected == task["id"].int ? Color.accentColor.opacity(0.12) : Color.clear
                  ).cornerRadius(6)
                }.buttonStyle(.plain).disabled(model.busy || model.closing)
                  .contextMenu { Button("휴지통으로 이동", role: .destructive) { deleteTask = task } }
              }
            }
          }
          if model.taskRows.count == 50, let last = model.taskRows.last {
            Button("이전 작업") { model.refreshHome(before: last["id"].int) }
          }
          Spacer(minLength: 0)
          Button("연결 및 팀 설정") { settings = true }.disabled(!model.opened || model.closing)
          Button("휴지통") {
            model.refreshTrash()
            showingTrash = true
          }.disabled(!model.opened || model.closing)
          Text(model.storageLabel).font(.caption).foregroundStyle(.secondary).help(
            model.storageHelp)
          if !model.storage["error"].text.isEmpty {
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
      isPresented: Binding(get: { deleteTask != .null }, set: { if !$0 { deleteTask = .null } }),
      titleVisibility: .visible
    ) {
      Button("휴지통으로 이동", role: .destructive) {
        model.trashTask(deleteTask["id"].int)
        deleteTask = .null
      }
      Button("취소", role: .cancel) { deleteTask = .null }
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
          ForEach(model.trash["tasks"].items, id: \.trashID) { row in
            HStack {
              VStack(alignment: .leading) {
                Text(row["task"]["request"].text).lineLimit(3)
                Text(
                  "복구 기한: "
                    + Date(timeIntervalSince1970: Double(row["expires_ms"].int) / 1000).formatted()
                ).font(.caption)
              }
              Spacer()
              Button("복구") { model.restoreTask(row["task"]["id"].int) }
                .disabled(
                  model.busy || model.closing || row["purging"].flag
                    || Double(row["expires_ms"].int) <= Date().timeIntervalSince1970 * 1000)
            }
          }
        }
      }
      if model.trash["tasks"].items.isEmpty { Text("휴지통이 비어 있습니다.") }
      HStack {
        Button("새로 고침") { model.refreshTrash() }
        if model.trash["tasks"].items.count == 50, let last = model.trash["tasks"].items.last {
          Button("이전 작업") { model.refreshTrash(before: last["task"]["id"].int) }
        }
        Spacer()
        Button("닫기") { showing = false }.keyboardShortcut(.cancelAction)
      }
    }.padding().frame(width: 650, height: 460)
  }
}
extension JSON { fileprivate var trashID: Int64 { self["task"]["id"].int } }

private func stateName(_ value: String) -> String {
  [
    "Ready": "준비", "Running": "실행 중", "Stopping": "정리 중", "Waiting": "대기",
    "Blocked": "확인 필요", "Interrupted": "중단", "Completed": "완료",
  ][value] ?? value
}
extension JSON { fileprivate var selfID: Int64 { self["id"].int } }

private struct TaskView: View {
  @ObservedObject var model: AppModel
  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      if let id = model.selected {
        HStack {
          Text("작업 #\(id)").font(.title2.bold())
          Spacer()
          Button("변경 보기") { model.diff() }.disabled(!model.canAct || model.control["running"].flag)
          Button("새로 연결") { model.openTask(id) }.disabled(model.busy || model.closing)
        }
        Text(
          model.control["status"].text.isEmpty
            ? (model.control["running"].flag ? "실행 중" : "명시적으로 실행하거나 메시지를 보내세요")
            : model.control["status"].text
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
                if entry.reference != .null {
                  Button("실행 근거 보기") { model.inspect(entry.reference) }.disabled(!model.canAct)
                }
              }.padding(10).background(Color(nsColor: .controlBackgroundColor)).cornerRadius(6)
            }
          }
        }
        if model.control["pending"] != .null { ApprovalView(model: model) }
        if !model.control["question"].text.isEmpty {
          Text(model.control["question"].text).font(.headline).textSelection(.enabled)
        }
        HStack {
          Button("실행") { model.action("run") }.disabled(
            !model.canAct || !model.control["can_run"].flag)
          Button("취소") { model.action("cancel") }.disabled(
            !model.canAct || !model.control["can_cancel"].flag)
          if model.control["recovery"] != .null {
            Button("중단된 실행 확인") { model.action("recover") }.disabled(
              !model.canAct || model.control["running"].flag)
          }
          Spacer()
          if model.control["pending_messages"].int > 0 {
            Text("대기 메시지 \(model.control["pending_messages"].int)개").font(.caption)
          }
        }
        TextEditor(text: $model.draft).frame(minHeight: 70, maxHeight: 100).border(
          Color.secondary.opacity(0.3)
        )
        .accessibilityLabel("후속 메시지")
        HStack {
          Text("메시지는 다음 실행 경계에서 반영됩니다. 즉시 멈추려면 취소하세요.").font(.caption).foregroundStyle(.secondary)
          Spacer()
          Button(model.control["question"] == .null ? "메시지 보내기" : "답변 보내기") { model.sendMessage() }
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
  var cleanup: Bool { model.control["pending"]["kind"].text.contains("cleanup") }
  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      Text(cleanup ? "실행 종료 확인" : "실행 승인 요청").font(.headline)
      if cleanup {
        Text("이 실행의 제공사 작업과 분리·원격 쓰기가 모두 끝났음을 확인한 경우에만 종료를 확인하세요.").font(.caption)
      }
      ScrollView {
        Text(model.control["pending"]["detail"].pretty).font(.system(.caption, design: .monospaced))
          .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
      }
      .frame(maxHeight: 170)
      HStack {
        Button(cleanup ? "종료 미확인" : "거부") { model.action("respond", accept: false) }
        Button(cleanup ? "모두 종료됨 확인" : "이 요청 허용") { model.action("respond", accept: true) }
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
        ForEach(model.teams, id: \.teamID) { team in
          Text(team["config"]["name"].text).tag(team.teamID)
        }
      }
      Picker("작업 위치", selection: $model.workspaceMode) {
        Text("직접 선택하세요").tag("")
        Text("현재 폴더").tag("current")
        Text("새 Git worktree").tag("git_worktree")
      }
      if model.workspaceMode == "git_worktree" {
        TextField("Git 기준 브랜치 또는 커밋", text: $model.base)
        Text("선택한 커밋에서 새 작업 공간을 만듭니다. 원본의 미커밋 변경은 포함하지 않습니다.").font(.caption)
      } else if model.workspaceMode == "current" {
        Text("현재 폴더와 기존 미커밋 변경을 함께 사용합니다.").font(.caption)
      }
      Text("작업 요청").font(.headline)
      TextEditor(text: $model.newRequest).frame(height: 150).border(Color.secondary.opacity(0.3))
        .accessibilityLabel("새 작업 요청")
      Text("팀의 모델과 effort는 연결 및 팀 설정에서 먼저 선택하세요. 작업 생성은 모델을 실행하지 않습니다.").font(.caption)
        .foregroundStyle(.secondary)
      if let error = model.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
      HStack {
        Button("닫기") { showing = false }.keyboardShortcut(.cancelAction)
        Spacer()
        if model.busy { ProgressView().controlSize(.small) }
        Button("작업 만들기") { model.createTask { showing = false } }
          .disabled(
            model.busy || model.project.isEmpty || model.workspaceMode.isEmpty
              || model.newRequest.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
    }.padding(24).frame(width: 600)
  }
}
extension JSON { fileprivate var teamID: Int64 { self["reference"]["id"].int } }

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
  var team: JSON { model.teams.first { $0.teamID == teamID } ?? .null }
  var chosen: JSON {
    model.catalog.indices.contains(modelIndex) ? model.catalog[modelIndex] : .null
  }
  var currentEffort: String {
    let value = team["config"]["preferences"]["effort"]["value"]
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
              Text(model.project.isEmpty ? "프로젝트 폴더 필요" : model.project).lineLimit(1)
              Spacer()
              Button("프로젝트 선택") { model.pickFolder() }
            }
            HStack {
              Text("각 한도 구간의 사용률 상한 (%)")
              TextField("상한", value: $percent, format: .number).frame(width: 70)
            }
            Text("동일 계정의 외부 사용과 전파 지연 때문에 정확한 절대 상한을 보장하지는 않습니다.").font(.caption).foregroundStyle(
              .secondary)
            Button("연결 확인 및 저장") {
              model.connect(provider: provider, executable: executable, percent: percent)
            }
            .disabled(
              model.busy || executable.isEmpty
                || model.project.isEmpty)
            Text(
              "저장된 연결: "
                + model.home["clients"].items.map { $0["provider"].text }.joined(separator: ", ")
            )
            .font(.caption).foregroundStyle(.secondary)
            Text("실행할 때 계정과 한도를 다시 확인합니다. 연결 변경은 실행 중인 작업이 없을 때만 가능합니다.").font(.caption)
          }.padding(8)
        }
        GroupBox("팀") {
          VStack(alignment: .leading, spacing: 10) {
            Picker("팀", selection: $teamID) {
              ForEach(model.teams, id: \.teamID) { Text($0["config"]["name"].text).tag($0.teamID) }
            }
            Text(
              "현재 기본 모델: "
                + (team["config"]["preferences"]["model"]["value"]["model"].text.isEmpty
                  ? "선택 필요" : team["config"]["preferences"]["model"]["value"]["model"].text)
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
                model.configureTeam(team, model: chosen["model"], effort: value)
              }.disabled(
                model.busy || chosen == .null
                  || (chosen["effort"]["kind"].text == "levels" && effort.isEmpty))
              Button("기본 팀으로 지정") { model.defaultTeam(teamID) }.disabled(
                model.busy || team == .null)
            }
            Text("저장한 구성은 새 작업에 적용됩니다. 기존 작업과 역할별 개별 설정은 유지됩니다. 이 값은 제품 추천이 아닌 직접 선택입니다.").font(
              .caption
            ).foregroundStyle(.secondary)
            HStack {
              TextField("복제할 팀 이름", text: $copyName)
              Button("팀 복제") { model.copyTeam(team, name: copyName) }.disabled(
                model.busy || team == .null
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
        teamID = model.home["default_team"]["id"].int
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
      model.home["clients"].items.first { $0["provider"].text == provider }?["executable"].text
      ?? ""
  }
}
