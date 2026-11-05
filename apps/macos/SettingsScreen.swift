import AppKit
import SwiftUI

// Accounts, and the tasks taken out of the sidebar.
struct SettingsScreen: View {
  let model: AppModel
  @Environment(ModalCenter.self) private var modal
  @State private var list = List.archive
  private enum List { case archive, trash }
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 0) {
        Text("Settings").font(Typeface.text(20, .semibold)).foregroundStyle(Palette.ink).padding(.bottom, 29)
        Text("Accounts").font(Typeface.text(13, .semibold)).foregroundStyle(Palette.ink).padding(.bottom, 6)
        AccountRow(model: model, provider: "claude")
        AccountRow(model: model, provider: "codex")
        // Product decision: one switch below Accounts, without a description.
        Toggle("Use my Claude Code plugins, skills, and MCP servers for tasks", isOn: Binding(
          get: { model.home?.task_execution.inherit_cli_extensions ?? true },
          set: { model.setTaskExtensions($0) }
        ))
        .toggleStyle(.switch).font(Typeface.text(13)).foregroundStyle(Palette.ink)
        .padding(.top, 14).disabled(model.busy || model.home == nil)
        HStack {
          SlidingSegments(options: [(List.archive, "Archive"), (List.trash, "Trash")], selection: $list).frame(width: 126)
          Spacer()
          if list == .trash && model.trash?.tasks.isEmpty == false {
            Button("Empty Trash") {
              modal.confirm(title: "Empty Trash?", message: TrashScreen.removed + " " + TrashScreen.kept, action: "Empty Trash") {
                model.deleteTrashed()
              }
            }
            .buttonStyle(.tactile(.ghost)).font(Typeface.text(13, .medium)).foregroundStyle(Palette.ink)
          }
        }
        .padding(.top, 26).padding(.bottom, 8)
        if list == .trash { TrashScreen(model: model) } else { archive }
        if let error = model.error { ErrorLine(text: error, opensSettings: model.errorOpensSettings) { model.error = nil }.padding(.top, 12) }
      }
      .padding(.top, 41).padding(.bottom, 40).frame(maxWidth: 720, alignment: .leading).padding(.horizontal, 28).frame(maxWidth: .infinity)
    }
    .background(Palette.sheet)
    .background(alignment: .top) { TitlebarBackground().frame(height: 24) }
    .onAppear { model.refreshArchive(); model.refreshTrash() }
  }
  @ViewBuilder private var archive: some View {
    if let tasks = model.archive?.tasks, !tasks.isEmpty {
      Text("Task").font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(height: 24)
      ForEach(tasks) { task in
        HStack(spacing: 16) {
          Text(task.title ?? task.request.taskTitle).font(Typeface.text(13)).foregroundStyle(Palette.ink).lineLimit(1)
          Spacer()
          Button("Restore") { model.archiveTask(task.id, archived: false) }
            .font(Typeface.text(13, .medium)).foregroundStyle(Palette.ink)
          Button("Move to Trash") { model.trashTask(task.id) }.font(Typeface.text(13)).foregroundStyle(Palette.fog)
        }
        .buttonStyle(.tactile(.ghost)).frame(height: 40)
        .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
      }
    } else {
      Text("Archive is empty").font(Typeface.text(13)).foregroundStyle(Palette.fog).frame(height: 44)
    }
  }
}

private struct AccountRow: View {
  @Environment(ModalCenter.self) private var modal
  let model: AppModel
  let provider: String
  private var client: ClientConfiguration? { model.home?.clients.first { $0.provider == provider } }
  private var usage: ProviderUsage? { model.activeUsage.first { $0.provider == ProviderDirectory.usage(provider) } }
  private var connecting: Bool { model.home?.connection?.provider == provider && model.home?.connection?.running == true }
  var body: some View {
    HStack(spacing: 10) {
      ProviderMark(provider: ProviderDirectory.usage(provider), size: 7).padding(.trailing, 7)
      Text(ProviderDirectory.name(ProviderDirectory.usage(provider))).font(Typeface.text(13.5)).foregroundStyle(Palette.ink)
      if let email = client?.account_email { Text(email).font(Typeface.text(12.5)).foregroundStyle(Palette.quiet).lineLimit(1) }
      if let plan = usage?.plan { Text(plan.capitalized).font(Typeface.text(12.5)).foregroundStyle(Palette.fog) }
      Spacer()
      if connecting {
        Spinner(size: 11)
        Text("Connecting").font(Typeface.text(12.5)).foregroundStyle(Palette.quiet)
      } else if let client, client.account != nil {
        Image(systemName: "checkmark").font(.system(size: 10, weight: .semibold)).foregroundStyle(Palette.brass)
        Text("Connected").font(Typeface.text(12.5)).foregroundStyle(Palette.quiet)
        Button("Disconnect") { disconnect(client) }
          .buttonStyle(.tactile(.ghost)).font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
          .padding(.leading, 6).disabled(model.busy)
      } else {
        Button(client == nil ? "Connect" : "Reconnect") { model.beginConnection(provider) }
          .buttonStyle(.tactile(.ghost)).font(Typeface.text(13, .medium)).foregroundStyle(Palette.ink)
          .disabled(model.busy || model.home?.connection?.running == true)
      }
    }
    .frame(height: 42)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
  }
  // The core first lists the roles that would lose their model; removal echoes
  // that list. The CLI itself stays signed in.
  private func disconnect(_ client: ClientConfiguration) {
    let name = ProviderDirectory.name(ProviderDirectory.usage(provider))
    model.removeAccount(client) { uses in
      let roles = uses.map { use in switch use { case .roleModel(_, let name, _): name } }
      modal.confirm(
        title: "Disconnect \(name)?",
        message: roles.isEmpty
          ? "\(Product.name) forgets this account. You stay signed in to the \(name) CLI."
          : "Roles that use it lose their model: \(roles.joined(separator: ", ")). You stay signed in to the \(name) CLI.",
        action: "Disconnect"
      ) { model.removeAccount(client, confirmed: uses) }
    }
  }
}
