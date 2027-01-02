import { capitalized, day } from "./format";
import type { ControlSnapshot, CliCopy, CliLogin, CLIConnectionProgress, ConnectionFailure, TaskCreation, TaskRecap, TaskRow, TaskStatus, TaskStatusLabel } from "../native/types";

// A closed, unmerged PR still allows the task to open another one.
export function hasOpenOrMergedPR(row: TaskRow): boolean {
  return row.pull_requests.some(pr => pr.state === "open" || pr.state === "draft" || pr.state === "merged");
}

// A task's name: the one the user gave it, else its request's.
export function rowTitle(row: { readonly title?: string | null; readonly request: string }): string {
  return row.title ?? taskTitle(row.request);
}

// Product decision: a task's commit and PR title. A title the role set or the
// user renamed is used as it is; without one, the request's first line is cut
// at a word within 72 characters, the ellipsis included.
const COMMIT_TITLE_CHARACTERS = 72;
export function commitTitle(row: { readonly title?: string | null; readonly request: string }): string {
  if (row.title != null) return row.title;
  const line = [...taskTitle(row.request)];
  if (line.length <= COMMIT_TITLE_CHARACTERS) return line.join("");
  const room = line.slice(0, COMMIT_TITLE_CHARACTERS - 1).join("");
  const space = room.search(/\s\S*$/);
  return `${(space > 0 ? room.slice(0, space) : room).trimEnd()}…`;
}

// A request's name in lists and alerts: its first line of prose. Markdown
// headings like "## Goal" label sections, so they name the task only when
// nothing else is written.
export function taskTitle(request: string): string {
  const lines = request.split("\n").map((line) => line.trim()).filter((line) => line !== "");
  const heading = (line: string): string | undefined => {
    const marks = /^#+/.exec(line)?.[0].length ?? 0;
    if (marks < 1 || marks > 6 || line[marks] !== " ") return undefined;
    return line.slice(marks).trim();
  };
  const first = lines[0];
  return lines.find((line) => heading(line) === undefined) ?? (first === undefined ? request : heading(first) ?? first);
}

// ↑ and ↓ in an empty message box: the sent messages, newest first. `at`
// counts back from the newest while the box holds that message unedited;
// null means the box is the user's own. Returns null when the key is not for
// recall, so it moves the caret as usual.
export function recall(sent: readonly string[], value: string, at: number | null, key: "up" | "down"):
  { at: number | null; text: string } | null {
  const n = sent.length;
  if (at === null || sent[n - 1 - at] !== value) {
    if (value !== "" || key === "down" || n === 0) return null;
    return { at: 0, text: sent[n - 1] ?? "" };
  }
  const next = key === "up" ? Math.min(at + 1, n - 1) : at - 1;
  return next < 0 ? { at: null, text: "" } : { at: next, text: sent[n - 1 - next] ?? "" };
}

// A running connection check's step, in words.
export const CONNECTION_STAGE: Partial<Record<CLIConnectionProgress["stage"], string>> = {
  finding_executable: "Finding the CLI", checking_login: "Checking sign-in", signing_in: "Signing in", loading_models: "Loading models",
};
// A short name for what went wrong with a connection; the words after it are the CLI's or Bremen's own.
export function connectionProblemTitle(failure: ConnectionFailure | null, cli: string): string {
  switch (failure?.kind) {
    case "cli_missing": return `${cli} not found`;
    case "signed_out": return "Signed out";
    case "version_unsupported": return failure.cli_newer ? "Bremen needs an update" : "Update needed";
    case "wrong_account": return "Different account";
    default: return "Couldn't connect";
  }
}
// The words after that name: the versions, the CLI's text, or the prose when
// there is no command to copy (with one, the prose would only say the title again).
export function connectionProblemText(failure: ConnectionFailure | null, text: string): string {
  if (failure?.kind === "version_unsupported" && failure.found) {
    return failure.cli_newer ? `${failure.found} is newer than Bremen supports` : `${failure.found} · needs ${failure.required ?? "a newer version"}`;
  }
  return failure?.cli_text ?? (failure?.command ? "" : text);
}
// A short name for what the worker's labelled status says happened, and the
// words to show when the label carries no error text of its own.
export const STATUS_LABEL: Record<TaskStatusLabel, { title: string; fallback: string }> = {
  worker_exited: { title: "Task worker stopped unexpectedly", fallback: "Confirm the run stopped before you resume." },
  retry_failed: { title: "Reconnecting stopped", fallback: "" },
  stop_check_failed: { title: "Couldn't confirm the run stopped", fallback: "" },
  message_not_started: { title: "Message saved, not sent yet", fallback: "" },
};

