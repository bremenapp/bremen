import AppKit
import SwiftUI

// The settings window from the canvas (board 16): a macOS window with two tabs,
// connections and usage limits. Crew settings live on the crew screen.
enum SettingsTab: Hashable { case connections, limits }

@MainActor
final class SettingsWindowController: NSObject, NSWindowDelegate {
  static let shared = SettingsWindowController()
  private var window: NSWindow?
  private let selection = SettingsSelection()

  func show(_ model: AppModel, tab: SettingsTab = .connections) {
    selection.tab = tab
    model.checkCLIUpdates(force: false)
    if let window {
      window.makeKeyAndOrderFront(nil)
      return
    }
    let window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: 600, height: 560),
      styleMask: [.titled, .closable, .miniaturizable], backing: .buffered, defer: false)
    window.title = "설정"
    window.isReleasedWhenClosed = false
    window.delegate = self
    window.contentView = NSHostingView(rootView: SettingsView(model: model, selection: selection))
    window.center()
    window.makeKeyAndOrderFront(nil)
    self.window = window
  }
  func windowWillClose(_ notification: Notification) { window = nil }
}

@MainActor
final class SettingsSelection: ObservableObject {
  @Published var tab: SettingsTab = .connections
}

// CLI rows use the adapter IDs; usage, plans and limits use model provider IDs.
enum ProviderID {
  static func usage(_ cli: String) -> String {
    switch cli {
    case "codex": "openai"
    case "claude": "anthropic"
    case "gemini": "google"
    default: cli
    }
  }
}

private struct SettingsView: View {
  @ObservedObject var model: AppModel
  @ObservedObject var selection: SettingsSelection

  var body: some View {
    VStack(spacing: 0) {
      HStack(spacing: 4) {
        tab(.connections, "연결", "powerplug")
        tab(.limits, "사용 한도", "gauge.with.dots.needle.33percent")
      }
      .padding(.vertical, 8)
      Rectangle().fill(Palette.rule).frame(height: 1)
      ScrollView {
        Group {
          switch selection.tab {
          case .connections: ConnectionsTab(model: model)
          case .limits: LimitsTab(model: model)
          }
        }
        .padding(EdgeInsets(top: 14, leading: 20, bottom: 18, trailing: 20))
      }
    }
    .frame(width: 600, height: 560)
    .background(Palette.sheet)
  }

  private func tab(_ value: SettingsTab, _ title: String, _ symbol: String) -> some View {
    let on = selection.tab == value
    return Button {
      selection.tab = value
    } label: {
      VStack(spacing: 3) {
        Image(systemName: symbol).font(.system(size: 14, weight: .medium))
        Text(title).font(Typeface.text(11.5, on ? .semibold : .regular))
      }
      .foregroundStyle(on ? Palette.black : Palette.fog)
      .frame(width: 78, height: 46)
      .background(RoundedRectangle(cornerRadius: 8).fill(on ? Palette.soft : .clear))
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile)
    .accessibilityAddTraits(on ? .isSelected : [])
  }
}

// MARK: - Connections

private struct ConnectionsTab: View {
  @ObservedObject var model: AppModel
  @State private var firstLimit = 90.0
  @State private var configuring: CLIRelease?
  @State private var configurePercent = 90.0

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      if let state = model.cliUpdates {
        ForEach(state.rows) { row in
          ProviderConnection(
            model: model, row: row, state: state, firstLimit: $firstLimit,
            first: row.id == state.rows.first?.id, configure: { configuring = row })
        }
        footer(state)
      } else {
        HStack(spacing: 8) {
          ProgressView().controlSize(.small)
          Text("연결 정보를 불러오는 중").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
        }.padding(.vertical, 20)
      }
    }
    .sheet(item: $configuring) { row in configureSheet(row) }
  }

  private func footer(_ state: CLIUpdateSnapshot) -> some View {
    VStack(alignment: .leading, spacing: 10) {
      Rectangle().fill(Palette.rule).frame(height: 1)
      HStack(alignment: .top, spacing: 12) {
        Text("모델, effort, speed, 과금, 권한 요청은 Sitta가 정해요. 각 CLI에 설정한 스킬, 플러그인, MCP, hook은 아직 불러오지 않아요. 연결 확인과 새 버전 확인은 모델을 호출하지 않아요.")
          .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
          .fixedSize(horizontal: false, vertical: true)
        Spacer(minLength: 8)
        if let status = state.busy {
          HStack(spacing: 6) {
            ProgressView().controlSize(.small)
            Text(status).font(Typeface.text(11.5)).foregroundStyle(Palette.ink)
            if state.downloading {
              SmallButton(title: "취소") { model.cancelCLIUpdate() }.disabled(model.busy)
            }
          }
        } else {
          SmallButton(title: "업데이트 확인") { model.checkCLIUpdates() }.disabled(model.busy)
        }
      }
      if let error = model.error {
        Text(error).font(Typeface.text(11.5)).foregroundStyle(Palette.red).textSelection(.enabled)
      }
    }
    .padding(.top, 2)
  }

  private func configureSheet(_ row: CLIRelease) -> some View {
    VStack(alignment: .leading, spacing: 12) {
      Text("\(row.name) 계정과 모델 다시 불러오기").font(Typeface.text(14, .bold))
        .foregroundStyle(Palette.black)
      Text("지금 로그인된 계정과 쓸 수 있는 모델을 다시 불러와요. 이 제공사의 모든 사용률 상한을 아래 값으로 다시 정하고, 추가 크레딧 허용은 그대로 둬요.")
        .font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        .fixedSize(horizontal: false, vertical: true)
      PercentField(label: "사용률 상한", value: $configurePercent)
      HStack {
        Spacer()
        SmallButton(title: "취소") { configuring = nil }
        SmallButton(title: "다시 불러오기", primary: true) {
          model.configureCLIConnection(row, percent: configurePercent)
          configuring = nil
        }
        .disabled(model.busy || model.cliUpdates?.active_work == true
          || model.cliUpdates?.rows.first(where: { $0.provider == row.provider })?.prepared != nil
          || !(1...100).contains(configurePercent))
      }
    }
    .padding(22).frame(width: 420)
  }
}

