// A unified patch as rows for the diff view. Hunk headers become quiet
// separators; file headers are dropped because the row already names the file.
// Every line keeps both its old and its new number, where it has them.
// `wordRuns` marks, inside a removed line and the added line that replaces it,
// the words that differ.
import type { FileChange } from "../native/types";

// The lines a set of files added and removed; unknown counts add nothing.
export function lineCounts(files: readonly { additions?: number | null; deletions?: number | null }[]): { additions: number; deletions: number } {
  let additions = 0, deletions = 0;
  for (const file of files) { additions += file.additions ?? 0; deletions += file.deletions ?? 0; }
  return { additions, deletions };
}

export type DiffKind = "context" | "added" | "removed" | "hunk";
export interface DiffLine {
  // The line's index in the patch, stable while the patch is.
  readonly id: number;
  readonly kind: DiffKind;
  readonly old: number | null;
  readonly new: number | null;
  readonly text: string;
}

const HEADERS = ["+++", "---", "diff ", "index ", "\\", "new file", "deleted file", "similarity", "rename", "old mode", "new mode"];

export function diffLines(patch: string): DiffLine[] {
  const out: DiffLine[] = [];
  let old = 0;
  let next = 0;
  const all = patch.split("\n");
  const last = all.length - 1;
  all.forEach((line, index) => {
    if (line.startsWith("@@")) {
      const [from, to] = line.split(" ").slice(1, 3).map((part) => Number.parseInt(part.slice(1).split(",")[0] ?? "", 10) || 0);
      old = from ?? 0;
      next = to ?? 0;
      const context = line.split("@@").pop()?.trim() ?? "";
      out.push({ id: index, kind: "hunk", old: null, new: null, text: context });
    } else if (HEADERS.some((header) => line.startsWith(header))) {
      // Not part of the file's text.
    } else if (line.startsWith("+")) {
      out.push({ id: index, kind: "added", old: null, new: next, text: line.slice(1) });
      next += 1;
    } else if (line.startsWith("-")) {
      out.push({ id: index, kind: "removed", old, new: null, text: line.slice(1) });
      old += 1;
    } else if ((old > 0 || next > 0) && !(line === "" && index === last)) {
      // Context lines start after the first hunk; a trailing newline adds none.
      out.push({ id: index, kind: "context", old, new: next, text: line.slice(1) });
      old += 1;
      next += 1;
    }
  });
  return out;
}

// "M", "A" or "D": the file's Git status as the changes list shows it.
export function statusLetter(status: FileChange["status"]): string {
  switch (status) {
    case "added": return "A";
    case "deleted": return "D";
    case "modified": return "M";
    default: return "T";
  }
}

// A line's text cut into runs, the changed ones marked.
export interface WordRun {
  readonly text: string;
  readonly changed: boolean;
}

// Product decision: a removed line and an added line are compared only when the
// patch has both side by side, so a long or rewritten line costs nothing. A line
// of more than 150 words and spaces, or a patch past 200 comparisons (a rewritten
// pair counts too), shows whole-line tint only. A pair that shares less than 40%
// of its non-space text is a rewrite, not an edit, and also stays whole-line.
const MAX_TOKENS = 150;
const MAX_PAIRS = 200;
const MIN_SHARED = 0.4;

const tokens = (text: string) => text.match(/[\p{L}\p{N}_]+|\s+|[^\p{L}\p{N}_\s]/gu) ?? [];
// Indentation and spaces do not count as text.
const letters = (text: string) => text.replace(/\s/g, "").length;

// For each removed or added line that has a partner: the runs of its text, the
// words that differ from the partner marked. The i-th removed line of a changed
// block pairs with the i-th added line of the same block.
export function wordRuns(lines: readonly DiffLine[]): Map<number, WordRun[]> {
  const out = new Map<number, WordRun[]>();
  let tried = 0;
  for (let at = 0; at < lines.length; ) {
    if (lines[at]?.kind !== "removed") { at += 1; continue; }
    let mid = at;
    while (lines[mid]?.kind === "removed") mid += 1;
    let end = mid;
    while (lines[end]?.kind === "added") end += 1;
    for (let i = 0; i < mid - at; i += 1) {
      const before = lines[at + i];
      const after = i < end - mid ? lines[mid + i] : undefined;
      if (!before || !after) break;
      if (tried >= MAX_PAIRS) return out;
      tried += 1;
      const pair = comparePair(before.text, after.text);
      if (!pair) continue;
      out.set(before.id, pair[0]);
      out.set(after.id, pair[1]);
    }
    at = end;
  }
  return out;
}

