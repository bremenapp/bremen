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

private struct SettingsView: View {
  @ObservedObject var model: AppModel
  @ObservedObject var selection: SettingsSelection
  @StateObject private var modal = ModalCenter()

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
    .modalHost(modal)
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
// login. Codex and Claude can hold more accounts, each in its own CLI profile;
// the first one is the CLI's own login. Sitta installs nothing.
struct ConnectionsTab: View {
  @ObservedObject var model: AppModel
  private let providers = ["codex", "claude", "gemini"]

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      ForEach(providers, id: \.self) { provider in
        if provider != providers.first { Rectangle().fill(Palette.rule).frame(height: 1).padding(.vertical, 6) }
        ProviderAccounts(model: model, provider: provider)
      }
      if let error = model.error, model.home?.connection?.error == nil {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .padding(.top, 8)
      }
    }
  }
}

private struct ProviderAccounts: View {
  @ObservedObject var model: AppModel
  let provider: String
  @State private var adding = false
  @State private var label = ""
  @FocusState private var focused: Bool

  private var accounts: [ClientConfiguration] { (model.home?.clients ?? []).filter { $0.provider == provider } }
  private var progress: CLIConnectionProgress? {
    model.home?.connection.flatMap { $0.provider == provider ? $0 : nil }
  }
  // One connection runs at a time, across providers.
  private var busyElsewhere: Bool {
    guard let current = model.home?.connection else { return false }
    return current.running
  }
  // Google accounts can't be added yet; Antigravity keeps the CLI's own login.
  private var multiple: Bool { provider != "gemini" }
  private var usageProvider: String { ProviderID.usage(provider) }

  var body: some View {
    VStack(alignment: .leading, spacing: 2) {
      HStack(spacing: 10) {
        if accounts.contains(where: { $0.account != nil }) {
          ProviderMark(provider: usageProvider, size: 8)
        } else {
          Circle().strokeBorder(Palette.provider(usageProvider), lineWidth: 1.5).frame(width: 8, height: 8)
        }
        Text(ProviderName.text(provider)).font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        if accounts.isEmpty {
          if let progress, progress.stage == .cancelled {
            Text("Cancelled by you").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
          } else if let progress, progress.account == nil, progress.profile == nil {
            ConnectionSteps(progress: progress)
          } else {
            Text("Not connected").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
          }
          // A first connection can wait on the browser indefinitely; it must be stoppable here.
          if let progress, progress.running {
            SoftButton(title: "Cancel") { model.cancelConnection() }.disabled(model.busy)
          } else {
            SoftButton(title: progress?.stage == .failed ? "Try again" : "Connect") { model.beginConnection(provider) }
              .disabled(busyElsewhere || model.busy)
          }
        } else if multiple {
          Button {
            label = ""
            adding = true
            focused = true
          } label: {
            Label("Add account", systemImage: "plus").font(Typeface.text(12.5))
              .padding(.horizontal, 8).frame(height: 26).contentShape(Rectangle())
          }
          .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
          .disabled(adding || busyElsewhere || model.busy)
        }
      }
      .frame(height: 36)
      if accounts.isEmpty, let progress, progress.stage == .failed, let error = progress.error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true).padding(.leading, 18)
      }
      ForEach(accounts, id: \.self.key) { client in
        AccountRow(model: model, client: client, progress: progress, busyElsewhere: busyElsewhere)
      }
      if adding { addRow }
    }
  }

  private var addRow: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 8) {
        TextField("Account name, like Personal", text: $label).textFieldStyle(.plain).font(Typeface.text(13))
          .padding(.horizontal, 10).frame(height: 30)
          .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
          .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(focused ? Palette.black : Palette.rule))
          .focused($focused).onSubmit(signIn)
        Button("Cancel") { adding = false }.buttonStyle(DialogButton(kind: .secondary))
          .keyboardShortcut(.cancelAction)
        Button("Sign in", action: signIn).buttonStyle(DialogButton(kind: .primary))
          .disabled(label.trimmingCharacters(in: .whitespaces).isEmpty || model.busy)
      }
      .padding(10).background(RoundedRectangle(cornerRadius: 10).fill(Palette.soft))
      Text("Opens \(ProviderName.text(provider))'s sign-in page in your browser.")
        .font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(.leading, 10)
    }
    .padding(.leading, 18).padding(.top, 4)
  }

  private func signIn() {
    let name = label.trimmingCharacters(in: .whitespaces)
    guard !name.isEmpty else { return }
    adding = false
    model.beginAccountLogin(provider, label: name)
  }
}

private extension ClientConfiguration {
  var key: String { account ?? profile ?? executable }
}

