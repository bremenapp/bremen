// Which task changes deserve a macOS notification (E65): the task now waits for
// the user, has finished, or stopped on an error; running again never does. The
// title is the task's name and the body says what its card says first; the
// task's records (`recorded`) name who asks, the PR and tests, or the role that
// failed. Tasks stopped by the same usage limit cause (provider, account and
// window) share one alert, "Codex hit its 5-hour limit", that opens the first of
// them; the cause alerts again only after no task waits on it. A task the
// window is showing to an active app posts none; its finish or error is
// `shown`, for VoiceOver to hear, and its questions and limits are left to the
// sheet that asks them. The first look at a task never notifies.
import type { HomeReply, NotificationPreferences, TaskNotificationState, TaskRecap, TaskStatus } from "../native/types";
import type { MenuBarTask, MenuBarTasks, Sound } from "../native/host";
import { stamp } from "./format";
import { failedLine, resultParts, rowTitle, STATUS_LABEL, statusLabel } from "./text";

export interface Alert {
  readonly task: number;
  readonly title: string;
  readonly body: string;
  readonly sound: Sound | null;
  readonly shown?: true;
  readonly recapStatus?: TaskStatus;
}
type Delivery = NotificationPreferences["completed"];

export class TaskAlerts {
  private seen = new Map<number, string>();
  // Only alerts waiting for a recap can outlive the state that raised them.
  private pending = new Map<number, Alert>();

  viewed(ids: readonly number[]): void {
    for (const id of ids) if (!this.pending.get(id)?.shown) this.pending.delete(id);
  }

  // A task can be renamed or muted while its records are loading.
  take(alert: Alert, home: HomeReply | null): Alert | null {
    if (!home || !alert.recapStatus || this.pending.get(alert.task) !== alert) return null;
    this.pending.delete(alert.task);
    const row = home.notification_tasks.find(task => task.id === alert.task);
    if (!row) return null;
    const delivery = TaskAlerts.delivery(alert.recapStatus, home.notifications);
    return { ...alert, title: rowTitle(row), sound: alert.shown ? null : TaskAlerts.sound(alert.recapStatus, delivery) };
  }

  // Limit causes some task waited on at the previous look.
  private causes = new Set<string>();
  private previousPreferences: NotificationPreferences | null = null;

  // `providerName` turns a provider id into the name the user knows.
  constructor(private readonly providerName: (provider: string) => string = (provider) => provider) {}

  update(
    rows: readonly TaskNotificationState[], preferences: NotificationPreferences, showing: readonly number[], active: boolean,
  ): Alert[] {
    const next = new Map<number, string>();
    const alerts: Alert[] = [];
    const limited = new Map<string, TaskNotificationState[]>();
    for (const row of rows) {
      const cause = TaskAlerts.cause(row);
      if (cause === null) continue;
      const group = limited.get(cause);
      if (group) group.push(row);
      else limited.set(cause, [row]);
    }
    const alerted = new Set<string>();
    for (const row of rows) {
      const cause = TaskAlerts.cause(row);
      const key = cause ?? TaskAlerts.key(row.status ?? null);
      next.set(row.id, key);
      const before = this.seen.get(row.id);
      const status = row.status;
      if (before === undefined || before === key || !status) continue;
      if (cause !== null) {
        if (this.causes.has(cause) || alerted.has(cause)) continue;
        alerted.add(cause);
        const alert = this.limitAlert(limited.get(cause) ?? [row], preferences, showing, active);
        if (alert) alerts.push(alert);
        continue;
      }
      const body = TaskAlerts.body(status);
      if (body === null) continue;
      const shown = active && showing.includes(row.id);
      if (shown && status.kind === "response_needed") continue;
      const delivery = TaskAlerts.delivery(status, preferences);
      // Advance the baseline while muted and when enabling a category. A change
      // may have happened while muted before the previous Home refresh reached us.
      if (!shown && delivery === "off") continue;
      if (!shown && this.previousPreferences && TaskAlerts.delivery(status, this.previousPreferences) === "off") continue;
      alerts.push({
        task: row.id, title: rowTitle(row), body,
        ...(shown ? { shown: true, sound: null } as const : { sound: TaskAlerts.sound(status, delivery) }),
        ...(TaskAlerts.readsRecords(status) ? { recapStatus: status } : {}),
      });
    }
    for (const [id, alert] of this.pending) {
      const status = alert.recapStatus!;
      if (next.get(id) !== TaskAlerts.key(status) || (!alert.shown && TaskAlerts.delivery(status, preferences) === "off")) {
        this.pending.delete(id);
      }
    }
    for (const alert of alerts) if (alert.recapStatus) this.pending.set(alert.task, alert);
    // Only trash/removal drops a task; restoring it establishes a fresh baseline.
    this.seen = next;
    this.causes = new Set(limited.keys());
    this.previousPreferences = preferences;
    return alerts;
  }

