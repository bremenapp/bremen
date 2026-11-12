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
// problems of its own stays in view, so nothing open is hidden.
export function catches(items: readonly TrunkEntry[], problems: readonly BlockingProblem[]): Map<string, Catch> {
  const out = new Map<string, Catch>();
  if (problems.length === 0) return out;
  const found = new Map<number, BlockingProblem[]>();
  for (const problem of problems) found.set(problem.opened_by, [...(found.get(problem.opened_by) ?? []), problem]);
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
    out.set(items[start]!.id, { problems: list, loop });
  }
  return out;
}
