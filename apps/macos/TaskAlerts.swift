import Foundation

// Which task changes deserve a macOS notification: the task now waits for the
// user, has finished, or stopped on an error. A task the window is showing to
// an active app is left alone, and the first look at a task never notifies.
struct TaskAlerts {
  struct Alert: Equatable {
    let task: Int64
    let title: String
    let body: String
    // Waiting on the user is worth a sound; finishing is not.
    let urgent: Bool
  }
  private var seen: [Int64: String] = [:]

  mutating func update(_ rows: [TaskRow], showing: Int64?, active: Bool) -> [Alert] {
    var next: [Int64: String] = [:]
    var alerts: [Alert] = []
    for row in rows {
      let key = Self.key(row.status)
      next[row.id] = key
      guard let before = seen[row.id], before != key, let status = row.status,
        let body = Self.body(status), !(active && showing == row.id)
      else { continue }
      let title = row.request.split(separator: "\n").first.map(String.init) ?? row.request
      alerts.append(Alert(task: row.id, title: title, body: body, urgent: status.kind == .responseNeeded))
    }
    // Rows can come and go with paging; one that leaves is forgotten, not alerted.
    seen = next
    return alerts
  }

  static func body(_ status: TaskStatus) -> String? {
    switch (status.kind, status.reason) {
    case (.responseNeeded, .question):
      status.detail.map { "Question: " + $0.replacingOccurrences(of: "\n", with: " ") } ?? "The Lead has a question"
    case (.responseNeeded, .approval): "Waiting for your approval"
    case (.responseNeeded, .limit): "Reached a usage cap. Choose how to continue"
    case (.responseNeeded, _): "Confirm the previous run stopped"
    case (.done, .pullRequestOpen): "Finished with a pull request"
    case (.done, _): "Finished"
    case (.stopped, .error): "Stopped on an error"
    default: nil
    }
  }

  private static func key(_ status: TaskStatus?) -> String {
    guard let status else { return "none" }
    return "\(status.kind)|\(status.reason.map { "\($0)" } ?? "")|\(status.detail ?? "")"
  }
}