struct ProviderConnection: View {
  @ObservedObject var model: AppModel
  let row: CLIRelease
  let state: CLIUpdateSnapshot
  @Binding var firstLimit: Double
  var first = false
  let configure: () -> Void
  @State private var details = false

  private var connectionError: String? { model.cliConnectionErrors[row.provider] }
  private var failure: String? { connectionError ?? row.install_error }
  private var waiting: Bool { row.prepared?.auto_apply == true && row.prepared?.source != nil }
  private var usageID: String { ProviderID.usage(row.provider) }

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      if !first { Rectangle().fill(Palette.rule).frame(height: 1).padding(.bottom, 4) }
      HStack(spacing: 10) {
        Circle().fill(Palette.provider(row.provider)).frame(width: 8, height: 8)
        Text(row.name).font(Typeface.text(12.5, .bold)).foregroundStyle(Palette.black)
        Spacer()
        status
      }
      Text(description).font(Typeface.text(12)).foregroundStyle(Palette.ink)
        .fixedSize(horizontal: false, vertical: true).padding(.leading, 18)
        .textSelection(.enabled)
      cliBar.padding(.leading, 18)
      notes.padding(.leading, 18)
    }
    .padding(.bottom, 12)
  }

  @ViewBuilder private var status: some View {
    if failure != nil {
      Label("확인 필요", systemImage: "exclamationmark.triangle")
        .font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
    } else if waiting {
      Text(state.active_work ? "작업이 끝나면 업데이트" : "업데이트 적용 중")
        .font(Typeface.text(12)).foregroundStyle(Palette.ink)
    } else if row.prepared != nil {
      Text("연결 준비됨").font(Typeface.text(12)).foregroundStyle(Palette.ink)
    } else if row.needsAttention {
      Label("복구 필요", systemImage: "exclamationmark.triangle")
        .font(Typeface.text(12, .semibold)).foregroundStyle(Palette.black)
    } else if row.executable == nil {
      Text("연결 안 됨").font(Typeface.text(12)).foregroundStyle(Palette.fog)
    } else {
      Label("연결됨", systemImage: "checkmark").font(Typeface.text(12)).foregroundStyle(Palette.ink)
    }
  }

  private var description: String {
    if let connectionError, !connectionError.isEmpty {
      return "연결을 확인하지 못했어요. 로그인이 필요하면 로그인을 마친 뒤 다시 확인하세요."
    }
    if row.install_error != nil {
      return row.executable == nil
        ? "설치를 마치지 못했어요. 연결을 눌러 다시 시도하세요."
        : "업데이트를 적용하지 못했어요. 기존 연결을 그대로 쓰고 있어요."
    }
    if row.executable == nil {
      return "연결하면 Sitta가 지원 버전을 전용 폴더에 설치하고 로그인을 확인해요. 터미널에서 쓰는 CLI는 그대로 둬요."
    }
    if !row.managed {
      return "터미널에 설치된 CLI로 연결돼 있어요. Sitta에서 관리하면 이후 설치와 버전을 Sitta가 맡아요."
    }
    let models = (model.home?.catalog ?? []).filter { $0["model"]["provider"].text == usageID }.count
    let plan = model.activeUsage.first { $0.provider == usageID }?.plan
    return [plan, models > 0 ? "모델 \(models)개" : nil].compactMap { $0 }.joined(separator: ", ")
  }

  @ViewBuilder private var cliBar: some View {
    HStack(spacing: 8) {
      if row.executable == nil && row.prepared == nil {
        PercentField(label: "처음 사용률 상한", value: $firstLimit)
        Spacer(minLength: 8)
        SmallButton(title: row.actionTitle, primary: true) { model.connectCLI(row, percent: firstLimit) }
          .disabled(model.busy || state.downloading || !(1...100).contains(firstLimit))
      } else {
        Text(row.managed ? "Sitta가 설치한 CLI" : "터미널의 CLI").font(Typeface.text(11.5))
          .foregroundStyle(Palette.fog)
        if let installed = row.installed {
          Text(installed).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink)
        }
        Spacer(minLength: 8)
        if let prepared = row.prepared {
          Text("\(prepared.version) 준비됨").font(Typeface.text(11.5)).foregroundStyle(Palette.ink)
          if !waiting {
            SmallButton(title: row.executable == nil ? "연결 확인" : "다시 적용", primary: true) {
              model.connectCLI(row, percent: firstLimit)
            }.disabled(model.busy || state.active_work || state.downloading)
          }
          SmallButton(title: "취소") { model.discardCLIUpdate(row.provider) }
            .disabled(model.busy || state.downloading)
        } else if row.offersUpdate || !row.managed {
          if row.update_available {
            Text("\(row.recommended) 있음").font(Typeface.text(11.5)).foregroundStyle(Palette.ink)
          }
          SmallButton(title: row.actionTitle, primary: true) { model.connectCLI(row, percent: firstLimit) }
            .disabled(model.busy || state.downloading)
        } else if failure != nil && row.managed {
          SmallButton(title: "로그인", primary: true) { model.openCLILogin(row.provider) }
            .disabled(model.busy || state.active_work)
        }
      }
    }
    .padding(.leading, 10).padding(.trailing, 6).frame(height: 32)
    .background(
      RoundedRectangle(cornerRadius: 7).fill(
        row.executable == nil && row.prepared == nil ? Color.clear : Palette.paper))
  }

  @ViewBuilder private var notes: some View {
    VStack(alignment: .leading, spacing: 5) {
      if let latest = row.latest, !row.latest_supported {
        Text("\(latest)도 나왔지만 아직 Sitta가 확인하지 않은 버전이에요.")
          .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      }
      if model.cliLoginOpened.contains(row.provider) {
        Text("열린 Terminal 창에서 로그인을 마치고 돌아와 연결을 다시 확인하세요.")
          .font(Typeface.text(11.5)).foregroundStyle(Palette.ink)
      }
      HStack(spacing: 12) {
        if failure != nil {
          if row.prepared != nil || row.managed {
            LinkButton(title: "로그인 열기") { model.openCLILogin(row.provider) }
              .disabled(model.busy || state.active_work)
          }
          if row.executable != nil && row.prepared == nil {
            LinkButton(title: "연결 다시 확인") { model.verifyCLIConnection(row.provider) }
              .disabled(model.busy || state.active_work)
          }
        }
        if row.can_rollback {
          LinkButton(title: "이전 연결로 되돌리기") { model.rollbackCLIUpdate(row.provider) }
            .disabled(state.active_work || state.busy != nil || model.busy)
        }
        if row.executable != nil {
          LinkButton(title: details ? "자세히 닫기" : "자세히", muted: true) {
            withAnimation(Motion.ease) { details.toggle() }
          }
        }
      }
      if details { detailList }
    }
  }

  private var detailList: some View {
    VStack(alignment: .leading, spacing: 4) {
      line("쓰는 버전", row.installed ?? "확인 필요")
      line("Sitta 권장", row.recommended)
      if let latest = row.latest { line("최신 출시", latest + (row.latest_supported ? "" : ", 아직 지원 전")) }
      if let at = row.checked_ms {
        line("출시 확인", Stamp.time(Int64(at)))
      }
      if let error = row.check_error { problem("출시 정보를 확인하지 못했어요: \(error)") }
      if let error = row.installed_error { problem(error) }
      if let failure { problem(failure) }
      HStack(spacing: 12) {
        Link("출시 내역", destination: row.release_url).font(Typeface.text(11.5))
          .foregroundStyle(Palette.black)
        if row.prepared == nil && connectionError == nil {
          LinkButton(title: "연결 다시 확인") { model.verifyCLIConnection(row.provider) }
            .disabled(model.busy || state.active_work)
          if row.managed {
            LinkButton(title: "다시 로그인") { model.openCLILogin(row.provider) }
              .disabled(model.busy || state.active_work)
          }
        }
        if row.prepared == nil {
          LinkButton(title: "계정과 모델 다시 불러오기", action: configure)
            .disabled(model.busy || state.active_work)
        }
      }.padding(.top, 2)
    }
    .padding(10)
    .background(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.rule))
    .textSelection(.enabled)
  }

  private func line(_ label: String, _ value: String) -> some View {
    HStack(spacing: 8) {
      Text(label).font(Typeface.text(11.5)).foregroundStyle(Palette.fog).frame(width: 64, alignment: .leading)
      Text(value).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink)
    }
  }
  private func problem(_ text: String) -> some View {
    Text(text).font(Typeface.text(11.5)).foregroundStyle(Palette.red)
      .fixedSize(horizontal: false, vertical: true)
  }
}

