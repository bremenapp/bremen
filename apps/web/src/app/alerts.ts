// Which task changes deserve a macOS notification: the task now waits for the
// user, has finished, or stopped on an error. The title is the task's name and
// the body says what its card says first. A task the window is showing to
// an active app posts none; its finish or error is `shown`, for VoiceOver to
// hear, and its questions are left to the sheet that asks them. The first look
// at a task never notifies.
import type { HomeReply, NotificationPreferences, TaskNotificationState, TaskStatus } from "../native/types";
import type { MenuBarTask, MenuBarTasks, Sound } from "../native/host";
import { rowTitle, STATUS_LABEL, statusLabel } from "./text";

export interface Alert {
  readonly task: number;
  readonly title: string;
  readonly body: string;
  readonly sound: Sound | null;
  readonly shown?: true;
}
type Delivery = NotificationPreferences["completed"];

export class TaskAlerts {
  private seen = new Map<number, string>();
  private previousPreferences: NotificationPreferences | null = null;

  update(
    rows: readonly TaskNotificationState[], preferences: NotificationPreferences, showing: readonly number[], active: boolean,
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
      if (body === null) continue;
      if (active && showing.includes(row.id)) {
        if (status.kind !== "response_needed") alerts.push({ task: row.id, title: rowTitle(row), body, sound: null, shown: true });
        continue;
      }
      const delivery = TaskAlerts.delivery(status, preferences);
      // Advance the baseline while muted and when enabling a category. A change
      // may have happened while muted before the previous Home refresh reached us.
      if (delivery === "off") continue;
      if (this.previousPreferences && TaskAlerts.delivery(status, this.previousPreferences) === "off") continue;
      alerts.push({ task: row.id, title: rowTitle(row), body, sound: TaskAlerts.sound(status, delivery) });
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

  // A finish rings done; a task that needs the user, its error included, turn.
  private static sound(status: TaskStatus, delivery: Delivery): Sound | null {
    if (delivery !== "sound") return null;
    return status.kind === "done" ? "done" : "turn";
  }

  static body(status: TaskStatus): string | null {
    const { kind, reason } = status;
    if (kind === "response_needed") {
      switch (reason) {
        case "question": return status.detail ? "Lead asks: " + status.detail.replaceAll("\n", " ") : "Lead has a question";
        case "role_paused": return "Paused while you talk with a role";
        case "approval": return "Waiting for your approval";
        case "limit": return "Hit a usage limit";
        case "closed": return "Stopped when Bremen quit";
        case "signed_out": return "Sign in again to continue";
        case "workspace_changed": return "Files changed outside this task";
        case "queued": return "Queued messages are waiting";
        default: return "Confirm the previous run stopped";
      }
    }
    if (kind === "done") return reason === "pull_request_open" ? "Done · Pull request open" : "Done";
    if (kind === "stopped" && reason === "error") return status.label ? STATUS_LABEL[status.label].title : "Stopped on an error";
    if (kind === "waiting") {
      if (status.resets_ms == null) return "Hit a usage limit · Resumes after the reset";
      const date = new Date(status.resets_ms);
      const time = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
      return `Hit a usage limit · Resumes at ${time}`;
    }
    return null;
  }
  // A wait for the reset that ended with the task running again.
  private static resumed(before: string, status: TaskStatus): string | null {
    return before.startsWith("waiting|") && status.kind === "running" ? "Continued after the usage reset" : null;
  }
  private static key(status: TaskStatus | null): string {
    if (!status) return "none";
    return `${status.kind}|${status.reason ?? ""}|${status.label ?? ""}|${status.detail ?? ""}`;
  }
}

// The menu bar item's lists across every task, newest first. Waiting tasks are
// the ones the Dock badge counts; their detail is why they wait. A running
// task's detail is the newest role at work and for how long, when this page of
// Home has it.
export function menuBarTasks(home: HomeReply, now: number): MenuBarTasks {
  const rows = (...kinds: TaskStatus["kind"][]) => home.notification_tasks
    .filter((row) => row.status !== null && kinds.includes(row.status.kind));
  const waiting = rows("response_needed", "stopped").map((row): MenuBarTask => ({
    id: row.id, title: rowTitle(row), detail: statusLabel(row.status),
    mark: row.status?.kind === "response_needed" ? "turn" : row.status?.reason === "error" ? "error" : "pause",
  }));
  const running = rows("running", "stopping").map((row): MenuBarTask => {
    const role = home.working_roles?.[String(row.id)]?.at(-1);
    const minutes = role ? Math.max(1, Math.round((now - role.started_ms) / 60_000)) : 0;
    const detail = role?.role ? `${role.role.name} · ${minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h ${minutes % 60}m`}` : statusLabel(row.status);
    return { id: row.id, title: rowTitle(row), mark: "arc", detail };
  });
  return { waiting, running };
}
