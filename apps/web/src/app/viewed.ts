// Changed files the user marked as viewed. A mark holds the file's diff as it
// was then, so a later change to the file clears it without anyone clearing
// it. Marks are a reading aid for this Mac: they live in the page's storage,
// by task, and nothing else reads them.
import type { FileChange } from "../native/types";
import { Store } from "./store";
import { readTaskState, writeTaskState } from "./taskStorage";

export type Marks = Readonly<Record<string, string>>;
// Marks changed in this session, by task; others are read from storage.
export const viewed = new Store<{ marks: Readonly<Record<number, Marks>> }>({ marks: {} });

// Omitted patches use both versions from the same workspace comparison.
const signatures = new WeakMap<FileChange, string>();
export function fileSignature(file: FileChange): string {
  let signature = signatures.get(file);
  if (signature === undefined) {
    signature = file.patch != null && !file.patch_omitted
      ? `p${hash(file.patch)}`
      : `s${file.versions ?? ""}:${file.status}:${file.additions ?? "?"}:${file.deletions ?? "?"}`;
    signatures.set(file, signature);
  }
  return signature;
}
// FNV-1a over the UTF-16 units: a fingerprint, not a security check.
export function hash(text: string): string {
  let value = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    value ^= text.charCodeAt(i);
    value = Math.imul(value, 0x01000193);
  }
  return (value >>> 0).toString(16) + text.length.toString(16);
}

// The file after `from` in list order not yet viewed, going round to the top:
// what opens once `from` is marked. Null when every other file is viewed.
export function nextUnviewed(files: readonly FileChange[], from: FileChange, marks: Marks): FileChange | null {
  const at = files.indexOf(from);
  for (let step = 1; step <= files.length; step++) {
    const file = files[(at + step) % files.length]!;
    if (file !== from && !isViewed(marks, file)) return file;
  }
  return null;
}

const key = (task: number) => `viewed:${task}`;
const stored = new Map<number, Marks>();
// A task's marks: this session's, else the saved ones, read once.
export function marksFor(task: number, session = viewed.state.marks): Marks {
  const known = session[task] ?? stored.get(task);
  if (known) return known;
  const marks = readTaskState<Marks>(key(task)) ?? {};
  stored.set(task, marks);
  return marks;
}

// Only a marked file's patch is fingerprinted: hashing every large patch the
// list shows would take tens of milliseconds a file.
export function isViewed(marks: Marks, file: FileChange): boolean {
  const mark = marks[file.display_path];
  return mark !== undefined && mark === fileSignature(file);
}
export function setViewed(task: number, file: FileChange, on: boolean): void {
  const marks = { ...marksFor(task) };
  if (on) marks[file.display_path] = fileSignature(file);
  else delete marks[file.display_path];
  viewed.set((s) => ({ marks: { ...s.marks, [task]: marks } }));
  writeTaskState(key(task), Object.keys(marks).length ? marks : null);
}


export function resetViewed(): void {
  stored.clear();
  viewed.set({ marks: {} });
}

export function forgetViewed(task: number): void {
  stored.delete(task);
  const marks = { ...viewed.state.marks };
  delete marks[task];
  viewed.set({ marks });
  writeTaskState(key(task), null);
}
