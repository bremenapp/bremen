import assert from "node:assert/strict";
import { test } from "node:test";
import { diffLines } from "../src/app/diff";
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
