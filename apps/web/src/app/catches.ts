// What Review calls caught, laid over the thread. Each Review row lists the
// problems it found; once a later Review has marked them fixed, the fix and
// that second look fold into one line under the first Review.
import type { BlockingProblem } from "../native/types";
import type { TrunkEntry } from "./thread";

// The fold key in the Review entry's opened folds.
export const LOOP = "loop";

export interface Catch {
  readonly problems: readonly BlockingProblem[];
  // The entries after this Review through the one that last marked a fix;
  // null while there is nothing to fold.
  readonly loop: { readonly ids: readonly string[]; readonly calls: number } | null;
}

// By the Review entry's ID. Product decision: the fold holds only Lead words
// and finished role calls. A user message, a running call or a call with
// problems of its own stays in view, so nothing open is hidden. A Catch equal
// to one in `before` is that same object, so its row need not redraw.
export function catches(items: readonly TrunkEntry[], problems: readonly BlockingProblem[],
  before: ReadonlyMap<string, Catch> = new Map()): Map<string, Catch> {
  const out = new Map<string, Catch>();
  if (problems.length === 0) return out;
  const found = new Map<number, BlockingProblem[]>();
  for (const problem of problems) {
    const list = found.get(problem.opened_by);
    if (list) list.push(problem);
    else found.set(problem.opened_by, [problem]);
  }
  const at = new Map<number, number>();
  items.forEach((entry, index) => {
    if ("branch" in entry.value) at.set(entry.value.branch._0.attemptID, index);
  });
  for (const [review, list] of found) {
    const start = at.get(review);
    if (start === undefined) continue;
    const checked = Math.max(...list.map((p) => p.fixed_in ?? -1));
    const end = at.get(checked);
    let loop: Catch["loop"] = null;
    if (end !== undefined && end > start) {
      const range = items.slice(start + 1, end + 1);
      const folds = range.every((entry) => {
        const value = entry.value;
        if ("lead" in value) return !value.lead._0.live;
        if (!("branch" in value)) return false;
        const branch = value.branch._0;
        return branch.state === "done" && !found.has(branch.attemptID);
      });
      if (folds) loop = { ids: range.map((e) => e.id), calls: range.filter((e) => "branch" in e.value).length };
    }
    const id = items[start]!.id;
    const old = before.get(id);
    const same = old && old.problems.length === list.length && old.problems.every((p, i) => p === list[i])
      && (old.loop === null ? loop === null : loop !== null && old.loop.ids.join() === loop.ids.join());
    out.set(id, same ? old : { problems: list, loop });
  }
  return out;
}

// The thread leaves out a Lead run that ended before it wrote anything, and a
// problem line right after a call that ended in an error: that call's own
// line and the stop row under the thread say it again.
export function drawsItem(entry: TrunkEntry, previous: TrunkEntry | undefined): boolean {
  if ("lead" in entry.value && !entry.value.lead._0.live && entry.value.lead._0.blocks.length === 0) return false;
  if ("problem" in entry.value && previous && "branch" in previous.value && previous.value.branch._0.endReason === "error") return false;
  return true;
}

// Loaded items whose words show in another row or behind a fold, for find
// matches in them: a left-out problem line in the failed call's row before it,
// an item in a Review's fold in its own row once that fold (`fold`, the
// Review's ID) opens. Every other loaded item shows in its own row.
export type MatchRow = { readonly row: string; readonly fold: string | null };
export function matchRows(items: readonly TrunkEntry[], caught: ReadonlyMap<string, Catch>): Map<string, MatchRow> {
  const rows = new Map<string, MatchRow>();
  const folded = new Map<string, string>();
  for (const [review, c] of caught) {
    for (const id of c.loop?.ids ?? []) {
      folded.set(id, review);
      rows.set(id, { row: id, fold: review });
    }
  }
  // A left-out line's call may itself sit in a fold.
  items.forEach((entry, index) => {
    const previous = items[index - 1];
    if (previous && !drawsItem(entry, previous)) rows.set(entry.id, { row: previous.id, fold: folded.get(previous.id) ?? null });
  });
  return rows;
}
