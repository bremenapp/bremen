import SwiftUI

struct CLIUpdatesView: View {
  @ObservedObject var model: AppModel
  @Binding var percent: Double
  @State private var configuring: CLIRelease?
  @State private var connectionPercent = 90.0

  var body: some View {
    GroupBox("제공사 연결") {
      VStack(alignment: .leading, spacing: 14) {
        Text("제공사를 연결하면 필요한 프로그램을 Sitta가 설치하고 관리합니다. 이미 로그인돼 있으면 해당 계정으로 연결합니다.")
          .font(.caption).foregroundStyle(.secondary)
        if model.cliUpdates?.rows.contains(where: { $0.executable == nil }) == true {
          HStack {
            Text("처음 연결할 계정의 사용률 상한 (%)")
            TextField("상한", value: $percent, format: .number).frame(width: 70)
          }
          Text("모든 한도 구간에 적용합니다. 동일 계정의 외부 사용과 전파 지연 때문에 정확한 절대 상한을 보장하지는 않습니다.")
            .font(.caption).foregroundStyle(.secondary)
        }
        if let state = model.cliUpdates {
          ForEach(state.rows) { row in
            providerRow(row, state: state)
            Divider()
          }
          HStack {
            if let status = state.busy {
              ProgressView().controlSize(.small)
              Text(status).font(.caption)
              if state.downloading {
                Button("취소") { model.cancelCLIUpdate() }.disabled(model.busy)
              }
            } else {
              Button("업데이트 확인") { model.checkCLIUpdates() }.disabled(model.busy)
            }
          }
        } else {
          ProgressView("연결 정보를 불러오는 중")
        }
      }.padding(8)
    }
    .sheet(item: $configuring) { row in
      VStack(alignment: .leading, spacing: 14) {
        Text("\(row.name) 계정·모델 다시 설정").font(.headline)
        Text("현재 로그인된 계정과 사용할 수 있는 모델을 다시 불러옵니다. 이 제공사의 모든 사용률 상한은 아래 값으로 다시 설정합니다. 추가 과금 허용 여부는 유지합니다.")
        HStack {
          Text("사용률 상한 (%)")
          TextField("상한", value: $connectionPercent, format: .number).frame(width: 70)
        }
        HStack {
          Spacer()
          Button("취소") { configuring = nil }
          Button("연결 확인 및 저장") {
            model.configureCLIConnection(row, percent: connectionPercent)
            configuring = nil
          }.disabled(model.busy || model.cliUpdates?.active_work == true
            || model.cliUpdates?.rows.first(where: { $0.provider == row.provider })?.prepared != nil
            || !connectionPercent.isFinite || connectionPercent <= 0 || connectionPercent > 100)
        }
      }.padding(24).frame(width: 430)
    }
  }

