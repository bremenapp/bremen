import assert from "node:assert/strict";
import { test } from "node:test";
import { diffLines, wordRuns } from "../src/app/diff";
import { previewKind } from "../src/app/preview";

const PATCH = [
  "diff --git a/a.rs b/a.rs",
  "index 1..2 100644",
  "--- a/a.rs",
  "+++ b/a.rs",
  "@@ -3,3 +3,4 @@ fn main()",
  " one",
  "-two",
  "+two!",
  "+three",
  " four",
  "\\ No newline at end of file",
  "",
].join("\n");

test("a patch keeps both line numbers and drops its file headers", () => {
  assert.deepEqual(diffLines(PATCH).map((l) => [l.kind, l.old, l.new, l.text]), [
    ["hunk", null, null, "fn main()"],
    ["context", 3, 3, "one"],
    ["removed", 4, null, "two"],
    ["added", null, 4, "two!"],
    ["added", null, 5, "three"],
    ["context", 5, 6, "four"],
  ]);
});

test("a deleted file has only old numbers", () => {
  const lines = diffLines("--- a/x\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n");
  assert.deepEqual(lines.filter((l) => l.kind !== "hunk").map((l) => [l.old, l.new]), [[1, null], [2, null]]);
});

test("previews follow the extension", () => {
  assert.equal(previewKind("site/index.HTML"), "page");
  assert.equal(previewKind("draft.svg"), "page");
  assert.equal(previewKind("shot.png"), "image");
  assert.equal(previewKind("README.md"), "markdown");
  assert.equal(previewKind("fix.patch"), "patch");
  assert.equal(previewKind("main.rs"), null);
  assert.equal(previewKind("folder.d/Makefile"), null);
});

// The runs of every paired line, by the line's text, as [text, changed] pairs.
const runsOf = (before: string[], after: string[]) => {
  const patch = ["@@ -1,9 +1,9 @@", ...before.map((t) => `-${t}`), ...after.map((t) => `+${t}`)].join("\n");
  const lines = diffLines(patch);
  const found = wordRuns(lines);
  return lines.filter((l) => l.kind !== "hunk").map((l) => found.get(l.id)?.map((r) => [r.text, r.changed]));
};

test("only the words that differ are marked in a paired line", () => {
  assert.deepEqual(runsOf(["let total = price * count;"], ["let total = price * qty + tax;"]), [
    [["let total = price * ", false], ["count", true], [";", false]],
    [["let total = price * ", false], ["qty + tax", true], [";", false]],
  ]);
});

test("a space between two changed words is marked with them", () => {
  assert.deepEqual(runsOf(["call one two done"], ["call 1 2 done"])[0], [["call ", false], ["one two", true], [" done", false]]);
});

test("the i-th removed line pairs with the i-th added line, and extras stay whole", () => {
  const [a, b, c, d, e] = runsOf(["const a = 1;", "const b = 2;"], ["const a = 10;", "const b = 20;", "const c = 30;"]);
  assert.deepEqual(a, [["const a = ", false], ["1", true], [";", false]]);
  assert.deepEqual(b, [["const b = ", false], ["2", true], [";", false]]);
  assert.deepEqual(c, [["const a = ", false], ["10", true], [";", false]]);
  assert.deepEqual(d, [["const b = ", false], ["20", true], [";", false]]);
  assert.equal(e, undefined);
});

test("a rewritten line or a lone added or removed line is not compared", () => {
  assert.deepEqual(runsOf(["alpha beta gamma delta"], ["one two three four"]), [undefined, undefined]);
  assert.deepEqual(runsOf([], ["new line"]), [undefined]);
  assert.deepEqual(runsOf(["old line"], []), [undefined]);
});

test("a line of more than 150 words is left whole", () => {
  const long = Array.from({ length: 80 }, (_, i) => `w${i}`).join(" ");
  assert.deepEqual(runsOf([long], [`${long} x`]), [undefined, undefined]);
  const ok = Array.from({ length: 70 }, (_, i) => `w${i}`).join(" ");
  assert.notEqual(runsOf([ok], [`${ok} x`])[0], undefined);
});

test("a patch compares at most 200 pairs", () => {
  const before = Array.from({ length: 250 }, (_, i) => `const v${i} = 1;`);
  const after = Array.from({ length: 250 }, (_, i) => `const v${i} = 2;`);
  const marked = runsOf(before, after).filter(Boolean).length;
  assert.equal(marked, 400);
});

test("Korean words and unchanged lines are handled", () => {
  assert.deepEqual(runsOf(["사용자 이름은 철수 입니다"], ["사용자 이름은 영희 입니다"])[0], [["사용자 이름은 ", false], ["철수", true], [" 입니다", false]]);
});

test("a chunk's estimated height counts the rows its lines wrap to, past their indent", async () => {
  const { chunkHeight } = await import("../src/app/diff");
  const line = (text: string) => ({ id: 0, kind: "added" as const, old: null, new: 1, text });
  const at = (columns: number) => ({ columns, row: 17.4, padding: 4, hunk: 22 });
  assert.equal(chunkHeight([line("short")], at(40)), 4 + 17.4);
  // 100 characters at 40 columns: 40 on the first row, then 38 a row past a 2-column hang.
  assert.equal(chunkHeight([line("x".repeat(100))], at(40)), 4 + 17.4 * 3);
  assert.equal(chunkHeight([line("x".repeat(100))], at(Infinity)), 4 + 17.4, "a preview that does not wrap");
  assert.equal(chunkHeight([{ id: 1, kind: "hunk", old: null, new: null, text: "" }], at(40)), 22);
});