// One account: its name, plan and busiest window, or its sign-in progress.
private struct AccountRow: View {
  @ObservedObject var model: AppModel
  let client: ClientConfiguration
  let progress: CLIConnectionProgress?
  let busyElsewhere: Bool
  @EnvironmentObject private var modal: ModalCenter
  @State private var details = false
  @State private var hover = false
  @State private var renaming = false
  @State private var draft = ""
  @FocusState private var nameFocused: Bool

  private var usageProvider: String { ProviderID.usage(client.provider) }
  private var mine: CLIConnectionProgress? {
    guard let progress else { return nil }
    if let account = client.account, progress.account == account { return progress }
    if let profile = client.profile, progress.profile == profile { return progress }
    if client.account == nil, client.profile == nil, progress.account == nil, progress.profile == nil { return progress }
    return nil
  }
  private var running: Bool { mine?.running ?? false }
  private var usage: ProviderUsage? {
    client.account.flatMap { account in
      model.activeUsage.first { $0.provider == usageProvider && $0.account == account }
    }
  }
  private var name: String { client.label ?? "Default" }

  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 10) {
        Text(String(name.prefix(1)).uppercased()).font(Typeface.text(11, .semibold)).foregroundStyle(.white)
          .frame(width: 24, height: 24)
          .background(Circle().fill(Palette.provider(usageProvider)))
          .opacity(client.account == nil ? 0.45 : 1)
        VStack(alignment: .leading, spacing: 2) {
          if renaming {
            TextField(name, text: $draft)
              .textFieldStyle(.plain).font(Typeface.text(13.5, .medium)).foregroundStyle(Palette.black)
              .focused($nameFocused)
              .onSubmit(saveName)
              .onExitCommand { renaming = false }
              .onChange(of: nameFocused) { _, focused in if !focused && renaming { saveName() } }
              .padding(.horizontal, 6).frame(width: 200, height: 24)
              .background(RoundedRectangle(cornerRadius: 6).fill(Palette.sheet))
              .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
              .accessibilityLabel("Account name")
          } else {
            HStack(spacing: 7) {
              Text(name).font(Typeface.text(13.5, .medium)).foregroundStyle(Palette.black)
              if let plan = usage?.plan { PlanBadge(plan: plan) }
            }
          }
          subtitle
        }
        Spacer(minLength: 8)
        trailing
      }
      if let mine, mine.stage == .failed, let error = mine.error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true).padding(.leading, 34)
      }
      if details { InheritanceList(model: model, provider: client.provider).padding(.leading, 34) }
    }
    .padding(.horizontal, 8).padding(.vertical, 7)
    .background(RoundedRectangle(cornerRadius: 9).fill(hover ? Palette.soft : .clear))
    .onHover { hover = $0 }
    .padding(.leading, 10)
    .animation(Motion.ease, value: mine?.stage)
  }

  @ViewBuilder private var subtitle: some View {
    if let mine, running || mine.stage == .failed {
      ConnectionSteps(progress: mine)
    } else if mine?.stage == .cancelled {
      Text("Cancelled by you").font(Typeface.text(12)).foregroundStyle(Palette.fog)
    } else {
      Button {
        withAnimation(Motion.ease) { details.toggle() }
      } label: {
        HStack(spacing: 6) {
          Text(client.profile == nil ? "\(client.executable) · default login" : client.profile ?? "")
            .font(Typeface.mono(11)).foregroundStyle(Palette.fog).lineLimit(1).truncationMode(.middle)
          Image(systemName: details ? "chevron.up" : "chevron.down").font(.system(size: 7.5, weight: .semibold))
            .foregroundStyle(Palette.faint)
        }
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain).tip("Inherited CLI settings")
    }
  }

  @ViewBuilder private var trailing: some View {
    if running {
      SoftButton(title: "Cancel") { model.cancelConnection() }.disabled(model.busy)
    } else if client.account == nil {
      SoftButton(title: "Sign in again") {
        model.beginAccountLogin(client.provider, label: name, profile: client.profile)
      }
      .disabled(busyElsewhere || model.busy)
      menu
    } else {
      if let usage, let top = model.busiest(usage) {
        HStack(spacing: 4) {
          Text(UsageWindowLabel.text(top.window)).foregroundStyle(Palette.fog)
          Text(top.window.used_percent.map { "\(Int($0.rounded()))%" } ?? "–")
            .foregroundStyle(top.over ? Palette.red : Palette.ink)
        }
        .font(Typeface.text(12)).monospacedDigit()
      }
      menu
    }
  }

  private var menu: some View {
    Menu {
      if client.account != nil {
        Button("Check again") { model.beginConnection(client.provider, account: client.account) }
          .disabled(busyElsewhere)
      }
      Button("Rename…") {
        draft = client.label ?? ""
        renaming = true
        nameFocused = true
      }
      Button("Show in Finder") {
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: client.profile ?? client.executable)])
      }
      Divider()
      Button("Remove…", role: .destructive) {
        model.removeAccount(client) { uses in confirmRemoval(uses) }
      }
    } label: {
      Image(systemName: "ellipsis").font(.system(size: 12)).frame(width: 28, height: 28).contentShape(Rectangle())
    }
    .menuStyle(.button).buttonStyle(.tactile(.ghost, radius: 7)).menuIndicator(.hidden).fixedSize()
    .foregroundStyle(Palette.fog).disabled(model.busy)
    .accessibilityLabel("\(name) account menu")
  }

  private func saveName() {
    renaming = false
    let trimmed = draft.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty, trimmed != client.label else { return }
    model.renameAccount(client, to: trimmed)
  }

  // The preview names every saved setting that loses this account's models.
  private func confirmRemoval(_ uses: [AccountUse]) {
    let lines = AccountUseText.lines(uses)
    let login = client.profile == nil
      ? "Your CLI stays signed in." : "Sitta deletes this account's sign-in."
    modal.present {
      DialogCard(
        title: "Remove \(name)?",
        message: lines.isEmpty
          ? "\(login) Task history stays."
          : "These settings will need a new model. \(login) Task history stays.",
        extra: {
          if !lines.isEmpty {
            VStack(alignment: .leading, spacing: 4) {
              ForEach(lines.prefix(6), id: \.self) { line in
                Text(line).font(Typeface.text(12.5)).foregroundStyle(Palette.black).lineLimit(1)
              }
              if lines.count > 6 {
                Text("\(lines.count - 6) more").font(Typeface.text(12)).foregroundStyle(Palette.fog)
              }
            }
            .padding(10).frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
          }
        }
      ) {
        Button("Cancel") { modal.dismiss() }
          .buttonStyle(DialogButton(kind: .secondary)).keyboardShortcut(.cancelAction)
        Button("Remove") {
          modal.dismiss()
          model.removeAccount(client, confirmed: uses)
        }
        .buttonStyle(DialogButton(kind: .destructive)).keyboardShortcut(.defaultAction)
      }
    }
  }
}