// MARK: - Limits

private struct LimitsTab: View {
  @ObservedObject var model: AppModel

  private var providers: [String] {
    var order: [String] = []
    for usage in model.activeUsage where !order.contains(usage.provider) { order.append(usage.provider) }
    for entry in model.home?.policy.windows ?? [] where !order.contains(entry.provider) {
      order.append(entry.provider)
    }
    return order
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      if providers.isEmpty {
        Text("연결한 계정이 알려 준 한도 구간이 없어요.").font(Typeface.text(12.5))
          .foregroundStyle(Palette.fog).padding(.vertical, 20)
      }
      ForEach(providers, id: \.self) { provider in
        ProviderLimits(model: model, provider: provider, first: provider == providers.first)
        if provider == "anthropic" { CreditsRow(model: model) }
      }
      VStack(alignment: .leading, spacing: 3) {
        Rectangle().fill(Palette.rule).frame(height: 1).padding(.bottom, 9)
        Text("끌거나 숫자를 입력하면 바로 저장돼요. 트랙 아래 표시는 지금 사용률이에요.")
        Text("어느 구간이든 상한에 닿으면 새로 시작하기 전에 물어요. 실행 중인 작업은 다음 호출부터 새 상한을 따라요.")
        Text("API 요금은 쓰지 않아요. 추가 크레딧은 위에서 허용했을 때만 써요.").foregroundStyle(Palette.ink)
        if let error = model.error {
          Text(error).foregroundStyle(Palette.red).textSelection(.enabled).padding(.top, 4)
        }
      }
      .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
    }
  }
}

