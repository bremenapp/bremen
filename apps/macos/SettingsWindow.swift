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
    window.title = "Settings"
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
        tab(.connections, "Connections", "powerplug")
        tab(.limits, "Usage limits", "gauge.with.dots.needle.33percent")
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

// Each provider's CLI, found on this Mac and signed in with the user's own
// login. Connecting walks executable → login → models; Sitta installs nothing.
struct ConnectionsTab: View {
  @ObservedObject var model: AppModel
  private let providers = ["codex", "claude", "gemini"]

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      ForEach(providers, id: \.self) { provider in
        if provider != providers.first { Rectangle().fill(Palette.rule).frame(height: 1) }
        ConnectionRow(model: model, provider: provider)
      }
      if let error = model.error, model.home?.connection?.error == nil {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .padding(.top, 8)
      }
    }
  }
}

private struct ConnectionRow: View {
  @ObservedObject var model: AppModel
  let provider: String
  @State private var details = false

  private var saved: ClientConfiguration? { model.home?.clients.first { $0.provider == provider } }
  private var info: ProviderConnectionInfo? { model.home?.connections?.first { $0.provider == provider } }
  private var progress: CLIConnectionProgress? {
    model.home?.connection.flatMap { $0.provider == provider ? $0 : nil }
  }
  private var checking: Bool {
    guard let stage = progress?.stage else { return false }
    return stage != .connected && stage != .failed
  }
  // Another provider is being checked; one connection runs at a time.
  private var elsewhere: Bool {
    guard let other = model.home?.connection, other.provider != provider else { return false }
    return other.stage != .connected && other.stage != .failed
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 10) {
        // Filled once connected, an empty ring until then.
        if saved == nil {
          Circle().strokeBorder(Palette.provider(ProviderID.usage(provider)), lineWidth: 1.5).frame(width: 8, height: 8)
        } else {
          ProviderMark(provider: ProviderID.usage(provider), size: 8)
        }
        Text(ProviderName.text(provider)).font(Typeface.text(13.5, .medium)).foregroundStyle(Palette.black)
          .frame(width: 110, alignment: .leading)
        status.frame(maxWidth: .infinity, alignment: .leading)
        action
      }
      .frame(minHeight: 28)
      if let progress, progress.stage == .failed, let error = progress.error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true).padding(.leading, 18)
      }
      if details, saved != nil { inheritance.padding(.leading, 18) }
    }
    .padding(.vertical, 12)
    .animation(Motion.ease, value: progress?.stage)
  }

  @ViewBuilder private var status: some View {
    if let progress, checking || progress.stage == .failed {
      ConnectionSteps(progress: progress)
    } else if let saved {
      Button {
        withAnimation(Motion.ease) { details.toggle() }
      } label: {
        HStack(spacing: 6) {
          Text(saved.executable).font(Typeface.mono(11.5)).foregroundStyle(Palette.fog)
            .lineLimit(1).truncationMode(.middle)
          if let version = progress?.cli_version {
            Text(version).font(Typeface.mono(11.5)).foregroundStyle(Palette.faint)
          }
          Image(systemName: details ? "chevron.up" : "chevron.down").font(.system(size: 8, weight: .semibold))
            .foregroundStyle(Palette.faint)
        }
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain).tip("Inherited CLI settings").accessibilityLabel("\(ProviderName.text(provider)) inherited CLI settings")
    } else {
      Text("Not connected").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
    }
  }

  @ViewBuilder private var action: some View {
    if checking {
      EmptyView()
    } else if saved != nil {
      Menu {
        Button("Check again", action: connect)
        if let path = saved?.executable {
          Button("Show in Finder") {
            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
          }
        }
      } label: {
        Image(systemName: "ellipsis").font(.system(size: 12)).frame(width: 28, height: 28).contentShape(Rectangle())
      }
      .menuStyle(.button).buttonStyle(.tactile(.ghost, radius: 7)).menuIndicator(.hidden).fixedSize()
      .foregroundStyle(Palette.fog).disabled(elsewhere || model.busy)
      .accessibilityLabel("\(ProviderName.text(provider)) connection menu")
    } else {
      SoftButton(title: progress?.stage == .failed ? "Try again" : "Connect", action: connect)
        .disabled(elsewhere || model.busy)
    }
  }

  // Which CLI settings run as the user set them and which Sitta keeps apart, with the reason.
  private var inheritance: some View {
    let items = info?.inheritance ?? []
    return VStack(alignment: .leading, spacing: 6) {
      ForEach(items, id: \.item) { item in
        HStack(spacing: 8) {
          Image(systemName: item.state == .inherited ? "checkmark" : "minus")
            .font(.system(size: 9, weight: .semibold))
            .foregroundStyle(item.state == .inherited ? Palette.ink : Palette.faint).frame(width: 12)
          Text(InheritanceName.text(item.item)).font(Typeface.text(12))
            .foregroundStyle(item.state == .inherited ? Palette.ink : Palette.fog)
          Text(item.state == .inherited ? "Inherited" : "Isolated").font(Typeface.text(12))
            .foregroundStyle(Palette.faint)
        }
        .tip(item.reason ?? "")
      }
    }
  }

  private func connect() { model.beginConnection(provider) }
}