  @ViewBuilder
  private func providerRow(_ row: CLIRelease, state: CLIUpdateSnapshot) -> some View {
    let connectionError = model.cliConnectionErrors[row.provider]
    let failure = connectionError ?? row.install_error
    let waiting = row.prepared?.auto_apply == true && row.prepared?.source != nil
    VStack(alignment: .leading, spacing: 8) {
      HStack {
        VStack(alignment: .leading, spacing: 4) {
          Text(row.name).font(.headline)
          Text(status(row, waiting: waiting, active: state.active_work, failure: failure))
            .font(.caption).foregroundStyle(.secondary)
        }
        Spacer()
        if row.prepared != nil {
          if !waiting {
            Button(row.executable == nil ? "연결 확인" : "다시 적용") { model.connectCLI(row, percent: percent) }
              .disabled(model.busy || state.active_work || state.downloading)
          }
          Button("취소") { model.discardCLIUpdate(row.provider) }
            .disabled(model.busy || state.downloading)
        } else if row.executable == nil || !row.managed || row.offersUpdate {
          Button(row.actionTitle) { model.connectCLI(row, percent: percent) }
            .disabled(model.busy || state.downloading || (row.executable == nil && (!percent.isFinite || percent <= 0 || percent > 100)))
        }
      }
      if failure != nil {
        Text(connectionError != nil
          ? "연결을 확인하지 못했습니다. 로그인이 필요하면 아래에서 로그인한 뒤 다시 확인하세요."
          : (row.executable == nil
            ? "설치를 완료하지 못했습니다. 다시 연결을 눌러 시도하세요."
            : "업데이트를 적용하지 못했습니다. 기존 연결을 유지하고 있습니다."))
          .font(.caption)
        if row.prepared != nil || row.managed {
          Button("로그인 열기") { model.openCLILogin(row.provider) }
            .disabled(model.busy || state.active_work)
        }
        if row.executable != nil && row.prepared == nil {
          Button("연결 다시 확인") { model.verifyCLIConnection(row.provider) }
            .disabled(model.busy || state.active_work)
        }
      }
      if model.cliLoginOpened.contains(row.provider) {
        Text("열린 Terminal 창에서 제공사 로그인을 완료하세요. 창을 닫고 돌아와 연결을 다시 확인하면 됩니다.")
          .font(.caption)
      }
      DisclosureGroup("상세 정보") {
        VStack(alignment: .leading, spacing: 6) {
          Text("사용 중: \(row.installed ?? (row.executable == nil ? "연결 안 됨" : "확인 필요")) · Sitta 권장: \(row.recommended)")
          if let latest = row.latest {
            Text("최신 출시: \(latest)")
            if !row.latest_supported { Text("이 출시는 아직 Sitta에서 지원하지 않습니다. 지원이 확인된 업데이트를 안내합니다.") }
          }
          if row.executable != nil && !row.managed {
            Text("기존에 설치된 프로그램으로 연결돼 있습니다. ‘Sitta에서 관리’를 선택하면 이후 설치와 버전 관리를 Sitta가 맡습니다.")
          }
          if let at = row.checked_ms {
            Text("출시 확인: \(Date(timeIntervalSince1970: Double(at) / 1000).formatted(date: .abbreviated, time: .shortened))")
          }
          if let error = row.check_error { Text("출시 정보를 확인하지 못했습니다: \(error)") }
          if let error = row.installed_error { Text(error).foregroundStyle(.red) }
          if let failure { Text(failure).foregroundStyle(.red) }
          Link("출시 내역", destination: row.release_url)
          if row.executable != nil && row.prepared == nil && connectionError == nil {
            HStack {
              Button("연결 다시 확인") { model.verifyCLIConnection(row.provider) }
              if row.managed { Button("로그인 열기") { model.openCLILogin(row.provider) } }
            }.disabled(model.busy || state.active_work)
            Text("로그인이 만료되면 같은 계정으로 다시 로그인하세요. 사용률·과금 설정은 유지합니다.")
          }
          if row.executable != nil && row.prepared == nil {
            Button("계정·모델 다시 설정") { configuring = row }
              .disabled(model.busy || state.active_work)
          }
          if row.can_rollback {
            Button("이전 버전으로 돌아가기") { model.rollbackCLIUpdate(row.provider) }
              .disabled(state.active_work || state.busy != nil || model.busy)
          }
        }.font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
      }.font(.caption)
    }
  }

  private func status(_ row: CLIRelease, waiting: Bool, active: Bool, failure: String?) -> String {
    if failure != nil { return "확인이 필요합니다" }
    if waiting { return active ? "현재 작업이 끝나면 업데이트합니다" : "업데이트를 적용하고 있습니다" }
    if row.prepared != nil { return "연결 준비가 끝났습니다" }
    if row.needsAttention { return "연결을 복구하면 다시 사용할 수 있습니다" }
    if row.update_available { return "업데이트가 준비됐어요" }
    if row.executable == nil { return "연결하면 사용할 수 있습니다" }
    return "연결됨"
  }
}
