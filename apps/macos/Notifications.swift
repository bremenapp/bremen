import AppKit
import UserNotifications

// Posts TaskAlerts as macOS notifications and opens the task when one is clicked.
// App preferences choose categories and sound; macOS controls delivery permission.
@MainActor final class TaskNotifier: NSObject, UNUserNotificationCenterDelegate {
  private var alerts = TaskAlerts()
  private var asked = false
  var open: (Int64) -> Void = { _ in }

  // A bare executable has no bundle, and the center refuses to exist without one.
  private var center: UNUserNotificationCenter? {
    Bundle.main.bundleIdentifier == nil ? nil : UNUserNotificationCenter.current()
  }

  func start() { center?.delegate = self }

  func observe(_ rows: [TaskNotificationState], preferences: NotificationPreferences, showing: Int64?) {
    guard let center else { return }
    // Ask once the user has work to hear about, not on an empty first run.
    if !asked, !rows.isEmpty, preferences.enabled {
      asked = true
      center.requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }
    if NSApp.isActive, let showing {
      center.removeDeliveredNotifications(withIdentifiers: [Self.identifier(showing)])
    }
    for alert in alerts.update(rows, preferences: preferences, showing: showing, active: NSApp.isActive) {
      let content = UNMutableNotificationContent()
      content.title = alert.title
      content.body = alert.body
      content.sound = alert.sound ? .default : nil
      content.threadIdentifier = Self.identifier(alert.task)
      content.userInfo = ["task": alert.task]
      // One notification per task: a newer state replaces the last.
      center.add(UNNotificationRequest(identifier: Self.identifier(alert.task), content: content, trigger: nil))
    }
  }

  private static func identifier(_ task: Int64) -> String { "task-\(task)" }

  // While the app is in front, other tasks' changes still show as banners.
  nonisolated func userNotificationCenter(
    _ center: UNUserNotificationCenter, willPresent notification: UNNotification
  ) async -> UNNotificationPresentationOptions {
    [.banner, .list, .sound]
  }

  nonisolated func userNotificationCenter(
    _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
  ) async {
    guard let task = response.notification.request.content.userInfo["task"] as? Int64 else { return }
    await MainActor.run { open(task) }
  }
}