function comparePair(before: string, after: string): [WordRun[], WordRun[]] | null {
  const a = tokens(before);
  const b = tokens(after);
  if (a.length > MAX_TOKENS || b.length > MAX_TOKENS) return null;
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head += 1;
  let tail = 0;
  while (tail < a.length - head && tail < b.length - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail += 1;
  // Longest common subsequence of the words between the shared head and tail.
  const x = a.slice(head, a.length - tail);
  const y = b.slice(head, b.length - tail);
  const width = y.length + 1;
  const size = new Uint16Array((x.length + 1) * width);
  const at = (i: number, j: number) => size[i * width + j] ?? 0;
  for (let i = x.length - 1; i >= 0; i -= 1) {
    for (let j = y.length - 1; j >= 0; j -= 1) {
      size[i * width + j] = x[i] === y[j] ? at(i + 1, j + 1) + 1 : Math.max(at(i + 1, j), at(i, j + 1));
    }
  }
  const keptA = a.map((_, k) => k < head || k >= a.length - tail);
  const keptB = b.map((_, k) => k < head || k >= b.length - tail);
  for (let i = 0, j = 0; i < x.length && j < y.length; ) {
    if (x[i] === y[j]) { keptA[head + i] = true; keptB[head + j] = true; i += 1; j += 1; }
    else if (at(i + 1, j) >= at(i, j + 1)) i += 1;
    else j += 1;
  }
  const shared = a.reduce((sum, word, k) => (keptA[k] ? sum + letters(word) : sum), 0);
  if (shared < MIN_SHARED * Math.max(letters(before), letters(after))) return null;
  return [runs(a, keptA), runs(b, keptB)];
}

// Adjacent words of one kind join. Whitespace is a word of its own: kept between
// two changed words, it joins them.
function runs(words: readonly string[], kept: readonly boolean[]): WordRun[] {
  const out: WordRun[] = [];
  words.forEach((word, k) => {
    const changed = !kept[k] || (word.trim() === "" && kept[k - 1] === false && kept[k + 1] === false);
    const last = out[out.length - 1];
    if (last?.changed === changed) out[out.length - 1] = { text: last.text + word, changed };
    else out.push({ text: word, changed });
  });
  return out;
}

// The columns a wrapped line's later rows start past: its indent, up to 24
// columns with a tab as 8, and 2 more, so they read as its continuation.
// Product decision: those 24 columns and 2 more.
export function hangColumns(text: string): number {
  const lead = /^[ \t]*/.exec(text)![0];
  return Math.min(24, lead.length + 7 * (lead.split("\t").length - 1)) + 2;
}

// How a diff is drawn at its width, as DiffView measures it: characters that
// fit beside the line numbers (Infinity where lines do not wrap), a text row's
// height, a line's padding and a hunk line's height, in CSS pixels.
export interface DiffMetrics {
  readonly columns: number;
  readonly row: number;
  readonly padding: number;
  readonly hunk: number;
}

// How tall a chunk of diff lines stands before the browser lays it out: each
// line its padding and a row for each row it wraps to, its later rows
// starting past its hang.
export function chunkHeight(rows: readonly DiffLine[], metrics: DiffMetrics): number {
  let height = 0;
  for (const line of rows) {
    if (line.kind === "hunk") {
      height += metrics.hunk;
      continue;
    }
    const length = line.text.length + 7 * (line.text.split("\t").length - 1);
    const wrapped = length <= metrics.columns ? 1
      : 1 + Math.ceil((length - metrics.columns) / Math.max(8, metrics.columns - hangColumns(line.text)));
    height += metrics.padding + metrics.row * wrapped;
  }
  return height;
}
