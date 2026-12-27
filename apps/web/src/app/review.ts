// Comments on diff lines and on the plan's to-dos and decisions, sent to the
// Lead together as one ordinary message. Drafts keep the original selection
// across panel changes and restarts. The code writes where each comment
// points (a file's old and new lines, the lines themselves and what the diff
// compares; a plan item's id, role, state and text as it read); which role
// acts on it, and how, is the Lead's call. A sent comment leaves the diff or
// the plan: the message in the conversation is its record.
import { arr, int, lit, nullable, obj, oneOf, optional, str, type Infer } from "../native/schema";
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

// The target is captured on the first click. A draft never replaces the
// last saved comment until Add or Save, so Cancel can restore it.
const comment = { id: str, task: int, text: str, draft: optional(str) };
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
// Opening an empty box is not a comment. Keep saved text while it is edited.
export function written(c: ReviewComment | PlanComment): boolean {
  return !!(c.text.trim() || c.draft?.trim());
}
export function hasReview(task: number): boolean {
  const mine = (c: ReviewComment | PlanComment) => c.task === task && written(c);
  return reviews.state.comments.some(mine) || reviews.state.plan.some(mine);
}
export function taskReview(task: number, all = reviews.state) {
  const mine = (c: ReviewComment | PlanComment) => c.task === task && written(c);
  return { comments: all.comments.filter(mine), plan: all.plan.filter(mine) };
}

// Older installations stored all tasks together. Move each task on its
// first change. A completed task write wins if cleanup was interrupted.
export function restoreReviews(damaged: () => void, changed: (task: number) => void, reviewTasks: number[]): void {
  stopSaving?.();
  const comments: ReviewComment[] = [];
  const plan: PlanComment[] = [];
  const migrated = new Set<number>();
  const legacy = new Set<number>();
  function load(key: string, task?: number) {
    const saved = readTaskState<typeof reviews.state>(key);
    if (!saved) return;
    const belongs = (id: number) => {
      if (task !== undefined) return id === task;
      legacy.add(id);
      return !migrated.has(id);
    };
    for (const c of validItems(saved.comments, c => matches(reviewComment, c), damaged)) if (belongs(c.task) && written(c)) comments.push(c);
    for (const c of validItems(saved.plan, c => matches(planComment, c), damaged)) if (belongs(c.task) && written(c)) plan.push(c);
    if (task !== undefined) migrated.add(task);
  }
  for (const task of reviewTasks) load(`reviews:${task}`, task);
  load("reviews");
  reviews.set({ comments, plan });
  let previous = reviews.state;
  stopSaving = reviews.subscribe(() => {
    const before = new Set([...previous.comments, ...previous.plan]);
    const after = new Set([...reviews.state.comments, ...reviews.state.plan]);
    previous = reviews.state;
    const tasks = new Set<number>();
    for (const c of before) if (!after.has(c)) tasks.add(c.task);
    for (const c of after) if (!before.has(c)) tasks.add(c.task);
    for (const task of tasks) {
      changed(task);
      const key = `reviews:${task}`;
      const { comments, plan } = taskReview(task);
      if (comments.length || plan.length) {
        if (!writeTaskState(key, { comments, plan })) continue;
      }
      if (legacy.delete(task)) {
        const saved = legacy.size ? {
          comments: reviews.state.comments.filter(c => legacy.has(c.task)),
          plan: reviews.state.plan.filter(c => legacy.has(c.task)),
        } : null;
        if (!writeTaskState("reviews", saved)) {
          legacy.add(task);
          continue;
        }
      }
      if (!comments.length && !plan.length) writeTaskState(key, null);
    }
  });
}

export function forgetReviews(task: number): void {
  const { comments, plan } = reviews.state;
  removeComments([...comments, ...plan].filter(c => c.task === task).map(c => c.id));
}

