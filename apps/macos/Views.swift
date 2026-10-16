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
  // First run is shown while no provider was connected and the user has not
  // started yet; existing setups skip it.
  @AppStorage("onboarded") private var onboarded = false
  @State private var onboarding = false

  var body: some View {
    Group {
      if onboarding {
        OnboardingScreen(model: model) {
          onboarded = true
          onboarding = false
        }
      } else {
        workspace
      }
    }
    .safeAreaInset(edge: .bottom, spacing: 0) { if !onboarding { banner } }
    .background(Palette.sheet)
    .ignoresSafeArea(.container, edges: .top)
    .onAppear(perform: decideOnboarding)
    .onChange(of: model.home?.clients.isEmpty) { _, _ in decideOnboarding() }
    .onChange(of: model.selected) { _, value in
      if value != nil {
        newTask = false
        crewOpen = false
        showingTrash = false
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
    .sheet(isPresented: $model.showDetail) {
      VStack(alignment: .leading) {
        Text(model.detailTitle).font(.headline)
        TextEditor(text: .constant(model.detail)).font(.system(.body, design: .monospaced))
        Button("닫기") { model.showDetail = false }.keyboardShortcut(.cancelAction)
      }.padding().frame(width: 760, height: 550)
    }
  }

  private func decideOnboarding() {
    guard !onboarded, let home = model.home else { return }
    if home.clients.isEmpty {
      onboarding = true
    } else if !onboarding {
      onboarded = true
    }
  }

  private var workspace: some View {
    HStack(spacing: 0) {
      Sidebar(
        model: model, crewOpen: crewOpen && !newTask, trashOpen: showingTrash && !newTask,
        newTask: {
          newTask = true
          crewOpen = false
          showingTrash = false
        },
        openCrew: {
          crewOpen = true
          newTask = false
          showingTrash = false
        },
        openTrash: {
          showingTrash = true
          newTask = false
          crewOpen = false
        }, openLimits: { SettingsWindowController.shared.show(model, tab: .limits) },
        opened: {
          newTask = false
          crewOpen = false
          showingTrash = false
        })
      if showingTrash && !newTask {
        TrashScreen(model: model)
      } else if crewOpen && !newTask {
        CrewScreen(model: model)
      } else if newTask || model.selected == nil {
        NewTaskScreen(model: model) { newTask = false }
      } else if let id = model.selected {
        VStack(spacing: 0) {
          TaskHeader(model: model, paneOpen: paneBinding(id), title: title(id)) {
            deleteTask = model.taskRows.first { $0.id == id }
          }
          TrunkView(items: model.trunk, inspect: model.inspect, usage: model.report).id(id)
          VStack(alignment: .leading, spacing: 10) {
            if let report = model.report, !report.tokens.isEmpty,
              !model.trunk.contains(where: \.isFinalLead)
            {
              TaskUsageView(report: report) { model.roleLabel($0).name }.id(id)
            }
            if let error = model.error { ErrorLine(text: error) { model.error = nil } }
            if let notice = model.startNotices[id] {
              ErrorLine(text: notice, tone: Palette.fog) { model.startNotices[id] = nil }
            }
            if let delivery = model.delivery {
              DeliveryBar(
                actions: delivery.actions, base: model.workspace?.base_branch, enabled: model.canAct,
                deliver: model.deliver)
            }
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
  }

  @ViewBuilder private var banner: some View {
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
  var tone = Palette.red
  let close: () -> Void
  var body: some View {
    HStack(alignment: .top, spacing: 8) {
      Image(systemName: "exclamationmark.triangle").font(.system(size: 12))
      Text(text).font(Typeface.text(12.5)).textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
      Button(action: close) { Image(systemName: "xmark").font(.system(size: 10, weight: .semibold)) }
        .buttonStyle(.plain).help("닫기")
    }
    .foregroundStyle(tone)
  }
}

// Ways to bring a finished task's result back from its own workspace. Each is a
// request the Lead carries out; the timeline shows what actually happened.
private struct DeliveryBar: View {
  let actions: DeliveryStatusReply.Actions
  let base: String?
  let enabled: Bool
  let deliver: (DeliveryIntent) -> Void
  var body: some View {
    HStack(spacing: 8) {
      Text("결과").font(Typeface.text(12, .semibold)).foregroundStyle(Palette.fog)
      if actions.resolve_conflicts {
        button("반영 문제 해결하기", .resolveConflicts, primary: true)
      }
      if actions.bring_back, let base {
        button("\(base)에 반영하기", .bringBack, primary: true)
      }
      if actions.publish_review {
        button("검토 요청 보내기", .publishReview, primary: !actions.bring_back)
      }
      Spacer(minLength: 0)
    }
    .disabled(!enabled)
  }
  private func button(_ title: String, _ intent: DeliveryIntent, primary: Bool) -> some View {
    Button(title) { deliver(intent) }
      .buttonStyle(.plain).font(Typeface.text(12, .semibold))
      .foregroundStyle(primary ? Palette.sheet : Palette.black)
      .padding(.horizontal, 10).frame(height: 28)
      .background(RoundedRectangle(cornerRadius: 7).fill(primary ? Palette.black : Palette.sheet))
      .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(primary ? Palette.black : Palette.rule))
  }
}

// Usage while a task runs, in the result card's line; the detail opens below it.
private struct TaskUsageView: View {
  let report: TaskUsageReport
  let roleName: (String) -> String
  @State private var expanded = false
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      Button {
        withAnimation(Motion.ease) { expanded.toggle() }
      } label: {
        HStack(spacing: 8) {
          Chevron(open: expanded)
          UsageTotals(report: report)
        }
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      if expanded {
        VStack(alignment: .leading, spacing: 12) {
          ForEach(report.rows) { row in UsageRow(row: row, roleName: roleName) }
          Text("호출은 배정 모델에 보낸 턴 요청 수로, 재시도와 연속 요청을 포함해요. 캐시와 추론 토큰은 입력과 출력에 들어 있는 값이고, 비용은 보고된 것만 표시해요.")
            .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
            .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.leading, 20).textSelection(.enabled)
      }
    }
    .padding(.horizontal, 12).padding(.vertical, 9)
    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Palette.rule))
  }
}

private struct UsageRow: View {
  let row: TaskUsageReport.Row
  let roleName: (String) -> String
  var body: some View {
    VStack(alignment: .leading, spacing: 3) {
      HStack(spacing: 8) {
        Circle().fill(Palette.provider(row.id.assigned.provider)).frame(width: 6, height: 6)
        Text(row.roleLabel == row.id.role ? roleName(row.id.role) : row.roleLabel)
          .font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
        Text(row.modelLabel).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink)
        if row.incomplete { CutTag(text: "미완료") }
        Spacer(minLength: 8)
        pair("호출", row.callsLabel)
        pair("입력", TaskUsageReport.count(row.input))
        pair("출력", TaskUsageReport.count(row.output))
      }
      Group {
        if let reported = row.id.reportedModel, reported != row.id.assigned.model {
          Text("배정 모델 \(row.id.assigned.model)")
        }
        Text("\(ProviderName.text(row.id.assigned.provider)) \(row.id.assigned.product), \(row.id.billing.label), effort \(row.effortLabel)")
        Text("요청한 speed \(row.id.speed?.label ?? "미보고")")
        if row.speedObservations.isEmpty { Text("실제 speed는 확인할 수 없어요") }
        ForEach(Array(row.speedObservations.enumerated()), id: \.offset) { _, observation in
          Text("적용된 speed \(observation.applied?.label ?? "확인 불가")" + (observation.reason.map { ", \($0)" } ?? ""))
          if let cost = observation.estimated_cost {
            Text("Claude usage credits, 확인된 Fast 요청 비용 \(cost.label)")
          } else if observation.billing == "claude_usage_credits" {
            Text("Claude usage credits, 비용 추정 미보고")
          }
        }
        if row.meters.isEmpty { Text("토큰과 비용 미보고") }
        ForEach(Array(row.meters.enumerated()), id: \.offset) { _, meter in
          Text("캐시 읽기 \(TaskUsageReport.count(meter.cached_input_tokens)), 캐시 생성 \(TaskUsageReport.count(meter.cache_creation_input_tokens)), 추론 \(TaskUsageReport.count(meter.reasoning_output_tokens))")
          Text("비용 \(meter.cost?.label ?? "미보고")" + (meter.is_final ? "" : ", 미완료"))
        }
      }
      .font(Typeface.text(11.5)).foregroundStyle(Palette.fog).padding(.leading, 14)
    }
  }
  private func pair(_ label: String, _ value: String) -> some View {
    HStack(spacing: 4) {
      Text(label).font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      Text(value).font(Typeface.mono(11.5)).foregroundStyle(Palette.black)
    }
  }
}


