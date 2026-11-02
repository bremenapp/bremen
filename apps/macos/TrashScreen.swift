import SwiftUI

// The trash, the last section of the settings page. Rows carry only what the host reports: the saved title or request, when it was
// deleted, when it expires and whether cleanup is running.
struct TrashScreen: View {
  let model: AppModel
  @State private var now = Date()

  private var rows: [TrashReply.Row] { model.trash?.tasks ?? [] }
  static let policy =
    "Tasks stay in Trash for 30 days. Deleting a task keeps your project folders and branches."
  static let removed = "\(Product.name)'s history, worktrees, linked Codex conversations and task-owned Antigravity storage are permanently removed. Claude Code transcripts remain."
  static let kept = "Your project folders and branches stay. This can't be undone."

  // A section of the settings page; the page scrolls, so this does not.
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      if model.trash == nil {
        Spinner(size: 12).frame(maxWidth: .infinity).padding(.vertical, 16)
      } else if rows.isEmpty {
        Text("Trash is empty").font(Typeface.text(12.5)).foregroundStyle(Palette.fog).frame(height: 44)
      } else {
        table
      }
      if let error = model.storage?.error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .padding(.top, 8)
      }
    }
    .onAppear {
      now = Date()
      model.refreshTrash()
    }
  }

  // "12", or "50+" when only the newest page is loaded.
  static func count(_ trash: TrashReply?) -> String? {
    guard let tasks = trash?.tasks, !tasks.isEmpty else { return nil }
    return "\(tasks.count)\(tasks.count == 50 ? "+" : "")"
  }

  private var table: some View {
    VStack(spacing: 0) {
      HStack(spacing: 12) {
        Text("Task").frame(maxWidth: .infinity, alignment: .leading)
        Text("Deleted").frame(width: 96, alignment: .leading)
        Text("Remaining").frame(width: 72, alignment: .trailing)
        Color.clear.frame(width: 104)
      }
      .font(Typeface.text(12)).foregroundStyle(Palette.fog).frame(height: 24)
      ForEach(rows) { row in TrashRow(model: model, row: row, now: now) }
      if model.trash?.tasks.count == 50, let last = rows.last {
        Button("Show older tasks") { model.refreshTrash(before: last.task.id) }
          .buttonStyle(.tactile(.ghost)).font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.top, 12)
      }
    }
  }
}

private struct TrashRow: View {
  let model: AppModel
  @Environment(ModalCenter.self) private var modal
  let row: TrashReply.Row
  let now: Date

  private var daysLeft: Int {
    let left = Double(row.expires_ms) / 1000 - now.timeIntervalSince1970
    return max(0, Int((left / 86_400).rounded(.up)))
  }
  private var expired: Bool { Double(row.expires_ms) / 1000 <= now.timeIntervalSince1970 }

  var body: some View {
    HStack(spacing: 12) {
      Text(row.title ?? row.task.request.taskTitle).font(Typeface.text(13)).foregroundStyle(Palette.ink).lineLimit(1)
        .frame(maxWidth: .infinity, alignment: .leading).tip(row.title ?? row.task.request)
      Text(Stamp.day.string(from: Date(timeIntervalSince1970: Double(row.deleted_ms) / 1000)))
        .font(Typeface.text(12.5)).foregroundStyle(Palette.quiet).frame(width: 96, alignment: .leading)
      Group {
        if row.purging {
          Text("Removing").foregroundStyle(Palette.fog)
        } else if expired {
          Text("Removing soon").foregroundStyle(Palette.red)
        } else {
          Text("\(daysLeft)d").foregroundStyle(daysLeft <= 7 ? Palette.red : Palette.quiet)
        }
      }
      .font(Typeface.text(12.5)).monospacedDigit().frame(width: 72, alignment: .trailing)
      HStack(spacing: 16) {
        Button("Restore") { model.restoreTask(row.task.id) }.font(Typeface.text(13, .medium)).foregroundStyle(Palette.ink)
          .disabled(model.busy || model.closing || row.purging || expired)
        Button("Delete") {
          modal.confirm(title: "Delete the task permanently?", message: TrashScreen.removed + " " + TrashScreen.kept, action: "Delete") {
            model.deleteTrashed(row.task.id)
          }
        }
        .font(Typeface.text(13)).foregroundStyle(Palette.fog).disabled(model.busy || model.closing || row.removing)
      }
      .buttonStyle(.tactile(.ghost)).frame(width: 104, alignment: .trailing)
    }
    .frame(height: 40)
    .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
  }
}