// The steps of a worktree creation, as the core reports them.
// In order: the words while it runs, then the words when it fails there.
export const CREATION_STAGES = {
  prepare: ["Preparing the workspace", "Couldn't prepare the workspace"],
  checkout: ["Writing files", "Couldn't write the files"],
  start_lead: ["Starting Lead", "Couldn't start Lead"],
} as const;
export type CreationStage = keyof typeof CREATION_STAGES;

export function creationStage(creation: TaskCreation): CreationStage {
  return creation.progress?.stage ?? "prepare";
}

// A failed creation is named by the step that failed, or by the disk when it is full.
export function creationFailureTitle(creation: TaskCreation): string {
  return creation.git_failure === "disk_full" ? "Disk is full" : CREATION_STAGES[creationStage(creation)][1];
}

// What VoiceOver hears as a creation moves on: a new step, Stopping, or a
// failure, which interrupts. Git's percent ticks and repeated polls say nothing.
export function creationNews(before: TaskCreation | null, after: TaskCreation):
  { text: string; urgent: boolean } | null {
  // The same creation as before, or null for a new one.
  const was = before !== null && before.operation_id === after.operation_id ? before : null;
  if (after.state === "failed") return was?.state === "failed" ? null : { text: creationFailureTitle(after), urgent: true };
  if (after.state === "stopping") return was?.state === "stopping" ? null : { text: "Stopping", urgent: false };
  if (after.state !== "preparing" && after.state !== "creating") return null;
  const stage = creationStage(after);
  if (was && was.state !== "stopping" && creationStage(was) === stage) return null;
  return { text: CREATION_STAGES[stage][0], urgent: false };
}

// An Archive row's line: "folder · status · Archived date", with Merged when
// the last PR was merged, else the task's status. A task archived before Bremen
// recorded the time shows the day it was last active instead.
export function archiveNote(task: TaskRow, folder: string, archivedMs: number | undefined): string {
  const pr = task.pull_requests.at(-1);
  const status = pr?.state === "merged" ? "Merged" : pr?.state === "draft" ? "Draft PR" : task.status ? statusLabel(task.status) : null;
  const when = archivedMs !== undefined ? `Archived ${day(archivedMs)}`
    : task.last_activity_ms === null ? null : day(task.last_activity_ms);
  return [folder, status, when].filter((part) => part !== null).join(" · ");
}

// Resume resets an interruption. Run only starts ready work. A stale Home
// row must never decide which action to send for an open task.
export function startAction(control: ControlSnapshot | null) {
  if (!control || control.running) return null;
  if (control.can_resume) return { kind: "resume", title: "Resume", line: "Stopped" } as const;
  if (control.can_run) return { kind: "run", title: "Run", line: control.pending_messages ? queuedLine : "Ready to run" } as const;
  return null;
}

export const queuedLine = "Queued messages are waiting";

// A task status in a few words: the sidebar mark's tip and the menu bar's detail.
export function statusLabel(status: TaskStatus | null | undefined): string {
  switch (status?.kind) {
    case "running": return "Running";
    case "stopping": return "Stopping";
    case "response_needed":
      switch (status.reason) {
        case "approval": return "Approval";
        case "question": return "Question";
        case "role_paused": return "Paused for you";
        case "limit": return "Limit choice";
        case "closed": return "Bremen closed";
        case "signed_out": return "Signed out";
        case "workspace_changed": return "Files changed";
        case "queued": return queuedLine;
        case "stop_confirmation": case "recovery": return "Stop check";
        default: return "Needs response";
      }
    case "waiting": return "Waiting for reset";
    case "stopped": return status.reason === "error" ? "Stopped with an error" : "Stopped";
    case "done": return status.reason === "pull_request_open" ? "Done, PR open" : "Done";
    default: return "Unknown status";
  }
}

