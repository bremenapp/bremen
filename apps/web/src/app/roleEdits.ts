// How a default role's text differs from what Bremen wrote for it: whether
// Teams marks it Edited, the note beside the mark, and the changed lines the
// Compare sheet shows. A role the user made has nothing to compare with.
import type { DiffLine } from "./diff";
import type { RoleDefinition, RoleRevision } from "../native/types";

type RoleDefault = NonNullable<RoleRevision["default"]>;

export interface RoleFieldEdit {
  readonly label: "Name" | "Description" | "Instructions";
  readonly lines: readonly DiffLine[];
}

// The fields that differ from Bremen's default, in the page's order. Each
// carries only its changed lines: removed are the default's, added the role's.
export function roleEdits(definition: RoleDefinition, saved: RoleDefault | null | undefined): RoleFieldEdit[] {
  if (!saved) return [];
  const fields: [RoleFieldEdit["label"], string, string][] = [
    ["Name", saved.name, definition.name],
    ["Description", saved.description ?? "", definition.description ?? ""],
    ["Instructions", saved.instructions, definition.instructions],
  ];
  return fields.flatMap(([label, before, after]) =>
    before.trim() === after.trim() ? [] : [{ label, lines: textDiff(before, after).filter((l) => l.kind !== "context") }]);
}

// The note after Edited: how the default's instructions compare in length, or
// nothing when only the name or description changed.
export function editNote(definition: RoleDefinition, saved: RoleDefault | null | undefined): string | null {
  if (!saved || saved.instructions.trim() === definition.instructions.trim()) return null;
  const before = saved.instructions.trim().length;
  const after = definition.instructions.trim().length;
  if (before < after) return "Bremen's default was shorter";
  if (before > after) return "Bremen's default was longer";
  return "Bremen's default was worded differently";
}

// Line by line, as a patch reads: unchanged lines are context, the old text's
// other lines removed and the new text's added, each removed run before the
// added run that replaces it. Lines are compared without their ends' spaces.
export function textDiff(before: string, after: string): DiffLine[] {
  // Empty text has no lines, so an empty side shows nothing removed or added.
  const split = (text: string) => (text === "" ? [] : text.split("\n"));
  const a = split(before);
  const b = split(after);
  const same = (i: number, j: number) => a[i]!.trim() === b[j]!.trim();
  const width = b.length + 1;
  const size = new Uint32Array((a.length + 1) * width);
  const at = (i: number, j: number) => size[i * width + j] ?? 0;
  for (let i = a.length - 1; i >= 0; i -= 1) {
    for (let j = b.length - 1; j >= 0; j -= 1) {
      size[i * width + j] = same(i, j) ? at(i + 1, j + 1) + 1 : Math.max(at(i + 1, j), at(i, j + 1));
    }
  }
  const out: DiffLine[] = [];
  const push = (kind: DiffLine["kind"], text: string, old: number | null, next: number | null) =>
    out.push({ id: out.length, kind, old, new: next, text });
  // Preferring removal first puts each removed run before the run that replaces it.
  for (let i = 0, j = 0; i < a.length || j < b.length; ) {
    if (i < a.length && j < b.length && same(i, j)) {
      push("context", b[j]!, i + 1, j + 1);
      i += 1;
      j += 1;
    } else if (j >= b.length || (i < a.length && at(i + 1, j) >= at(i, j + 1))) {
      push("removed", a[i]!, i + 1, null);
      i += 1;
    } else {
      push("added", b[j]!, null, j + 1);
      j += 1;
    }
  }
  return out;
}
