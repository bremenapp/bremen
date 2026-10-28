import AppKit
import SwiftUI
import UserNotifications

// Settings in the main window (the canvas's settings board): one page where
// each account carries its connection, usage caps and its own extra credits,
// then roles and crews, how task notifications arrive, and the trash. First
// run shows the same provider list.
// The page's sections, in order: providers first, since roles need models,
// and roles before the crews built from them.
enum SettingsPage: String, CaseIterable {
  case providers, roles, notifications, trash
  var title: String {
    switch self {
    case .providers: "Providers"
    case .roles: "Roles & teams"
    case .notifications: "Notifications"
    case .trash: "Trash"
    }
  }
}

// Settings are one page: Providers, Roles & teams, Notifications, Trash. Each
// heading stays at the top while its section scrolls; the bar jumps to one.
struct SettingsScreen: View {
  let model: AppModel
  @Environment(ModalCenter.self) private var modal
  // The section a link asked for; the page scrolls there.
  var page: SettingsPage = .providers

  var body: some View {
    ScrollViewReader { proxy in
      VStack(spacing: 0) {
        ScreenBar {
          Text("Settings").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
          Spacer()
          ForEach(SettingsPage.allCases, id: \.self) { section in
            Button(section.title) { scroll(proxy, to: section) }
              .buttonStyle(.tactile(.ghost)).font(Typeface.text(12)).foregroundStyle(Palette.fog)
          }
        }
        if let error = model.error {
          ErrorLine(text: error, opensSettings: model.errorOpensSettings) { model.error = nil }
            .padding(.horizontal, 32).padding(.vertical, 10)
        }
        ScrollView {
          LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
            Section {
              ProvidersList(model: model).padding(.bottom, 8)
            } header: {
              SectionHeading(title: SettingsPage.providers.title)
                .id(SettingsPage.providers)
            }
            Section {
              RolesCrewsScreen(model: model).padding(.top, 4)
            } header: {
              SectionHeading(title: SettingsPage.roles.title) { RecommendationsButton(model: model) }
                .id(SettingsPage.roles)
            }
            Section {
              if let notifications = model.home?.notifications {
                NotificationSettings(model: model, preferences: notifications)
              }
            } header: {
              SectionHeading(title: SettingsPage.notifications.title)
                .id(SettingsPage.notifications)
            }
            Section {
              TrashScreen(model: model)
            } header: {
              SectionHeading(title: SettingsPage.trash.title, count: TrashScreen.count(model.trash)) {
                if model.trash?.tasks.contains(where: { !$0.removing }) == true {
                  Button {
                    modal.confirm(
                      title: "Empty Trash?",
                      message: "Every task in Trash is permanently deleted. " + TrashScreen.removed + " " + TrashScreen.kept,
                      action: "Empty Trash"
                    ) { model.deleteTrashed() }
                  } label: {
                    Text("Empty Trash").font(Typeface.text(12.5, .medium)).foregroundStyle(Palette.fog)
                      .padding(.horizontal, 10).frame(height: 28).contentShape(Rectangle())
                  }
                  .buttonStyle(.tactile(.ghost, radius: 7)).disabled(model.busy || model.closing)
                }
                Image(systemName: "info.circle").font(.system(size: 11)).foregroundStyle(Palette.fog)
                  .tip(TrashScreen.policy).accessibilityLabel(TrashScreen.policy)
              }
              .id(SettingsPage.trash)
            }
          }
          .frame(maxWidth: 880, alignment: .leading)
          .padding(EdgeInsets(top: 4, leading: 32, bottom: 40, trailing: 32))
          .frame(maxWidth: .infinity)
        }
      }
      // The sections lay out on the first pass; scroll once they are there.
      .task(id: page) { scroll(proxy, to: page) }
    }
    .background(Palette.sheet)
    .onAppear {
      model.refreshHome()
    }
  }

  private func scroll(_ proxy: ScrollViewProxy, to section: SettingsPage) {
    // Product decision: section links jump to fixed-height headings without animation.
    // Offscreen sections can grow as their data arrives; do not animate that moving target.
    withAnimation(nil) { proxy.scrollTo(section, anchor: .top) }
  }
}

