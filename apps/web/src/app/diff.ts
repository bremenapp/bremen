// A unified patch as rows for the diff view. Hunk headers become quiet
// separators; file headers are dropped because the row already names the file.
// Every line keeps both its old and its new number, where it has them.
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