struct ProviderLimits: View {
  @ObservedObject var model: AppModel
  let provider: String
  var first = false

  private var usage: ProviderUsage? { model.activeUsage.first { $0.provider == provider } }
  private var windows: [PolicyReply.Window] {
    (model.home?.policy.windows ?? []).filter { $0.provider == provider }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      if !first { Rectangle().fill(Palette.rule).frame(height: 1) }
      HStack(alignment: .top, spacing: 12) {
        VStack(alignment: .leading, spacing: 3) {
          HStack(spacing: 7) {
            Circle().fill(Palette.provider(provider)).frame(width: 8, height: 8)
            Text(ProviderName.text(provider)).font(Typeface.text(12.5, .bold))
              .foregroundStyle(Palette.black)
            if let plan = usage?.plan {
              Text(plan).font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.ink)
                .padding(.horizontal, 5).padding(.vertical, 1)
                .background(RoundedRectangle(cornerRadius: 4).fill(Palette.soft))
            }
          }
          if let seen = usage?.observedMS {
            Text("\(Stamp.time(seen))에 확인").font(Typeface.text(11)).foregroundStyle(Palette.faint)
              .padding(.leading, 15)
          }
        }
        .frame(width: 150, alignment: .leading)
        VStack(alignment: .leading, spacing: 10) {
          if windows.isEmpty {
            Text("이 계정은 한도 구간을 알려 주지 않았어요.").font(Typeface.text(11.5))
              .foregroundStyle(Palette.fog)
          }
          ForEach(windows, id: \.window) { entry in
            LimitSlider(
              model: model, provider: provider, window: entry.window, saved: entry.percent, durationMinutes: entry.duration_minutes,
              usage: usage?.windows.first { $0.window == entry.window })
          }
        }
      }
      .padding(.vertical, 12)
    }
  }
}

private struct LimitSlider: View {
  @ObservedObject var model: AppModel
  let provider: String
  let window: String
  let saved: Double
  let durationMinutes: Int64?
  let usage: ProviderUsage.Window?
  @State private var value: Double?