// A section's name over an ink rule, on the sheet so it stays legible while pinned.
private struct SectionHeading<Trailing: View>: View {
  let title: String
  var count: String? = nil
  @ViewBuilder var trailing: Trailing
  var body: some View {
    HStack(spacing: 8) {
      Text(title).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.black)
      if let count { Text(count).font(Typeface.text(12.5)).monospacedDigit().foregroundStyle(Palette.fog) }
      Spacer()
      trailing
    }
    .frame(height: 44, alignment: .bottom).padding(.bottom, 8)
    .padding(.top, 20)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.ink).frame(height: 1) }
    .background(Palette.sheet)
  }
}
extension SectionHeading where Trailing == EmptyView {
  init(title: String, count: String? = nil) {
    self.init(title: title, count: count) { EmptyView() }
  }
}

// Each provider's CLI, found on this Mac and signed in with the user's own
// login. Additional accounts use separate profiles when the host supports them.
struct ProvidersList: View {
  let model: AppModel
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      ForEach(model.home?.connections ?? []) { connection in ProviderCard(model: model, connection: connection) }
    }
  }
}

private struct ProviderCard: View {
  let model: AppModel
  let connection: ProviderConnectionInfo
  private var provider: String { connection.provider }
  @State private var adding = false
  @State private var label = ""
  @State private var loginError: String?
  @FocusState private var focused: Bool