// Executable → login → models, as the host reports them. A finished step is
// checked, the running one breathes, and a failed one turns red.
private struct ConnectionSteps: View {
  let progress: CLIConnectionProgress
  private let steps: [(CLIConnectionProgress.Stage, String)] = [
    (.findingExecutable, "Executable"), (.checkingLogin, "Login"), (.loadingModels, "Model"),
  ]
  var body: some View {
    HStack(spacing: 6) {
      ForEach(Array(steps.enumerated()), id: \.offset) { index, step in
        if index > 0 { Rectangle().fill(Palette.rule).frame(width: 12, height: 1) }
        HStack(spacing: 5) {
          mark(step.0)
          Text(step.1).font(Typeface.text(12)).foregroundStyle(tone(step.0))
        }
      }
    }
    .accessibilityElement(children: .combine)
  }

  private func state(_ stage: CLIConnectionProgress.Stage) -> Int {
    if progress.failed_stage == stage { return 3 }
    if progress.stage == stage { return 2 }
    return progress.stages.contains(stage) ? 1 : 0
  }
  @ViewBuilder private func mark(_ stage: CLIConnectionProgress.Stage) -> some View {
    switch state(stage) {
    case 1: Image(systemName: "checkmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Palette.ink).frame(width: 14)
    case 2: WorkingDot()
    case 3: Image(systemName: "xmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Palette.red).frame(width: 14)
    default: Circle().strokeBorder(Palette.faint, lineWidth: 1).frame(width: 7, height: 7).frame(width: 14)
    }
  }
  private func tone(_ stage: CLIConnectionProgress.Stage) -> Color {
    switch state(stage) {
    case 1, 2: Palette.ink
    case 3: Palette.red
    default: Palette.faint
    }
  }
}

private enum InheritanceName {
  static func text(_ item: String) -> String {
    switch item {
    case "user_instructions": "User instructions"
    case "project_instructions": "Project instructions"
    case "skills": "Skills"
    case "plugins": "Plugins"
    case "mcp": "MCP"
    case "hooks": "hook"
    default: item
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
        Text("Connected accounts haven't reported any limit windows.").font(Typeface.text(12.5))
          .foregroundStyle(Palette.fog).padding(.vertical, 20)
      }
      ForEach(providers, id: \.self) { provider in
        ProviderLimits(model: model, provider: provider, first: provider == providers.first)
        CreditsRow(model: model, provider: provider)
      }
      VStack(alignment: .leading, spacing: 4) {
        Rectangle().fill(Palette.rule).frame(height: 1).padding(.bottom, 8)
        Text("At a cap, Sitta asks before starting new work. API billing is never used.")
        if let error = model.error {
          Text(error).foregroundStyle(Palette.red).textSelection(.enabled)
        }
      }
      .font(Typeface.text(12)).foregroundStyle(Palette.fog)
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
            ProviderMark(provider: provider, size: 8)
            Text(ProviderName.text(provider)).font(Typeface.text(13.5, .medium))
              .foregroundStyle(Palette.black)
            if let plan = usage?.plan {
              Text(plan).font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.ink)
                .padding(.horizontal, 5).padding(.vertical, 1)
                .background(RoundedRectangle(cornerRadius: 4).fill(Palette.soft))
            }
          }
          if let seen = usage?.observedMS {
            Text("Checked \(Stamp.time(seen))").font(Typeface.text(11)).foregroundStyle(Palette.faint)
              .padding(.leading, 15)
          }
        }
        .frame(width: 150, alignment: .leading)
        VStack(alignment: .leading, spacing: 10) {
          if windows.isEmpty {
            Text("This account hasn't reported limit windows.").font(Typeface.text(11.5))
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
          label: "\(ProviderName.text(provider)) \(UsageWindowLabel.text(minutes: durationMinutes, fallback: window)) usage cap",
          commit: save)
        GeometryReader { geo in
          if let used = usage?.used_percent {
            Image(systemName: "triangle.fill").font(.system(size: 6)).foregroundStyle(Palette.fog)
              .position(x: geo.size.width * min(max(used, 0), 100) / 100, y: 3)
              .help("Now \(Int(used.rounded()))%")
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

// Off by default for each provider. On, that provider's CLI may use credits
// outside the subscription; API keys stay blocked and limits still apply.
private struct CreditsRow: View {
  @ObservedObject var model: AppModel
  let provider: String

  private var client: String { ["openai": "codex", "anthropic": "claude", "google": "gemini"][provider] ?? provider }
  private var allowed: Bool {
    let policy = model.home?.policy
    return switch client {
    case "codex": policy?.allow_codex_credits == true
    case "claude": policy?.allow_claude_credits == true
    default: policy?.allow_gemini_credits == true
    }
  }
  private var tip: String {
    switch client {
    case "claude": "Fast uses usage credits outside your plan. Your Anthropic account sets the budget; costs shown are estimates"
    case "codex": "Allows speeds that use credits outside your plan"
    default: "Allows your personal AI credits"
    }
  }

  var body: some View {
    HStack(spacing: 6) {
      Text("Use extra credits").font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
      Image(systemName: "info.circle").font(.system(size: 10)).foregroundStyle(Palette.faint).tip(tip)
        .accessibilityLabel(tip)
      Spacer()
      Toggle("", isOn: Binding(get: { allowed }, set: { model.setProviderCredits(client, $0) }))
        .toggleStyle(SwitchStyle()).labelsHidden().disabled(model.busy)
        .accessibilityLabel("Use \(ProviderName.text(provider)) extra credits")
    }
    .padding(.leading, 162).padding(.bottom, 14)
  }
}