// "15:00": a time later today, in local time.
function hourMinute(ms: number): string {
  const at = new Date(ms);
  return `${String(at.getHours()).padStart(2, "0")}:${String(at.getMinutes()).padStart(2, "0")}`;
}

// Subscriptions shows progress or an action. Diagnostics has the versions.
export function cliCopyLine(copy: CliCopy | null | undefined, automatic: boolean): string {
  if (!copy) return "";
  if (copy.installing) {
    const { received, total } = copy.installing;
    const label = copy.version ? "Downloading update" : "Preparing connection";
    if (!total) return label;
    if (received >= total) return copy.version ? "Preparing update" : "Finishing setup";
    return `${label} · ${Math.floor(received / 1_000_000)} of ${Math.ceil(total / 1_000_000)} MB`;
  }
  if (copy.failure) {
    const retry = copy.failure.retry_at_ms;
    return retry == null ? "Download cancelled" : `Download failed · retrying at ${hourMinute(retry)}`;
  }
  if (copy.ready) return automatic || copy.requested ? "Updating after current tasks finish" : "Update available";
  return "";
}

// The copy is installed and nothing is downloading, failing or waiting for it.
export function cliCopySettled(copy: CliCopy | null | undefined): boolean {
  return Boolean(copy?.version && !copy.installing && !copy.failure);
}

// E84: whether the copy finds a sign-in on this Mac, from the CLI's own status
// command. Codex's names no account or plan, so its line has neither.
export function cliLoginLine(login: CliLogin): string {
  if (!login.signed_in) return "Not signed in · you sign in once in your browser";
  return ["Signed in on this Mac", login.account, login.plan ? capitalized(login.plan) : null]
    .filter((part) => part).join(" · ");
}

// Why a model only a newer CLI copy offers is not selectable yet.
export function newerCliReason(copy: CliCopy, cli: string, automatic: boolean): string {
  if (!copy.ready && copy.unverified) return `Bremen hasn't verified ${cli} ${copy.unverified} yet`;
  const waiting = automatic || copy.requested;
  return `Needs ${cli} ${copy.ready ?? ""} · ${waiting ? `installs when no ${cli} role is working` : "automatic updates are off"}`;
}

// A finished task's result as its records say it, for Since you left and its
// notification: "PR #631 · tests pass · 2 Review blocks fixed". Empty when the
// records hold none of these.
// A failed task's line: the role whose call failed and the exit code it ended with.
export function failedLine(recap: TaskRecap): string | null {
  if (!recap.failed) return null;
  const exit = recap.failed_exit ?? null;
  return exit === null ? `${recap.failed.name} failed` : `${recap.failed.name} failed · exit ${exit}`;
}

export function resultParts(pullRequest: number | null, recap: TaskRecap | null): string[] {
  const blocks = (n: number) => (n === 1 ? "1 Review block" : `${n} Review blocks`);
  const tests = recap?.checks.tests.filter(run => !run.project_check) ?? [];
  const review = recap?.checks.review ?? null;
  return [
    pullRequest !== null ? `PR #${pullRequest}` : null,
    tests.length === 0 ? null : tests.some(t => !t.outdated && t.passed === false) ? "tests fail"
      : tests.some(t => !t.outdated && t.passed === null) ? "test result unknown"
      : tests.some(t => t.outdated) ? "tests need rerun" : "tests pass",
    !review ? null : review.open > 0 ? `${blocks(review.open)} open` : review.fixed > 0 ? `${blocks(review.fixed)} fixed` : null,
  ].filter((part) => part !== null);
}