  private var accounts: [ClientConfiguration] { (model.home?.clients ?? []).filter { $0.provider == provider } }
  private var progress: CLIConnectionProgress? {
    model.home?.connection.flatMap { $0.provider == provider ? $0 : nil }
      ?? model.home?.connection_results?.first { $0.provider == provider }
  }
  private var update: CLIUpdateProgress? {
    model.home?.cli_update.flatMap { $0.recovery.provider == provider ? $0 : nil }
  }
  // Mutations wait for all connections; another provider may queue a connection.
  private var busyElsewhere: Bool { (model.home?.connection?.running ?? false) || (model.home?.cli_update?.running ?? false) }
  private var connectionBlocked: Bool { (progress?.running ?? false) || (model.home?.cli_update?.running ?? false) }
  private var multiple: Bool { connection.multiple_accounts }
  private var usageProvider: String { ProviderDirectory.usage(provider) }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 10) {
        if accounts.contains(where: { $0.account != nil }) {
          ProviderMark(provider: usageProvider, size: 9)
        } else {
          Circle().strokeBorder(Palette.provider(usageProvider), lineWidth: 1.5).frame(width: 9, height: 9)
        }
        Text(ProviderDirectory.name(provider)).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        if accounts.isEmpty { connect } else {
          if multiple {
            Button {
              label = ""
              loginError = nil
              adding = true
              focused = true
            } label: {
              Label("Add account", systemImage: "plus").font(Typeface.text(12.5))
                .padding(.horizontal, 8).frame(height: 26).contentShape(Rectangle())
            }
            .buttonStyle(.tactile(.ghost, radius: 7)).foregroundStyle(Palette.fog)
            .disabled(adding || connectionBlocked || model.busy)
          }
        }
      }
      .padding(.horizontal, 10).frame(height: 44)
      if accounts.isEmpty, let progress, progress.stage == .failed, let error = progress.error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true).padding(.horizontal, 29).padding(.bottom, 10)
      }
      if accounts.isEmpty, let recovery = progress?.cli_recovery ?? update?.recovery ?? model.cliRecoveries[provider] {
        CLIUpdateRow(model: model, recovery: recovery).padding(.horizontal, 10).padding(.bottom, 10)
      }
      ForEach(Array(accounts.enumerated()), id: \.element.key) { index, client in
        if index > 0 { Rectangle().fill(Palette.rule).frame(height: 1).padding(.horizontal, 10) }
        AccountRow(model: model, client: client, progress: progress, busyElsewhere: busyElsewhere)
      }
      if adding { addRow }
    }
    .padding(.vertical, 6)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
  }

  @ViewBuilder private var connect: some View {
    if let progress, progress.stage == .cancelled {
      Text("Cancelled by you").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
    } else if let progress, progress.account == nil, progress.profile == nil {
      ConnectionSteps(progress: progress)
    } else {
      Text("Not connected").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
    }
    // A first connection can wait on the browser indefinitely; it must be stoppable here.
    if let progress, progress.running {
      if update?.running != true {
        SoftButton(title: "Cancel") { model.cancelConnection() }.disabled(model.busy)
      }
    } else {
      // When the CLI isn't where Bremen looks, the user points at it.
      if progress?.failed_stage == .findingExecutable {
        SoftButton(title: "Choose CLI…") { chooseExecutable(provider) { model.beginConnection(provider, executable: $0) } }
          .disabled(connectionBlocked || model.busy)
      }
      SoftButton(title: progress?.stage == .failed ? "Try again" : "Connect") { model.beginConnection(provider) }
        .disabled(connectionBlocked || model.busy)
    }
  }

  private var addRow: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 8) {
        TextField("Account name, like Personal", text: $label).textFieldStyle(.plain).font(Typeface.text(13))
          .padding(.horizontal, 10).frame(height: 30)
          .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
          .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(focused ? Palette.brand : Palette.rule))
          .focused($focused).onSubmit(signIn)
        Button("Cancel") { adding = false }.buttonStyle(DialogButton(kind: .secondary))
          .keyboardShortcut(.cancelAction)
        Button("Sign in", action: signIn).buttonStyle(DialogButton(kind: .primary))
          .disabled(label.trimmingCharacters(in: .whitespaces).isEmpty || model.busy)
      }
      .padding(10).background(RoundedRectangle(cornerRadius: 10).fill(Palette.soft))
      if let loginError {
        Text(loginError).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true).padding(.horizontal, 10)
      }
      Text("Opens \(ProviderDirectory.name(provider))'s sign-in page in your browser.")
        .font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(.leading, 10)
    }
    .padding(.horizontal, 4).padding(.top, 6)
  }

  private func signIn() {
    let name = label.trimmingCharacters(in: .whitespaces)
    guard !name.isEmpty else { return }
    loginError = nil
    model.beginAccountLogin(provider, label: name, formError: { loginError = $0 }) { adding = false }
  }
}

// Picks a CLI executable for a provider; Bremen then checks it like a found one.
func chooseExecutable(_ provider: String, use: (String) -> Void) {
  let panel = NSOpenPanel()
  panel.canChooseFiles = true
  panel.canChooseDirectories = false
  panel.treatsFilePackagesAsDirectories = true
  panel.message = "Choose the \(ProviderDirectory.name(provider)) CLI"
  panel.prompt = "Use this CLI"
  if panel.runModal() == .OK, let path = panel.url?.path { use(path) }
}

private extension ClientConfiguration {
  var key: String { account ?? profile ?? executable }
}

// One account: its name, plan and CLI, then its caps or its sign-in progress.
struct AccountRow: View {
  let model: AppModel
  let client: ClientConfiguration
  let progress: CLIConnectionProgress?
  let busyElsewhere: Bool
  private var connectionBlocked: Bool { (progress?.running ?? false) || (model.home?.cli_update?.running ?? false) }
  @Environment(ModalCenter.self) private var modal
  @State private var details = false
  @State private var renaming = false
  @State private var draft = ""
  @State private var nameError: String?
  @FocusState private var nameFocused: Bool
  @State private var nameHover = false

