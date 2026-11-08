import assert from "node:assert/strict";
import { test } from "node:test";
import type { TrunkEntry } from "../src/app/thread";
import { outlineMarks, outlineShown, readingMark } from "../src/screens/thread/Outline";

const user = (id: string, text: string) => ({ id, value: { user: { text } } }) as unknown as TrunkEntry;
const notice = (id: string) => ({ id, value: { notice: { text: "n" } } }) as unknown as TrunkEntry;

test("marks name each user message by its first line or its first file", () => {
  const files = "\n\nAttached files (saved local copies):\n" + JSON.stringify([{ name: "shot.png", path: "/a/shot.png" }]);
  const marks = outlineMarks([
    user("a", "\n## Goal\nFix the sidebar\nmore"), notice("n"), user("b", `Look${files}`), user("c", files.trimStart() && files),
    user("d", "x".repeat(100)),
  ]);
  assert.deepEqual(marks.map((m) => m.id), ["a", "b", "c", "d"]);
  assert.equal(marks[0]!.line, "Fix the sidebar");
  assert.equal(marks[1]!.line, "Look");
  assert.equal(marks[2]!.line, "shot.png");
  assert.equal(marks[3]!.line.length, 80);
});

test("the outline shows past three window heights with two messages", () => {
  assert.equal(outlineShown(3000, 1000, 2), false);
  assert.equal(outlineShown(3001, 1000, 2), true);
  assert.equal(outlineShown(5000, 1000, 1), false);
  assert.equal(outlineShown(5000, 0, 4), false);
});

test("the mark being read follows the reading line", () => {
  const tops = [0, 900, 2000];
  assert.equal(readingMark(tops, 0, 900, false), 0);
  assert.equal(readingMark(tops, 700, 900, false), 1);
  assert.equal(readingMark(tops, 1800, 900, false), 2);
  assert.equal(readingMark(tops, 100, 900, true), 2);
  assert.equal(readingMark([], 0, 900, false), -1);
});
