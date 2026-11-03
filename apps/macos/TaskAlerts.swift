import Foundation

// Which task changes deserve a macOS notification: the task now waits for the
// user, has finished, or stopped on an error. A task the window is showing to
// an active app is left alone, and the first look at a task never notifies.
struct TaskAlerts {
  struct Alert: Equatable {
    let task: Int64
    let title: String
    let body: String
    let sound: Bool
  }
  private var seen: [Int64: String] = [:]
  private var previousPreferences: NotificationPreferences?

  mutating func update(
    _ rows: [TaskNotificationState], preferences: NotificationPreferences, showing: Int64?, active: Bool
  ) -> [Alert] {
    defer { previousPreferences = preferences }
    var next: [Int64: String] = [:]
    var alerts: [Alert] = []
    for row in rows {
      let key = Self.key(row.status)
      next[row.id] = key
      guard let before = seen[row.id], before != key, let status = row.status,
        let body = Self.body(status) ?? Self.resumed(from: before, status),
        !(active && showing == row.id)
      else { continue }
      let delivery = Self.delivery(status, preferences)
      // Advance the baseline while muted and when enabling a category. A change
      // may have happened while muted before the previous Home refresh reached us.
      guard delivery != .off,
        previousPreferences.map({ Self.delivery(status, $0) != .off }) ?? true
      else { continue }
      let title = row.title ?? row.request.taskTitle
      alerts.append(Alert(task: row.id, title: title, body: body, sound: delivery == .sound))
    }
    // Only trash/removal drops a task; restoring it establishes a fresh baseline.
    seen = next
    return alerts
  }

  private static func delivery(_ status: TaskStatus, _ preferences: NotificationPreferences) -> NotificationPreferences.Delivery {
    switch status.kind {
    case .responseNeeded, .waiting, .running: preferences.response_needed
    case .done: preferences.completed
    default: preferences.failed
    }
  }

  static func body(_ status: TaskStatus) -> String? {
    switch (status.kind, status.reason) {
    case (.responseNeeded, .question):
      status.detail.map { "Question: " + $0.replacingOccurrences(of: "\n", with: " ") } ?? "The Lead has a question"
    case (.responseNeeded, .approval): "Waiting for your approval"
    case (.responseNeeded, .limit): "Reached a usage cap. Choose how to continue"
    case (.responseNeeded, .workspaceChanged): "Review the changed files and choose Use current files"
    case (.responseNeeded, .queued): "Queued messages are ready. Choose Resume."
    case (.responseNeeded, _): "Confirm the previous run stopped"
    case (.done, .pullRequestOpen): "Finished with a pull request"
    case (.done, _): "Finished"
    case (.stopped, .error): "Stopped on an error"
    case (.waiting, _):
      status.resets_ms.map {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US")
        formatter.dateFormat = "HH:mm"
        let time = formatter.string(from: Date(timeIntervalSince1970: Double($0) / 1000))
        return "Reached a usage limit. Continues after the \(time) reset"
      }
        ?? "Reached a usage limit. Continues after the reset"
    default: nil
    }
  }
  // A wait for the reset that ended with the task running again.
  private static func resumed(from before: String, _ status: TaskStatus) -> String? {
    before.hasPrefix("\(TaskStatus.Kind.waiting)|") && status.kind == .running
      ? "Continued after the usage reset" : nil
  }

  private static func key(_ status: TaskStatus?) -> String {
    guard let status else { return "none" }
    return "\(status.kind)|\(status.reason.map { "\($0)" } ?? "")|\(status.detail ?? "")"
  }
}