  private var usageProvider: String { ProviderDirectory.usage(client.provider) }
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
  private var health: CLIHealth? {
    model.home?.cli_health?.first { $0.recovery.provider == client.provider && $0.recovery.account == client.account
      && $0.recovery.profile == client.profile && $0.recovery.executable == client.executable }
  }
  private var recovery: CLIRecovery? {
    if let recovery = mine?.cli_recovery { return recovery }
    if let recovery = model.cliRecoveries[client.provider], recovery.account == client.account { return recovery }
    if let health, health.status != .tested { return health.recovery }
    if let progress = model.home?.cli_update, progress.recovery.provider == client.provider,
      progress.recovery.account == client.account, progress.recovery.profile == client.profile,
      progress.recovery.executable == client.executable { return progress.recovery }
    return nil
  }

  static let codexVisibility = "\(Product.name) conversations may appear in the Codex app. Personal settings and conversation history are preserved."

  // What the connection could not confirm: an untested version, optional
  // checks that failed, or both. Nil when every check passed on a tested version.
  static func caveat(_ compatibility: CLICompatibility, provider: String? = nil) -> String? {
    var lines: [String] = []
    if compatibility.status == .capabilitiesVerified {
      let tested = compatibility.tested_versions.joined(separator: ", ")
      lines.append(
        "Untested version. Required checks passed when this account connected."
          + (tested.isEmpty ? "" : " Tested: \(tested)."))
    }
    if compatibility.unverified.contains("Team tools") { lines.append("This CLI cannot lead") }
    let visibility = ["Codex desktop visibility", "Codex source metadata", "durable hidden threads"]
    if provider == "codex" || compatibility.unverified.contains(where: visibility.contains) {
      lines.append(codexVisibility)
    }
    if compatibility.unverified.contains("Codex source metadata")
      || compatibility.unverified.contains("durable hidden threads") {
      lines.append("This CLI hasn't confirmed support for \(Product.name)'s visibility hint.")
    }
    if compatibility.unverified.contains("Antigravity terminal sandbox") {
      lines.append(
        "Your Antigravity terminal sandbox is off in \(Product.name). \(Product.name)'s sandbox limits file writes, not network access or reads.")
    }
    let other = compatibility.unverified.filter {
      $0 != "Team tools" && $0 != "Antigravity terminal sandbox" && !visibility.contains($0)
    }
    if !other.isEmpty {
      lines.append("Connected without confirming: \(other.joined(separator: ", ")).")
    }
    return lines.isEmpty ? nil : lines.joined(separator: "\n")
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 10) {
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
                .background(
                  RoundedRectangle(cornerRadius: 5).fill(nameHover ? Palette.soft : .clear)
                    .padding(.horizontal, -5).padding(.vertical, -2))
                .contentShape(Rectangle())
                .onHover { inside in
                  guard inside != nameHover else { return }
                  nameHover = inside
                  if inside { NSCursor.iBeam.push() } else { NSCursor.pop() }
                }
                .onTapGesture(count: 2, perform: rename)
                .tip("Double-click to rename")
                .accessibilityAction(named: "Rename", rename)
              if let plan = usage?.plan { PlanBadge(plan: plan) }
            }
          }
          subtitle
        }
        Spacer(minLength: 8)
        trailing
      }
      if renaming, let nameError {
        Text(nameError).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true)
      }
      if let mine, mine.stage == .failed, let error = mine.error, error != health?.required_error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true)
      }
      if let recovery {
        CLIUpdateRow(model: model, recovery: recovery, health: health)
      }
      if details { InheritanceList(model: model, provider: client.provider) }
      // Caps belong to a signed-in account; a registration gets them once connected.
      if let account = client.account, !running {
        AccountCaps(model: model, provider: usageProvider, account: account)
      }
    }
    .padding(.horizontal, 10).padding(.vertical, 10)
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
          Text(([client.profile ?? client.executable, client.cli_version].compactMap { $0 }
            + (client.profile == nil ? ["default login"] : [])).joined(separator: " · "))
            .font(Typeface.mono(11)).foregroundStyle(Palette.fog).lineLimit(1).truncationMode(.middle)
          if let caveat = client.compatibility.flatMap({ Self.caveat($0, provider: client.provider) })
            ?? (client.provider == "codex" ? Self.codexVisibility : nil) {
            Image(systemName: "info.circle").font(.system(size: 10)).foregroundStyle(Palette.fog)
              .tip(caveat).accessibilityLabel(caveat)
          }
          Image(systemName: details ? "chevron.up" : "chevron.down").font(.system(size: 7.5, weight: .semibold))
            .foregroundStyle(Palette.fog)
        }
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain).tip("Inherited CLI settings")
    }
  }

  @ViewBuilder private var trailing: some View {
    if running {
      if model.home?.cli_update?.running != true {
        SoftButton(title: "Cancel") { model.cancelConnection() }.disabled(model.busy)
      }
    } else if client.account == nil {
      SoftButton(title: "Sign in again") {
        model.beginAccountLogin(client.provider, label: name, profile: client.profile)
      }
      .disabled(connectionBlocked || model.busy)
      menu
    } else if let account = client.account {
      CreditsSwitch(model: model, provider: client.provider, account: account, label: name)
        .disabled(busyElsewhere)
      menu
    }
  }

  private var menu: some View {
    Menu {
      if client.account != nil {
        Button("Check again") { model.beginConnection(client.provider, account: client.account) }
          .disabled(connectionBlocked)
      }
      Button("Update and reconnect") {
        model.prepareCLIUpdate(client) { plan in
          modal.present { CLIUpdateConfirmation(model: model, plan: plan, close: modal.dismiss) }
        }
      }.disabled(model.home?.cli_updates_blocked?[client.provider] != nil)
      Button("Rename…", action: rename)
      Button("Show in Finder") {
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: client.profile ?? client.executable)])
      }
      if client.account != nil {
        Button("Change CLI…") {
          chooseExecutable(client.provider) { model.beginConnection(client.provider, account: client.account, executable: $0) }
        }
        .disabled(connectionBlocked)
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

  private func rename() {
    if nameHover { NSCursor.pop() }
    nameHover = false
    draft = client.label ?? ""
    nameError = nil
    renaming = true
    nameFocused = true
  }

  private func saveName() {
    let trimmed = draft.trimmingCharacters(in: .whitespacesAndNewlines)
    guard trimmed != client.label else { renaming = false; return }
    nameError = nil
    model.renameAccount(client, to: trimmed, formError: { nameError = $0 }) { renaming = false }
  }

  // The preview names every saved setting that loses this account's models.
  private func confirmRemoval(_ uses: [AccountUse]) {
    let lines = AccountUseText.lines(uses)
    let login = client.profile == nil
      ? "Your CLI stays signed in." : "\(Product.name) deletes this account's sign-in."
    let history = client.provider == "codex" && client.profile != nil
      ? "Linked Codex conversations are permanently deleted. \(Product.name) task history stays."
      : "Task history stays."
    modal.present {
      DialogCard(
        title: "Remove \(name)?",
        message: lines.isEmpty
          ? "\(login) \(history)"
          : "These settings will need a new model. \(login) \(history)",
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


// An account's caps, one booster gauge per window the provider reports.
// Every window the account reports, from the same list the sidebar reads, so a
// model's own window such as Fable 7d shows here too. A window with a saved cap
// gets the cap slider; one without, its usage alone.
private struct AccountCaps: View {
  let model: AppModel
  let provider: String
  let account: String

  private var usage: ProviderUsage? { model.activeUsage.first { $0.provider == provider && $0.account == account } }

  var body: some View {
    VStack(alignment: .leading, spacing: 2) {
      ForEach(model.accountWindows(provider: provider, account: account), id: \.window) { entry in
        CapRow(model: model, provider: provider, account: account, entry: entry)
      }
      if let usage, let seen = usage.observedMS {
        HStack(spacing: 4) {
          Text(UsageAge.text(seen)).font(Typeface.text(11)).foregroundStyle(Palette.fog)
            .help(model.usageReadHelp(usage))
          UsageRefreshButton(model: model, usages: [usage])
        }
      }
    }
    .padding(.top, 8)
  }
}

private struct CapRow: View {
  let model: AppModel
  let provider: String
  let account: String
  let entry: AccountWindow
  @State private var value: Double?

  private var over: Bool { (entry.used ?? 0) >= min(100, value ?? entry.cap ?? 100) }

  var body: some View {
    HStack(spacing: 12) {
      // A window without a known duration keeps its ID on one line.
      Text(entry.label).font(Typeface.text(12)).foregroundStyle(Palette.fog).lineLimit(1).fixedSize()
        .frame(minWidth: 56, alignment: .trailing)
      if let saved = entry.cap {
        CapSlider(
          value: Binding(get: { value ?? saved }, set: { value = $0 }), now: entry.used,
          tint: Palette.provider(provider), label: "\(ProviderDirectory.name(provider)) \(entry.label) usage cap",
          commit: save)
          .onChange(of: saved) { _, _ in value = nil }
          .disabled(model.busy || model.closing)
      } else {
        UsageGauge(
          strands: [UsageGauge.Strand(value: entry.used, cap: nil, over: over)],
          tint: Palette.provider(provider), cells: 40, height: 6
        )
        .frame(height: 6).frame(height: 30)
      }
      Text(entry.used.map { $0 >= 100 ? "Used up" : "\(Int($0.rounded()))% used" } ?? "Not read")
        .font(Typeface.text(12)).monospacedDigit().foregroundStyle(over ? Palette.red : Palette.ink)
        .frame(width: 76, alignment: .leading).frame(height: 30)
    }
  }

  private func save() {
    let proposed = value
    // Show the persisted ceiling until the request succeeds, including when
    // another request prevents this edit from being submitted.
    value = nil
    guard let proposed, proposed != entry.cap else { return }
    model.setLimits([(provider: provider, account: account, limits: [entry.window: proposed])])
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

// Which CLI settings run as the user set them and which Bremen keeps apart, with the reason.
private struct InheritanceList: View {
  let model: AppModel
  let provider: String
  var body: some View {
    let items = model.home?.connections?.first { $0.provider == provider }?.inheritance ?? []
    VStack(alignment: .leading, spacing: 6) {
      ForEach(items, id: \.item) { item in
        HStack(spacing: 8) {
          Image(systemName: item.state == .inherited ? "checkmark" : "minus")
            .font(.system(size: 9, weight: .semibold))
            .foregroundStyle(item.state == .inherited ? Palette.ink : Palette.fog).frame(width: 12)
          Text(InheritanceName.text(item.item)).font(Typeface.text(12))
            .foregroundStyle(item.state == .inherited ? Palette.ink : Palette.fog)
          Text(item.state == .inherited ? "Inherited" : "Isolated").font(Typeface.text(12))
            .foregroundStyle(Palette.fog)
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
  // After the first render, a finished step draws its check and the line to
  // the next step fills in.
  @State private var appeared = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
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
        if index > 0 {
          Rectangle().fill(Palette.rule).frame(width: 12, height: 1)
            .overlay(alignment: .leading) {
              Rectangle().fill(Palette.ink)
                .scaleEffect(x: state(steps[index - 1].0) == 1 ? 1 : 0, anchor: .leading)
            }
        }
        HStack(spacing: 5) {
          mark(step.0)
          Text(step.1).font(Typeface.text(12)).foregroundStyle(tone(step.0))
        }
      }
    }
    .animation(reduceMotion ? nil : Motion.spring, value: progress.stage)
    .onAppear { appeared = true }
    .accessibilityElement(children: .combine)
  }

  private func state(_ stage: CLIConnectionProgress.Stage) -> Int {
    if progress.failed_stage == stage { return 3 }
    if progress.stage == stage { return 2 }
    return progress.stages.contains(stage) ? 1 : 0
  }
  @ViewBuilder private func mark(_ stage: CLIConnectionProgress.Stage) -> some View {
    switch state(stage) {
    case 1: DrawnCheck(size: 10, weight: 1.6, draws: appeared).frame(width: 14)
    case 2: Spinner(size: 12).transition(.mark)
    case 3: Image(systemName: "xmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Palette.red).frame(width: 14)
    default: Circle().strokeBorder(Palette.fog, lineWidth: 1).frame(width: 7, height: 7).frame(width: 14)
    }
  }
  private func tone(_ stage: CLIConnectionProgress.Stage) -> Color {
    switch state(stage) {
    case 1, 2: Palette.ink
    case 3: Palette.red
    default: Palette.fog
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

// Off by default for each account. On, that account's CLI may use credits
// outside the subscription; API keys stay blocked and limits still apply.
private struct CreditsSwitch: View {
  let model: AppModel
  let provider: String
  let account: String
  let label: String

  private var allowed: Bool {
    model.home?.policy.allowsCredits(provider: provider, account: account) == true
  }
  private var tip: String {
    ProviderDirectory.info(provider)?.credits_tooltip ?? ""
  }

  var body: some View {
    HStack(spacing: 6) {
      Text("Extra credits").font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
      Image(systemName: "info.circle").font(.system(size: 10)).foregroundStyle(Palette.fog).tip(tip)
        .accessibilityLabel(tip)
      Toggle("", isOn: Binding(get: { allowed }, set: { model.setAccountCredits(provider, account: account, $0) }))
        .toggleStyle(SwitchStyle()).labelsHidden().disabled(model.busy)
        .accessibilityLabel("Use extra credits for \(ProviderDirectory.name(provider)) · \(label)")
    }

  }
}

// How each kind of task change reaches the user. The tasks on screen in an
// active window never notify; macOS can still turn all of them off.
private struct NotificationSettings: View {
  let model: AppModel
  let preferences: NotificationPreferences
  @State private var blocked = false
  private typealias Delivery = NotificationPreferences.Delivery
  private let deliveries: [(value: Delivery, title: String)] = [(.off, "Off"), (.silent, "Silent"), (.sound, "Sound")]

  var body: some View {
    VStack(spacing: 0) {
      row("Waiting for you", help: "Questions, approvals, usage caps and stop checks", \.response_needed)
      row("Finished", help: nil, \.completed)
      row("Stopped on an error", help: nil, \.failed)
      if blocked {
        HStack(spacing: 8) {
          Image(systemName: "bell.slash").font(.system(size: 11)).foregroundStyle(Palette.fog)
          Text("Notifications for \(Product.name) are off in macOS").font(Typeface.text(12)).foregroundStyle(Palette.fog)
          Spacer()
          SoftButton(title: "Open System Settings…") {
            NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.Notifications-Settings.extension")!)
          }
        }
        .padding(.vertical, 10)
      }
    }
    .task { await readAuthorization() }
    .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
      Task { await readAuthorization() }
    }
  }

  private func row(_ title: String, help: String?, _ key: WritableKeyPath<NotificationPreferences, Delivery>) -> some View {
    HStack(spacing: 12) {
      Text(title).font(Typeface.text(13, .medium)).foregroundStyle(Palette.black)
        .tip(help ?? "")
      Spacer(minLength: 12)
      SlidingSegments(
        options: deliveries,
        selection: Binding(
          get: { preferences[keyPath: key] },
          set: { value in
            var next = preferences
            next[keyPath: key] = value
            model.setNotifications(next)
          })
      )
      .frame(width: 210)
    }
    .padding(.horizontal, 10).frame(height: 48)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
    .accessibilityElement(children: .contain)
    .accessibilityLabel(title)
  }

  // A bare executable has no notification center; only a bundled app asks macOS.
  private func readAuthorization() async {
    guard Bundle.main.bundleIdentifier != nil else { return }
    let settings = await UNUserNotificationCenter.current().notificationSettings()
    blocked = settings.authorizationStatus == .denied
  }
}