  private var shown: Double { value ?? saved }

  var body: some View {
    HStack(spacing: 10) {
      // A window without a known duration keeps its ID on one line.
      Text(UsageWindowLabel.text(minutes: durationMinutes, fallback: window)).font(Typeface.text(11.5))
        .foregroundStyle(Palette.fog).lineLimit(1).fixedSize().frame(minWidth: 26, alignment: .leading)
      VStack(spacing: 2) {
        Slider(
          value: Binding(get: { shown }, set: { value = $0.rounded() }), in: 1...100,
          onEditingChanged: { editing in if !editing { save() } }
        )
        .tint(Palette.black)
        .accessibilityLabel("\(ProviderName.text(provider)) \(UsageWindowLabel.text(minutes: durationMinutes, fallback: window)) 사용률 상한")
        GeometryReader { geo in
          if let used = usage?.used_percent {
            Image(systemName: "triangle.fill").font(.system(size: 6)).foregroundStyle(Palette.fog)
              .position(x: geo.size.width * min(max(used, 0), 100) / 100, y: 3)
              .help("지금 \(Int(used.rounded()))%")
          }
        }.frame(height: 6)
      }
      HStack(spacing: 2) {
        TextField("", value: Binding(get: { shown }, set: { value = min(max($0.rounded(), 1), 100) }),
          format: .number)
          .textFieldStyle(.plain).multilineTextAlignment(.trailing)
          .font(Typeface.mono(12)).frame(width: 34)
          .onSubmit(save)
        Text("%").font(Typeface.mono(11)).foregroundStyle(Palette.fog)
      }
      .padding(.horizontal, 8).frame(height: 28)
      .background(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
    }
    .onChange(of: saved) { _, _ in value = nil }
  }

  private func save() {
    guard let value, value != saved else { return }
    model.setLimits([(provider: provider, limits: [window: value])])
  }
}

private struct CreditsRow: View {
  @ObservedObject var model: AppModel
  var body: some View {
    HStack(alignment: .top, spacing: 10) {
      Toggle(
        "", isOn: Binding(
          get: { model.home?.policy.allow_claude_credits == true },
          set: { model.setClaudeCredits($0) })
      )
      .toggleStyle(.switch).controlSize(.mini).labelsHidden().disabled(model.busy)
      .accessibilityLabel("Claude 추가 크레딧 사용 허용")
      VStack(alignment: .leading, spacing: 2) {
        Text("Claude 추가 크레딧 사용 허용").font(Typeface.text(12, .semibold))
          .foregroundStyle(Palette.black)
        Text("켜면 Fast를 고를 수 있어요. Fast는 구독 밖 usage credits를 쓰고, 상한은 Anthropic 계정 설정을 따라요. 비용은 추정으로 보여 줘요.")
          .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
          .fixedSize(horizontal: false, vertical: true)
      }
    }
    .padding(.leading, 14).padding(.bottom, 12)
  }
}

// MARK: - Controls

private struct SmallButton: View {
  let title: String
  var primary = false
  let action: () -> Void
  @Environment(\.isEnabled) private var enabled
  var body: some View {
    Button(action: action) {
      Text(title).font(Typeface.text(11.5, .semibold))
        .foregroundStyle(primary ? Palette.sheet : Palette.black)
        .padding(.horizontal, 9).frame(height: 22)
        .background(
          RoundedRectangle(cornerRadius: 5).fill(primary ? Palette.black : Palette.sheet)
        )
        .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(primary ? Palette.black : Palette.rule))
        .opacity(enabled ? 1 : 0.4)
    }
    .buttonStyle(.tactile)
  }
}

private struct LinkButton: View {
  let title: String
  var muted = false
  let action: () -> Void
  @Environment(\.isEnabled) private var enabled
  var body: some View {
    Button(action: action) {
      Text(title).font(Typeface.text(11.5)).underline(!muted)
        .foregroundStyle(muted ? Palette.fog : Palette.black).opacity(enabled ? 1 : 0.4)
    }
    .buttonStyle(.tactile)
  }
}

private struct PercentField: View {
  let label: String
  @Binding var value: Double
  var body: some View {
    HStack(spacing: 6) {
      Text(label).font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      HStack(spacing: 2) {
        TextField("", value: $value, format: .number).textFieldStyle(.plain)
          .multilineTextAlignment(.trailing).font(Typeface.mono(12)).frame(width: 30)
        Text("%").font(Typeface.mono(11)).foregroundStyle(Palette.fog)
      }
      .padding(.horizontal, 7).frame(height: 24)
      .background(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
    }
    .accessibilityElement(children: .combine)
  }
}