  // One alert for the tasks a limit cause stopped, opening the first of them;
  // none while an active app shows one of them, whose sheet asks.
  private limitAlert(
    tasks: readonly TaskNotificationState[], preferences: NotificationPreferences, showing: readonly number[], active: boolean,
  ): Alert | null {
    const first = tasks.reduce((oldest, task) => task.id < oldest.id ? task : oldest);
    if (!first?.status || !first.limit || (active && tasks.some((t) => showing.includes(t.id)))) return null;
    const delivery = TaskAlerts.delivery(first.status, preferences);
    if (delivery === "off") return null;
    if (this.previousPreferences && TaskAlerts.delivery(first.status, this.previousPreferences) === "off") return null;
    const resets = tasks.reduce((time, task) => Math.min(time, task.limit?.resets_ms ?? Infinity), Infinity);
    const waiting = tasks.length === 1 ? "1 task is waiting" : `${tasks.length} tasks are waiting`;
    return {
      task: first.id,
      title: `${this.providerName(first.limit.provider)} hit its ${first.limit.window_label ?? first.limit.window} limit`,
      body: Number.isFinite(resets) ? `${waiting} · resets ${stamp(resets)}` : waiting,
      sound: TaskAlerts.sound(first.status, delivery),
    };
  }

  // The cause a task waits on, when it waits on a limit with a known window.
  private static cause(row: TaskNotificationState): string | null {
    const { status, limit } = row;
    const onLimit = status?.kind === "waiting" || (status?.kind === "response_needed" && status.reason === "limit");
    if (!onLimit || !limit || limit.window === null) return null;
    return JSON.stringify([limit.provider, limit.account, limit.window]);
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
        case "question": return status.detail?.replaceAll("\n", " ") || "Waiting for your answer";
        case "role_paused": return "Paused while you talk with a role";
        case "approval": return "Waiting for your approval";
        case "limit": return "Hit a usage limit";
        case "closed": return "Stopped when Bremen quit";
        case "signed_out": return "Sign in again to continue";
        case "workspace_changed": return "Files changed outside this task";
        case "queued": return statusLabel(status);
        default: return "Confirm the previous run stopped";
      }
    }
    if (kind === "done") return reason === "pull_request_open" ? "Done · Pull request open" : "Done";
    if (kind === "stopped" && reason === "error") return status.label ? STATUS_LABEL[status.label].title : "Stopped with an error";
    if (kind === "waiting") {
      if (status.resets_ms == null) return "Hit a usage limit · Resumes after the reset";
      const date = new Date(status.resets_ms);
      const time = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
      return `Hit a usage limit · Resumes at ${time}`;
    }
    return null;
  }
  // Whether the task's records can say more than `body` for this status.
  static readsRecords(status: TaskStatus): boolean {
    return (status.kind === "response_needed" && status.reason === "question") || status.kind === "done"
      || (status.kind === "stopped" && status.reason === "error" && !status.label);
  }
  static question(status: TaskStatus, asker: string): string {
    return status.detail ? `${asker} asks: ${status.detail.replaceAll("\n", " ")}` : `${asker} has a question`;
  }
  // The body with what the task's records add: who asks in a one-role task,
  // the PR, tests and Review of a finished one, the role whose call failed.
  static recorded(status: TaskStatus, recap: TaskRecap): string | null {
    const plain = TaskAlerts.body(status);
    if (status.kind === "response_needed" && status.reason === "question") {
      return TaskAlerts.question(status, recap.alone?.name ?? "Lead");
    }
    if (status.kind === "done") {
      const parts = resultParts(recap.pull_request, recap);
      return parts.length > 0 ? ["Done", ...parts].join(" · ") : plain;
    }
    if (status.kind === "stopped" && status.reason === "error" && !status.label) return failedLine(recap) ?? plain;
    return plain;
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
export function menuBarTasks(home: HomeReply, now: number): { tasks: MenuBarTasks; nextChange: number } {
  let nextChange = Infinity;
  const waiting = home.notification_tasks.flatMap((row): MenuBarTask[] => row.status?.attention
    ? [{ id: row.id, title: rowTitle(row), detail: statusLabel(row.status), mark: row.status.attention }]
    : []);
  const running = home.notification_tasks.filter(row => row.status?.kind === "running" || row.status?.kind === "stopping").map((row): MenuBarTask => {
    const role = home.working_roles?.[String(row.id)]?.at(-1);
    const minutes = role ? Math.max(1, Math.round((now - role.started_ms) / 60_000)) : 0;
    // The displayed minute rounds up at the half minute, with a minimum of one.
    if (role?.role) nextChange = Math.min(nextChange, role.started_ms + (minutes + 0.5) * 60_000);
    const detail = role?.role ? `${role.role.name} · ${minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h ${minutes % 60}m`}` : statusLabel(row.status);
    return { id: row.id, title: rowTitle(row), mark: "arc", detail };
  });
  return { tasks: { waiting, running }, nextChange };
}
