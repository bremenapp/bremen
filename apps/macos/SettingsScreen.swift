import AppKit
import SwiftUI

enum SettingsPage: String, CaseIterable { case providers, roles, trash }

struct SettingsScreen: View {
  let model: AppModel
  var page: SettingsPage = .providers
  @Environment(ModalCenter.self) private var modal
  @State private var trashed = false
  var body: some View {
    VStack(spacing: 0) {
      ScreenBar {
        Text("Settings").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        Spacer()
      }
      ScrollView {
        VStack(alignment: .leading, spacing: 28) {
          Text("Accounts").font(Typeface.text(22, .semibold)).foregroundStyle(Palette.black)
          ProvidersList(model: model)
          HStack(spacing: 20) {
            Button("Archive") { trashed = false }
              .foregroundStyle(trashed ? Palette.fog : Palette.black)
            Button("Trash") { trashed = true }
              .foregroundStyle(trashed ? Palette.black : Palette.fog)
            Spacer()
            if trashed && model.trash?.tasks.isEmpty == false {
              Button("Empty Trash") {
                modal.confirm(title: "Empty Trash?", message: TrashScreen.removed + " " + TrashScreen.kept,
                  action: "Empty Trash") { model.deleteTrashed() }
              }.font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
            }
          }.buttonStyle(.tactile(.ghost)).font(Typeface.text(15, .semibold)).padding(.top, 24)
          if trashed {
            TrashScreen(model: model)
          } else {
            VStack(spacing: 0) {
              HStack {
                Text("Task")
                Spacer()
                Text("Actions")
              }.font(Typeface.text(11.5)).foregroundStyle(Palette.fog).padding(.bottom, 10)
              Divider().overlay(Palette.rule)
              ForEach(model.archive?.tasks ?? []) { task in
                HStack(spacing: 16) {
                  Text(task.title ?? task.request.taskTitle).font(Typeface.text(13)).foregroundStyle(Palette.ink).lineLimit(1)
                  Spacer()
                  Button("Restore") { model.archiveTask(task.id, archived: false) }
                  Button("Move to Trash") { modal.confirmTrash(task.id, model: model) }
                }.buttonStyle(.tactile(.ghost)).font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(height: 44)
              }
              if model.archive?.tasks.isEmpty == true {
                Text("Archive is empty").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
                  .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 16)
              }
            }
          }
          if let error = model.error { ErrorLine(text: error, opensSettings: model.errorOpensSettings) { model.error = nil } }
        }.padding(36).frame(maxWidth: 880, alignment: .leading).frame(maxWidth: .infinity)
      }
    }.background(Palette.sheet).onAppear {
      trashed = page == .trash; model.refreshArchive(); model.refreshTrash()
    }
  }
}
struct ProvidersList: View {
  let model: AppModel
  var body: some View {
    VStack(spacing: 0) {
      AccountConnectionRow(model: model, provider: "claude")
      AccountConnectionRow(model: model, provider: "codex")
    }
  }
}
private struct AccountConnectionRow: View {
  let model: AppModel
  let provider: String
  private var client: ClientConfiguration? { model.home?.clients.first { $0.provider == provider } }
  private var usage: ProviderUsage? { model.activeUsage.first { $0.provider == ProviderDirectory.usage(provider) } }
  private var connecting: Bool { model.home?.connection?.provider == provider && model.home?.connection?.running == true }
  var body: some View {
    VStack(spacing: 0) {
      HStack(spacing: 14) {
        ProviderMark(provider: ProviderDirectory.usage(provider), size: 9)
        Text(provider == "claude" ? "Claude" : "Codex").font(Typeface.text(14, .semibold)).frame(width: 100, alignment: .leading)
        VStack(alignment: .leading, spacing: 4) {
          Text(client?.account ?? "CLI login required").font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
          if let plan = usage?.plan { Text(plan).font(Typeface.text(11.5)).foregroundStyle(Palette.fog) }
        }
        Spacer()
        Text(connecting ? "Connecting…" : client?.account == nil ? "Disconnected" : "Connected")
          .font(Typeface.text(12)).foregroundStyle(Palette.fog)
        Button(client == nil ? "Connect" : "Reconnect") { model.beginConnection(provider) }
          .buttonStyle(.tactile(.ghost)).font(Typeface.text(12.5, .medium))
          .disabled(model.busy || model.home?.connection?.running == true)
      }.foregroundStyle(Palette.black).frame(height: 72)
      Divider().overlay(Palette.rule)
    }
  }
}
