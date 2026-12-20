// Comments on diff lines and on the plan's to-dos and decisions, sent to the
// Lead together as one ordinary message. The code writes where each comment
// points (a file's old and new lines, the lines themselves and what the diff
// compares; a plan item's id, role, state and text as it read); which role
// acts on it, and how, is the Lead's call. A sent comment leaves the diff or
// the plan: the message in the conversation is its record.
import { arr, int, lit, nullable, obj, oneOf, str, type Infer } from "../native/schema";
import { RoleIdentity, type TaskPlanData } from "../native/types";
import type { DiffLine } from "./diff";
import { Store } from "./store";
import { matches, readTaskState, validItems, writeTaskState } from "./taskStorage";

// What the diff compares: the task's changes, or one role call's.
const basis = oneOf(
  obj({ kind: lit("task"), baseline: nullable(str), baseBranch: nullable(str) }),
  obj({ kind: lit("call"), attempt: int, role: str, start: str, end: str }),
);
export type ReviewBasis = Infer<typeof basis>;

const comment = { id: str, task: int, text: str };
// The diff rows the comment covers, in order.
const line = obj({ id: int, kind: lit("hunk", "added", "removed", "context"), old: nullable(int), new: nullable(int), text: str });
const reviewComment = obj({ ...comment, path: str, basis, lines: arr(line) });
export type ReviewComment = Infer<typeof reviewComment>;

// A to-do or decision as it read when the comment was written. Only to-dos have IDs.
const planTarget = obj({
  kind: lit("todo", "decision"), id: nullable(str), text: str, role: nullable(RoleIdentity),
  state: nullable(lit("done", "in progress", "not started")),
});
export type PlanTarget = Infer<typeof planTarget>;
const planComment = obj({ ...comment, item: planTarget });
export type PlanComment = Infer<typeof planComment>;

export function todoTarget(item: TaskPlanData["items"][number]): PlanTarget {
  return {
    kind: "todo", id: item.id, text: item.text, role: item.role ?? null,
    state: item.done ? "done" : item.running === true ? "in progress" : "not started",
  };
}
export function decisionTarget(decision: TaskPlanData["decisions"][number]): PlanTarget {
  const saved = typeof decision === "string" ? { text: decision, source_role: null } : decision;
  return { kind: "decision", id: null, text: saved.text, role: saved.source_role ?? null, state: null };
}
// The same row of the plan: a to-do by its id, a decision by its text.
export function samePlanItem(a: PlanTarget, b: PlanTarget): boolean {
  return a.kind === b.kind && (a.kind === "todo" ? a.id === b.id : a.text === b.text);
}
// Comments whose item the plan no longer holds.
export function loosePlanComments(items: readonly PlanTarget[], comments: readonly PlanComment[]): PlanComment[] {
  return comments.filter((comment) => !items.some((item) => samePlanItem(item, comment.item)));
}

// What a comment that stands under no row says it was on. Only a plan that
// was read can say the row is gone: before the read, and after a failed one,
// the comment just names its row.
export function looseLabel(item: PlanTarget, loaded: boolean): string {
  return loaded ? `${planItemLabel(item)}, no longer in the plan` : planItemLabel(item);
}

// TaskDrafts restores unsent comments when the app opens.
export const reviews = new Store<{ comments: readonly ReviewComment[]; plan: readonly PlanComment[] }>({ comments: [], plan: [] });

let stopSaving: (() => void) | undefined;
export function restoreReviews(damaged: () => void): void {
  stopSaving?.();
  const saved = readTaskState<typeof reviews.state>("reviews");
  reviews.set(saved === null ? { comments: [], plan: [] } : {
    comments: validItems(saved.comments, c => matches(reviewComment, c), damaged),
    plan: validItems(saved.plan, c => matches(planComment, c), damaged),
  });
  stopSaving = reviews.subscribe(() => {
    const { comments, plan } = reviews.state;
    writeTaskState("reviews", comments.length || plan.length ? reviews.state : null);
  });
}

export function forgetReviews(task: number): void {
  const { comments, plan } = reviews.state;
  removeComments([...comments, ...plan].filter(c => c.task === task).map(c => c.id));
}

export function addComment(comment: Omit<ReviewComment, "id">): void {
  reviews.set((s) => ({ comments: [...s.comments, { ...comment, id: crypto.randomUUID() }] }));
}
export function addPlanComment(comment: Omit<PlanComment, "id">): void {
  reviews.set((s) => ({ plan: [...s.plan, { ...comment, id: crypto.randomUUID() }] }));
}
// Comments of either kind, by id. A list that holds none of them stays the
// same array, so the screen that draws only that list is not redrawn.
function change<C extends { id: string }>(list: readonly C[], ids: ReadonlySet<string>, to: (comment: C) => C | null): readonly C[] {
  return list.some((c) => ids.has(c.id)) ? list.flatMap((c) => (ids.has(c.id) ? to(c) ?? [] : c)) : list;
}
export function editComment(id: string, text: string): void {
  const ids = new Set([id]);
  reviews.set((s) => ({ comments: change(s.comments, ids, (c) => ({ ...c, text })), plan: change(s.plan, ids, (c) => ({ ...c, text })) }));
}
export function removeComments(ids: readonly string[]): void {
  const gone = new Set(ids);
  reviews.set((s) => ({ comments: change(s.comments, gone, () => null), plan: change(s.plan, gone, () => null) }));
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

// "To-do p2 (Coding, in progress)", "Decision (from Architecture)".
export function planItemLabel(item: PlanTarget): string {
  if (item.kind === "decision") return item.role ? `Decision (from ${item.role.name})` : "Decision";
  const facts = [item.role?.name ?? null, item.state].filter((fact) => fact !== null);
  return `To-do ${item.id}${facts.length > 0 ? ` (${facts.join(", ")})` : ""}`;
}

// The message for a set of comments: the plan's first, each under its item
// quoted line by line, then the diffs', grouped by what their diff compares.
// One count runs through both, so the Lead can answer a comment by its number.
export function reviewMessage(comments: readonly ReviewComment[], plan: readonly PlanComment[] = []): string {
  const groups = new Map<string, ReviewComment[]>();
  for (const comment of comments) {
    const key = describeBasis(comment.basis);
    groups.set(key, [...(groups.get(key) ?? []), comment]);
  }
  const parts: string[] = [];
  let number = 0;
  if (plan.length > 0) parts.push("Comments on the plan:");
  for (const comment of plan) {
    number += 1;
    const quoted = comment.item.text.split("\n").map((line) => `> ${line}`).join("\n");
    parts.push(`${number}. ${planItemLabel(comment.item)}:\n${quoted}\n${comment.text.trim()}`);
  }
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