export function addComment(comment: Omit<ReviewComment, "id">): string {
  const id = crypto.randomUUID();
  reviews.set((s) => ({ comments: [...s.comments, { ...comment, id }] }));
  return id;
}
export function addPlanComment(comment: Omit<PlanComment, "id">): void {
  reviews.set((s) => ({ plan: [...s.plan, { ...comment, id: crypto.randomUUID() }] }));
}
// Comments of either kind, by id. A list that holds none of them stays the
// same array, so the screen that draws only that list is not redrawn.
function change<C extends { id: string }>(list: readonly C[], ids: ReadonlySet<string>, to: (comment: C) => C | null): readonly C[] {
  return list.some((c) => ids.has(c.id)) ? list.flatMap((c) => (ids.has(c.id) ? to(c) ?? [] : c)) : list;
}
function updateComment(id: string, patch: { text?: string; draft?: string | null }): void {
  const ids = new Set([id]);
  reviews.set(s => ({
    comments: change(s.comments, ids, c => ({ ...c, ...patch })),
    plan: change(s.plan, ids, c => ({ ...c, ...patch })),
  }));
}
export function editComment(id: string, text: string): void {
  updateComment(id, { text, draft: null });
}
export function writeComment(id: string, draft: string | null): void {
  updateComment(id, { draft });
}
export function extendComment(id: string, lines: readonly DiffLine[]): void {
  reviews.set(s => ({ comments: change(s.comments, new Set([id]), c => ({ ...c, lines })) }));
}
// Delivery can finish after another edit starts. Keep that draft, but
// cancelling it must not bring the already sent comment back.
export function confirmReview(sent: readonly (ReviewComment | PlanComment)[]): void {
  const saved = new Map(sent.map(c => [c.id, c.text]));
  const ids = new Set(saved.keys());
  const keep = <C extends ReviewComment | PlanComment>(c: C) => {
    if (saved.get(c.id) !== c.text) return c;
    return c.draft == null ? null : { ...c, text: "" };
  };
  reviews.set(s => ({ comments: change(s.comments, ids, keep), plan: change(s.plan, ids, keep) }));
}
export function removeComments(ids: readonly string[]): void {
  const gone = new Set(ids);
  reviews.set((s) => ({ comments: change(s.comments, gone, () => null), plan: change(s.plan, gone, () => null) }));
}

// "new lines 4–6 (old line 4)": the new side first, as the file reads now.
export function lineRange(lines: readonly DiffLine[]): string {
  const span = (numbers: number[], side: string) => {
    if (numbers.length === 0) return null;
    const low = numbers.reduce((a, b) => Math.min(a, b));
    const high = numbers.reduce((a, b) => Math.max(a, b));
    return low === high ? `${side} line ${low}` : `${side} lines ${low}–${high}`;
  };
  const added = span(lines.flatMap((l) => l.new === null ? [] : [l.new]), "new");
  const removed = span(lines.flatMap((l) => l.old === null ? [] : [l.old]), "old");
  if (added && removed) return `${added} (${removed})`;
  return added ?? removed ?? "";
}

export function describeBasis(basis: ReviewBasis): string {
  if (basis.kind === "call") {
    return `${basis.role}'s call ${basis.attempt}, from ${basis.start.slice(0, 12)} to ${basis.end.slice(0, 12)}`;
  }
  const from = basis.baseline ? ` since ${basis.baseline.slice(0, 12)}` : "";
  const branch = basis.baseBranch ? ` (base branch ${basis.baseBranch})` : "";
  return `the task's changes${from}${branch}`;
}

export function quotedLines(lines: readonly DiffLine[]): string {
  return lines.map(l => (l.kind === "added" ? "+" : l.kind === "removed" ? "-" : " ") + l.text).join("\n");
}

// A fence longer than any run of backticks in the lines, so they cannot close it.
function fence(body: string): string {
  let longest = 0;
  for (const run of body.matchAll(/`+/g)) longest = Math.max(longest, run[0].length);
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
    const key = JSON.stringify(comment.basis);
    const group = groups.get(key);
    if (group) group.push(comment);
    else groups.set(key, [comment]);
  }
  const parts: string[] = [];
  let number = 0;
  const references = new Map<string, number>();
  function append(target: string, text: string) {
    number++;
    const earlier = references.get(target);
    if (!earlier) references.set(target, number);
    parts.push(`${number}. ${earlier ? `Same target as comment ${earlier}:` : target}\n${text.trim()}`);
  }
  if (plan.length > 0) parts.push("Comments on the plan:");
  for (const comment of plan) {
    const quoted = comment.item.text.split("\n").map((line) => `> ${line}`).join("\n");
    append(`${planItemLabel(comment.item)}:\n${quoted}`, comment.text);
  }
  for (const group of groups.values()) {
    references.clear();
    parts.push(`Review comments on ${describeBasis(group[0]!.basis)}:`);
    for (const comment of group) {
      const body = quotedLines(comment.lines);
      const marks = fence(body);
      append(`${comment.path}, ${lineRange(comment.lines)}\n${marks}diff\n${body}\n${marks}`, comment.text);
    }
  }
  return parts.join("\n\n");
}
