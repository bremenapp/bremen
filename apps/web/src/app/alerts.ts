// Which task changes deserve a macOS notification: the task now waits for the
// user, has finished, or stopped on an error. A task the window is showing to
// an active app is left alone, and the first look at a task never notifies.
import type { NotificationPreferences, TaskNotificationState, TaskStatus } from "../native/types";
import { taskTitle } from "./text";

export interface Alert {
  readonly task: number;
  readonly title: string;
  readonly body: string;
  readonly sound: boolean;
}
type Delivery = NotificationPreferences["completed"];

export class TaskAlerts {
  private seen = new Map<number, string>();
  private previousPreferences: NotificationPreferences | null = null;

  update(
    rows: readonly TaskNotificationState[], preferences: NotificationPreferences, showing: number | null, active: boolean,
  ): Alert[] {
    const next = new Map<number, string>();
    const alerts: Alert[] = [];
    for (const row of rows) {
      const key = TaskAlerts.key(row.status);
      next.set(row.id, key);
      const before = this.seen.get(row.id);
      const status = row.status;
      if (before === undefined || before === key || !status) continue;
      const body = TaskAlerts.body(status) ?? TaskAlerts.resumed(before, status);
      if (body === null || (active && showing === row.id)) continue;
      const delivery = TaskAlerts.delivery(status, preferences);
      // Advance the baseline while muted and when enabling a category. A change
      // may have happened while muted before the previous Home refresh reached us.
      if (delivery === "off") continue;
      if (this.previousPreferences && TaskAlerts.delivery(status, this.previousPreferences) === "off") continue;
      alerts.push({ task: row.id, title: row.title ?? taskTitle(row.request), body, sound: delivery === "sound" });
    }
    // Only trash/removal drops a task; restoring it establishes a fresh baseline.
    this.seen = next;
    this.previousPreferences = preferences;
    return alerts;
  }

  private static delivery(status: TaskStatus, preferences: NotificationPreferences): Delivery {
    switch (status.kind) {
      case "response_needed": case "waiting": case "running": return preferences.response_needed;
      case "done": return preferences.completed;
      default: return preferences.failed;
    }
  }

  static body(status: TaskStatus): string | null {
    const { kind, reason } = status;
    if (kind === "response_needed") {
      switch (reason) {
        case "question": return status.detail ? "Question: " + status.detail.replaceAll("\n", " ") : "The Lead has a question";
        case "approval": return "Waiting for your approval";
        case "limit": return "Reached a usage cap. Choose how to continue";
        case "workspace_changed": return "Review the changed files and choose Use current files";
        case "queued": return "Queued messages are ready. Choose Resume.";
        default: return "Confirm the previous run stopped";
      }
    }
    if (kind === "done") return reason === "pull_request_open" ? "Finished with a pull request" : "Finished";
    if (kind === "stopped" && reason === "error") return "Stopped on an error";
    if (kind === "waiting") {
      if (status.resets_ms == null) return "Reached a usage limit. Continues after the reset";
      const date = new Date(status.resets_ms);
      const time = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
      return `Reached a usage limit. Continues after the ${time} reset`;
    }
    return null;
  }
  // A wait for the reset that ended with the task running again.
  private static resumed(before: string, status: TaskStatus): string | null {
    return before.startsWith("waiting|") && status.kind === "running" ? "Continued after the usage reset" : null;
  }
  private static key(status: TaskStatus | null): string {
    if (!status) return "none";
    return `${status.kind}|${status.reason ?? ""}|${status.detail ?? ""}`;
  }
}
