// Comments on diff lines, sent to the Lead as one ordinary message. The code
// writes where each comment points (file, old and new lines, the lines
// themselves and what the diff compares); which role acts on it, and how, is
// the Lead's call. A sent comment leaves the diff: the message in the
// conversation is its record.
import type { DiffLine } from "./diff";
import { Store } from "./store";

// What the diff compares: the task's changes, or one role call's.
export type ReviewBasis =
  | { readonly kind: "task"; readonly baseline: string | null; readonly baseBranch: string | null }
  | { readonly kind: "call"; readonly attempt: number; readonly role: string; readonly start: string; readonly end: string };

export interface ReviewComment {
  readonly id: string;
  readonly task: number;
  readonly path: string;
  readonly basis: ReviewBasis;
  // The diff rows the comment covers, in order.
  readonly lines: readonly DiffLine[];
  readonly text: string;
}

// Unsent comments, kept while the page lives, by task.
export const reviews = new Store<{ comments: readonly ReviewComment[] }>({ comments: [] });

export function addComment(comment: Omit<ReviewComment, "id">): void {
  reviews.set((s) => ({ comments: [...s.comments, { ...comment, id: crypto.randomUUID() }] }));
}
export function editComment(id: string, text: string): void {
  reviews.set((s) => ({ comments: s.comments.map((c) => c.id === id ? { ...c, text } : c) }));
}
export function removeComments(ids: readonly string[]): void {
  const gone = new Set(ids);
  reviews.set((s) => ({ comments: s.comments.filter((c) => !gone.has(c.id)) }));
}

// "new lines 4–6 (old line 4)": the new side first, as the file reads now.
export function lineRange(lines: readonly DiffLine[]): string {
  const span = (numbers: number[], side: string) => {
    if (numbers.length === 0) return null;
    const low = Math.min(...numbers);
    const high = Math.max(...numbers);
    return low === high ? `${side} line ${low}` : `${side} lines ${low}–${high}`;
  };
  const added = span(lines.flatMap((l) => l.new === null ? [] : [l.new]), "new");
  const removed = span(lines.flatMap((l) => l.old === null ? [] : [l.old]), "old");
  if (added && removed) return `${added} (${removed})`;
  return added ?? removed ?? "";
}

function describeBasis(basis: ReviewBasis): string {
  if (basis.kind === "call") {
    return `${basis.role}'s call ${basis.attempt}, from ${basis.start.slice(0, 12)} to ${basis.end.slice(0, 12)}`;
  }
  const from = basis.baseline ? ` since ${basis.baseline.slice(0, 12)}` : "";
  const branch = basis.baseBranch ? ` (base branch ${basis.baseBranch})` : "";
  return `the task's changes${from}${branch}`;
}

// A fence longer than any run of backticks in the lines, so they cannot close it.
function fence(body: string): string {
  const longest = Math.max(0, ...(body.match(/`+/g) ?? []).map((run) => run.length));
  return "`".repeat(Math.max(3, longest + 1));
}

// The message for a set of comments, grouped by what their diff compares.
export function reviewMessage(comments: readonly ReviewComment[]): string {
  const groups = new Map<string, ReviewComment[]>();
  for (const comment of comments) {
    const key = describeBasis(comment.basis);
    groups.set(key, [...(groups.get(key) ?? []), comment]);
  }
  const parts: string[] = [];
  let number = 0;
  for (const [basis, group] of groups) {
    parts.push(`Review comments on ${basis}:`);
    for (const comment of group) {
      number += 1;
      const body = comment.lines.map((l) => (l.kind === "added" ? "+" : l.kind === "removed" ? "-" : " ") + l.text).join("\n");
      const marks = fence(body);
      parts.push(`${number}. ${comment.path}, ${lineRange(comment.lines)}\n${marks}diff\n${body}\n${marks}\n${comment.text.trim()}`);
    }
  }
  return parts.join("\n\n");
}