// One line per saved setting, as the crew screen names it. A crew role that
// inherits its role default is covered by that role's line.
enum AccountUseText {
  static func lines(_ uses: [AccountUse]) -> [String] {
    var seen: [String] = []
    for use in uses {
      let line: String? = switch use {
      case .roleModel(_, let name, _): "\(name) · role default"
      case .roleConversation(_, let name, _): "\(name) · conversation"
      case .crewModel(_, let name, _): "\(name) crew"
      case .crewRoleModel(_, let crew, _, let role, let inherited, _): inherited ? nil : "\(crew) · \(role)"
      case .crewConversation(_, let crew, _, let role, _): "\(crew) · \(role) conversation"
      case .crewFunctionModel(_, let crew, _, let name, _): "\(crew) · \(name)"
      }
      if let line, !seen.contains(line) { seen.append(line) }
    }
    return seen
  }
}

struct PlanBadge: View {
  let plan: String
  var body: some View {
    Text(plan).font(Typeface.text(10.5, .semibold)).foregroundStyle(Palette.ink)
      .padding(.horizontal, 5).padding(.vertical, 1)
      .background(RoundedRectangle(cornerRadius: 4).fill(Palette.soft))
  }
}

// Which CLI settings run as the user set them and which Sitta keeps apart, with the reason.
private struct InheritanceList: View {
  @ObservedObject var model: AppModel
  let provider: String
  var body: some View {
    let items = model.home?.connections?.first { $0.provider == provider }?.inheritance ?? []
    VStack(alignment: .leading, spacing: 6) {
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
}

// Executable → login → models, as the host reports them. A finished step is
// checked, the running one breathes, and a failed one turns red.
extension CLIConnectionProgress {
  // Connected, failed and cancelled are the ends; anything else is still running.
  var running: Bool { ![.connected, .failed, .cancelled].contains(stage) }
}

private struct ConnectionSteps: View {
  let progress: CLIConnectionProgress
  private var steps: [(CLIConnectionProgress.Stage, String)] {
    let signing = progress.stage == .signingIn || progress.stages.contains(.signingIn)
      || progress.failed_stage == .signingIn
    return [
      (.findingExecutable, "Executable"),
      signing ? (.signingIn, "Browser sign-in") : (.checkingLogin, "Login"),
      (.loadingModels, "Models"),
    ]
  }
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
        ProviderLimits(model: model, provider: provider, first: provider == providers.first, credits: true)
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

// A provider's limits: one block per account, with extra credits on the
// provider line because the core stores that permission per provider.
struct ProviderLimits: View {
  @ObservedObject var model: AppModel
  let provider: String
  var first = false
  var credits = false

  private var accounts: [String?] {
    var order: [String?] = []
    for usage in model.activeUsage where usage.provider == provider && !order.contains(usage.account) {
      order.append(usage.account)
    }
    for entry in model.home?.policy.windows ?? [] where entry.provider == provider && !order.contains(entry.account) {
      if entry.account == nil, !order.isEmpty { continue }
      order.append(entry.account)
    }
    return order
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      if !first { Rectangle().fill(Palette.rule).frame(height: 1).padding(.top, 4) }
      HStack(spacing: 8) {
        ProviderMark(provider: provider, size: 8)
        Text(ProviderName.text(provider)).font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        if credits { CreditsSwitch(model: model, provider: provider) }
      }
      .frame(height: 36)
      ForEach(accounts, id: \.self) { account in
        AccountLimits(model: model, provider: provider, account: account, named: accounts.count > 1)
      }
    }
  }
}

private struct AccountLimits: View {
  @ObservedObject var model: AppModel
  let provider: String
  let account: String?
  let named: Bool

  private var usage: ProviderUsage? {
    model.activeUsage.first { $0.provider == provider && (account == nil || $0.account == account) }
  }
  private var windows: [PolicyReply.Window] {
    (model.home?.policy.windows ?? []).filter {
      $0.provider == provider && (account == nil || $0.account == nil || $0.account == account)
    }
  }

  var body: some View {
    HStack(alignment: .top, spacing: 12) {
      VStack(alignment: .leading, spacing: 3) {
        HStack(spacing: 7) {
          if named, let account {
            Text(model.accountLabel(provider: provider, account: account)).font(Typeface.text(13, .medium))
              .foregroundStyle(Palette.black)
          }
          if let plan = usage?.plan { PlanBadge(plan: plan) }
        }
        if let seen = usage?.observedMS {
          Text("Checked \(Stamp.time(seen))").font(Typeface.text(11)).foregroundStyle(Palette.faint)
        }
      }
      .frame(width: 136, alignment: .leading)
      VStack(alignment: .leading, spacing: 10) {
        if windows.isEmpty {
          Text("This account hasn't reported limit windows.").font(Typeface.text(11.5))
            .foregroundStyle(Palette.fog)
        }
        ForEach(windows, id: \.window) { entry in
          LimitSlider(
            model: model, provider: provider, account: account ?? entry.account, window: entry.window,
            saved: entry.percent, durationMinutes: entry.duration_minutes,
            usage: usage?.windows.first { $0.window == entry.window })
        }
      }
    }
    .padding(.leading, 16).padding(.vertical, 10)
  }
}

private struct LimitSlider: View {
  @ObservedObject var model: AppModel
  let provider: String
  let account: String?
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
      // 100% leaves only the provider's own limit, so it reads as no cap.
      HStack(spacing: 2) {
        if shown >= 100 {
          Text("No cap").font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(width: 46)
        } else {
          TextField("", value: Binding(get: { shown }, set: { value = min(max($0.rounded(), 1), 100) }),
            format: .number)
            .textFieldStyle(.plain).multilineTextAlignment(.trailing)
            .font(Typeface.text(12)).monospacedDigit().frame(width: 34)
            .onSubmit(save)
          Text("%").font(Typeface.text(11)).foregroundStyle(Palette.fog)
        }
      }
      .padding(.horizontal, 8).frame(width: 64, height: 28)
      .background(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
    }
    .onChange(of: saved) { _, _ in value = nil }
  }

  private func save() {
    guard let value, value != saved else { return }
    model.setLimits([(provider: provider, account: account, limits: [window: value])])
  }
}

// Off by default for each provider. On, that provider's CLI may use credits
// outside the subscription; API keys stay blocked and limits still apply.
private struct CreditsSwitch: View {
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
      Text("Extra credits").font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
      Image(systemName: "info.circle").font(.system(size: 10)).foregroundStyle(Palette.faint).tip(tip)
        .accessibilityLabel(tip)
      Toggle("", isOn: Binding(get: { allowed }, set: { model.setProviderCredits(client, $0) }))
        .toggleStyle(SwitchStyle()).labelsHidden().disabled(model.busy)
        .accessibilityLabel("Use \(ProviderName.text(provider)) extra credits")
    }

  }
}
