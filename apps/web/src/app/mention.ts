// @ mentions: typing @ in a message box lists the work folder's files and
// folders; picking one puts its relative path in the text. Only the path goes
// in; the model decides whether to read the file.
import type { WorkspaceFilesReply } from "../native/types";

export type WorkspaceEntry = WorkspaceFilesReply["entries"][number];

export interface Mention {
  // Where the @ is, and the text typed after it up to the caret.
  readonly start: number;
  readonly query: string;
}

// The mention being typed at the caret: an @ at the start or after a space,
// followed by anything but a space.
export function mentionAt(text: string, caret: number): Mention | null {
  const before = text.slice(0, caret);
  const match = /(^|\s)@([^\s@]*)$/.exec(before);
  if (!match) return null;
  return { start: caret - match[2]!.length - 1, query: match[2]! };
}

// Product decision: the list shows twelve entries; typing narrows it.
export const MENTION_ROWS = 12;

// Entries for a query, best first: a name that starts with it, then a name
// that holds it, then a path that holds it; within each, shallower and
// shorter paths first. With nothing typed, the folder's top level comes first.
export function rankEntries(entries: readonly WorkspaceEntry[], query: string, limit = MENTION_ROWS): WorkspaceEntry[] {
  const words = query.toLowerCase();
  const scored: { entry: WorkspaceEntry; rank: number; depth: number }[] = [];
  for (const entry of entries) {
    const path = entry.path.toLowerCase();
    const name = path.slice(path.lastIndexOf("/") + 1);
    const rank = words === "" ? 0 : name.startsWith(words) ? 0 : name.includes(words) ? 1 : path.includes(words) ? 2 : -1;
    if (rank < 0) continue;
    scored.push({ entry, rank, depth: entry.path.split("/").length });
  }
  scored.sort((a, b) => a.rank - b.rank || a.depth - b.depth || a.entry.path.length - b.entry.path.length
    || (a.entry.path < b.entry.path ? -1 : 1));
  return scored.slice(0, limit).map((s) => s.entry);
}

export function mentionPath(entry: WorkspaceEntry): string {
  return entry.folder ? `${entry.path}/` : entry.path;
}

// Replace only the query. Reuse a following space, or add one at the end
// of the draft. Punctuation and other text after the caret stay in place.
export function insertMention(text: string, mention: Mention, caret: number, entry: WorkspaceEntry):
  { text: string; caret: number; replaced: number } {
  const replaced = text[caret] === " " ? caret + 1 : caret;
  const space = caret === text.length || replaced > caret ? " " : "";
  const inserted = `@${mentionPath(entry)}${space}`;
  return { text: text.slice(0, mention.start) + inserted + text.slice(replaced), caret: mention.start + inserted.length, replaced };
}

// A picked path in the text, drawn as one piece: from its @ to its end.
export interface MentionRange {
  readonly start: number;
  readonly end: number;
  readonly path: string;
  readonly folder: boolean;
}

// Match the exact text inserted by the picker, including spaces and folder slashes.
export function knownPaths(entries: readonly WorkspaceEntry[]) {
  const paths = new Set<string>();
  const lengths = new Set<number>();
  for (const entry of entries) {
    const path = mentionPath(entry);
    paths.add(path);
    lengths.add(path.length);
  }
  return { paths, lengths: [...lengths].sort((a, b) => b - a) };
}

// Try only lengths present in the folder, longest first. One deep path must
// not make every @ in a pasted log try hundreds of extra prefixes.
export function mentionRanges(text: string, { paths, lengths }: ReturnType<typeof knownPaths>): MentionRange[] {
  const ranges: MentionRange[] = [];
  let next = 0;
  while (next < text.length) {
    const start = text.indexOf("@", next);
    if (start < 0) break;
    next = start + 1;
    for (const length of lengths) {
      const end = next + length;
      if (end > text.length) continue;
      const path = text.slice(next, end);
      if (!paths.has(path)) continue;
      ranges.push({ start, end, path, folder: path.endsWith("/") });
      next = end;
      break;
    }
  }
  return ranges;
}

// The range the caret sits strictly inside, if any.
export function rangeAround(ranges: readonly MentionRange[], caret: number): MentionRange | undefined {
  return ranges.find((range) => caret > range.start && caret < range.end);
}

// Keeps a caret out of a picked path: inside one, it goes to the edge on the
// side it came from, so moving through the text steps over the path whole.
export function caretOutside(ranges: readonly MentionRange[], caret: number, from: number): number {
  const range = rangeAround(ranges, caret);
  if (!range) return caret;
  return from <= range.start ? range.end : range.start;
}
