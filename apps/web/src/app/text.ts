import type { CLIConnectionProgress, ConnectionFailure, TaskStatusLabel } from "../native/types";

// A task's name: the one the user gave it, else its request's.
export function rowTitle(row: { readonly title?: string | null; readonly request: string }): string {
  return row.title ?? taskTitle(row.request);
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
