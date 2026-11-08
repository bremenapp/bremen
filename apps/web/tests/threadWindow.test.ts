import assert from "node:assert/strict";
import { test } from "node:test";
import { lastSpan, RowHeights, spanOf, union } from "../src/screens/thread/window";

test("unmeasured rows take the average of the measured ones", () => {
  const heights = new RowHeights();
  heights.fit(680);
  assert.equal(heights.get("a"), 400);
  heights.set("a", 100);
  heights.set("b", 300);
  assert.equal(heights.get("c"), 200);
  heights.set("b", 500);
  assert.equal(heights.get("c"), 300);
  assert.deepEqual(heights.tops(["a", "b", "c"]), [0, 100, 600, 900]);
});

test("a new column width forgets the heights", () => {
  const heights = new RowHeights();
  heights.fit(680);
  heights.set("a", 100);
  heights.fit(680);
  assert.equal(heights.get("a"), 100);
  heights.fit(380);
  assert.equal(heights.get("a"), 400);
});

test("the span holds the rows that reach into the range", () => {
  const tops = [0, 100, 600, 900, 1000];
  assert.deepEqual(spanOf(tops, 0, 50), { start: 0, end: 1 });
  assert.deepEqual(spanOf(tops, 100, 600), { start: 1, end: 2 });
  assert.deepEqual(spanOf(tops, 99, 601), { start: 0, end: 3 });
  // Past either end, the nearest row stays.
  assert.deepEqual(spanOf(tops, 2_000, 3_000), { start: 3, end: 4 });
  assert.deepEqual(spanOf(tops, -500, -100), { start: 0, end: 1 });
  assert.deepEqual(spanOf([0], 0, 100), { start: 0, end: 0 });
});

test("an opening thread draws the rows that fill its last screen", () => {
  const tops = [0, 100, 600, 900, 1000];
  assert.deepEqual(lastSpan(tops, 50), { start: 3, end: 4 });
  assert.deepEqual(lastSpan(tops, 150), { start: 2, end: 4 });
  assert.deepEqual(lastSpan(tops, 401), { start: 1, end: 4 });
  assert.deepEqual(union({ start: 2, end: 3 }, { start: 1, end: 2 }), { start: 1, end: 3 });
});
