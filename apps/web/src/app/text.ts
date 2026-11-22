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
