// The task's diff names who wrote it (E28, E29): a hunk whose added lines one
// role wrote shows that role, a hunk mixing roles or others' lines shows none,
// and the comment box on a role's line says the role wrote it.
import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { DiffView, type LineRole } from "../src/ui/DiffView";

const patch = [
  "diff --git a/a.ts b/a.ts",
  "--- a/a.ts",
  "+++ b/a.ts",
  "@@ -1,2 +1,3 @@ first",
  " one",
  "+two",
  " three",
  "@@ -10,2 +11,4 @@ second",
  " ten",
  "+eleven",
  "+twelve",
  " thirteen",
  "",
].join("\n");
const coding: LineRole = { name: "Coding", symbol: "code" };
const review: LineRole = { name: "Review", symbol: "shield_check" };

test("a hunk one role wrote names it; a hunk with other writers names no one", async () => {
  const view = await draw(<DiffView patch={patch} owners={new Map([[2, coding], [12, coding], [13, review]])} />);
  assert.deepEqual(all(view, ".diff-hunk").map((h) => text(h.querySelector(".diff-hunk-by"))), ["Coding", ""]);
});

test("the comment box on a role's line says the role wrote it", async () => {
  const basis = { kind: "task", baseline: "base", baseBranch: null } as const;
  const view = await draw(<DiffView patch={patch} owners={new Map([[2, coding]])} review={{ task: 1, path: "a.ts", basis }} />);
  await click(all(view, "button").find((b) => b.getAttribute("aria-label") === "Comment on line 2"));
  assert.match(text(view), /Coding wrote this line/);
});
