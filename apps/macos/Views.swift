import AppKit
import SwiftUI

struct WorkspaceView: View {
  @ObservedObject var model: AppModel
  @State private var newTask = false
  @State private var crewOpen = false
  @State private var showingTrash = false
  @State private var deleteTask: TaskRow?
  // The changes pane opens by itself once a task has changed files; a user's
  // own toggle for a task wins.
  @State private var paneChoice: [Int64: Bool] = [:]

  var body: some View {
    HStack(spacing: 0) {
      Sidebar(
        model: model, crewOpen: crewOpen && !newTask,
        newTask: {
          newTask = true
          crewOpen = false
        },
        openCrew: {
          crewOpen = true
          newTask = false
        },
        openTrash: {
          model.refreshTrash()
          showingTrash = true
        }, openLimits: { SettingsWindowController.shared.show(model, tab: .limits) },
        opened: {
          newTask = false
          crewOpen = false
        })
      if crewOpen && !newTask {
        CrewScreen(model: model)
      } else if newTask || model.selected == nil {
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
                crewOpen = true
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
    .safeAreaInset(edge: .bottom, spacing: 0) {
      if model.home?.clients.isEmpty == true {
        HStack {
          Text("제공사를 연결하면 작업을 시작할 수 있어요.").font(.caption)
          Spacer()
          Button("제공사 연결") { SettingsWindowController.shared.show(model) }
        }.padding(10).background(Palette.sheet)
      } else if model.cliUpdates?.rows.contains(where: { $0.offersUpdate }) == true {
        HStack {
          Text(model.cliUpdates?.rows.contains(where: \.needsAttention) == true
            ? "제공사 연결을 복구해야 합니다."
            : "제공사 업데이트가 준비됐어요.").font(.caption)
          Spacer()
          Button("업데이트 보기") { SettingsWindowController.shared.show(model) }
        }.padding(10).background(Palette.sheet)
      }
    }
    .background(Palette.sheet)
    .ignoresSafeArea(.container, edges: .top)
    .onChange(of: model.selected) { _, value in
      if value != nil {
        newTask = false
        crewOpen = false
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
      Text("실행 중인 작업은 멈춰요. 기록과 Sitta가 만든 작업 폴더는 30일 동안 복구할 수 있고, 원래 프로젝트 폴더는 그대로예요.")
    }
    .sheet(isPresented: $showingTrash) { TrashView(model: model, showing: $showingTrash) }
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


