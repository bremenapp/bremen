import Observation
import SwiftUI

// Only the open role conversation reads immutable call snapshots and patches.
// Task changes stay in AppModel.changes; this cache never replaces that list.
@Observable final class AttemptFiles {
  var snapshots: AttemptSnapshotsReply?
  var diff: AttemptDiffReply?
  var error: String?
  var loading = false
  private var request = UUID()

  var showsChanges: Bool {
    guard let snapshots, !snapshots.running, snapshots.writes_workspace else { return false }
    return snapshots.start?.workspace_snapshot != nil || snapshots.end?.workspace_snapshot != nil
  }
  var canRewind: Bool { snapshots?.start?.workspace_snapshot?.commit != nil }
  var reason: String? {
    guard showsChanges, let snapshots else { return nil }
    if let error { return error }
    if let error = snapshots.start?.workspace_snapshot?.error ?? snapshots.end?.workspace_snapshot?.error { return error }
    if snapshots.start?.workspace_snapshot?.commit == nil { return "This call has no start snapshot." }
    if snapshots.end?.workspace_snapshot?.commit == nil { return "This call has no end snapshot." }
    return nil
  }
  func load(model: AppModel, attempt: Int64) {
    guard let task = model.selected, let control = model.control else { return }
    let token = UUID()
    request = token
    loading = true
    error = nil
    if snapshots?.attempt_id != attempt { snapshots = nil; diff = nil }
    model.native.call(NativeRequests.AttemptSnapshots(task_id: task, session: control.session, attempt_id: attempt)) { [weak self, weak model] result in
      guard let self, let model, self.request == token, model.selected == task, model.control?.session == control.session else { return }
      self.loading = false
      switch result {
      case .failure(let failure): self.error = failure.message
      case .success(let value):
        self.snapshots = value
        guard self.showsChanges && self.reason == nil else { self.diff = nil; return }
        if self.diff?.start_commit == value.start?.workspace_snapshot?.commit,
          self.diff?.end_commit == value.end?.workspace_snapshot?.commit { return }
        self.loading = true
        model.native.call(NativeRequests.AttemptDiff(task_id: task, session: control.session, attempt_id: attempt)) { [weak self, weak model] result in
          guard let self, let model, self.request == token, model.selected == task, model.control?.session == control.session else { return }
          self.loading = false
          switch result {
          case .success(let diff): self.diff = diff
          case .failure(let failure): self.error = failure.message
          }
        }
      }
    }
  }
}

struct AttemptFilesView: View {
  let files: AttemptFiles
  let open: (FileChange) -> Void
  var body: some View {
    if files.showsChanges {
      VStack(alignment: .leading, spacing: 0) {
        if let reason = files.reason {
          Text(files.error == nil ? "Changes not recorded" : "Couldn't load changes")
            .font(Typeface.text(12.5)).foregroundStyle(Palette.fog).tip(reason)
        } else if let diff = files.diff {
          if diff.files.isEmpty {
            Text("No changed files").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
          }
          ForEach(diff.files, id: \.path) { file in FileRow(file: file) { open(file) } }
        } else if files.loading {
          Text("Loading changes…").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
        }
      }
    }
  }
}

struct WorkspaceRestoreLine: View {
  let model: AppModel
  var body: some View {
    if model.restoringFiles || model.rewindFailure != nil || model.workspaceRestoreNotice != nil {
      HStack(spacing: 10) {
        if model.restoringFiles {
          ProgressView().controlSize(.mini)
          Text("Restoring files…")
        } else if let failure = model.rewindFailure {
          Text("Couldn't rewind files before \(failure.role)'s call").tip(failure.message)
          Button(failure.undo == nil ? "Try again" : "Undo") { model.recoverFiles() }.disabled(!model.canRestoreFiles)
        } else if let status = model.workspaceRestoreNotice {
          Text(status.text).tip(status.snapshot?.error ?? (status.failed ? "File restoration did not finish. Recover before continuing." : "Model conversations are unchanged."))
          if let action = status.action, model.control?.running != true {
            Button(action) { model.recoverFiles() }.disabled(!model.canRestoreFiles)
          }
        }
      }
      .font(Typeface.text(12.5)).foregroundStyle(Palette.quiet).buttonStyle(.plain)
      .frame(maxWidth: .infinity, alignment: .leading)
    }
  }
}
