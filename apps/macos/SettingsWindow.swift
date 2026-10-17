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

// Saved connections remain visible while the new connection controls are wired.
struct ConnectionsTab: View {
  @ObservedObject var model: AppModel
  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      ForEach(model.home?.clients ?? [], id: \.provider) { client in
        VStack(alignment: .leading, spacing: 4) {
          Text(["codex": "Codex", "claude": "Claude Code", "gemini": "Antigravity"][client.provider] ?? client.provider)
            .font(Typeface.text(12.5, .bold)).foregroundStyle(Palette.black)
          Text(client.executable).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink)
            .textSelection(.enabled)
        }
      }
      if let error = model.error {
        Text(error).font(Typeface.text(11.5)).foregroundStyle(Palette.red).textSelection(.enabled)
      }
    }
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
        CapSlider(
          value: Binding(get: { shown }, set: { value = $0 }),
          label: "\(ProviderName.text(provider)) \(UsageWindowLabel.text(minutes: durationMinutes, fallback: window)) 사용률 상한",
          commit: save)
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
      .toggleStyle(SwitchStyle()).labelsHidden().disabled(model.busy)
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
