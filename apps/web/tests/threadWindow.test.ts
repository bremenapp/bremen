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

test("Tab past the drawn rows draws a few more on that side, up to the loaded items' ends", async () => {
  const { tabSpan, TAB_ROWS } = await import("../src/screens/thread/window");
  assert.deepEqual(tabSpan({ start: 10, end: 20 }, 40, false), { start: 10, end: 20 + TAB_ROWS });
  assert.deepEqual(tabSpan({ start: 10, end: 39 }, 40, false), { start: 10, end: 40 });
  assert.equal(tabSpan({ start: 10, end: 40 }, 40, false), null);
  assert.deepEqual(tabSpan({ start: 2, end: 20 }, 40, true), { start: 0, end: 20 });
  assert.equal(tabSpan({ start: 0, end: 20 }, 40, true), null);
});

test("a tip is also the element's description, and focusable when it holds the only copy of a fact", async () => {
  const { tipped } = await import("../src/ui/tips");
  assert.deepEqual(tipped(null), {});
  assert.deepEqual(tipped("Why it failed", true), { "data-tip": "Why it failed", "aria-description": "Why it failed", tabIndex: 0 });
  assert.equal(tipped("Hint").tabIndex, undefined);
});

test("Tab keeps drawing rows without a control until one has one, and leaves the thread past the loaded items", async () => {
  const { tabNext, TAB_ROWS } = await import("../src/screens/thread/window");
  assert.equal(tabNext({ start: 0, end: 10 }, 40, false, true), "focus");
  assert.deepEqual(tabNext({ start: 0, end: 10 }, 40, false, false), { start: 0, end: 10 + TAB_ROWS });
  assert.equal(tabNext({ start: 0, end: 40 }, 40, false, false), "leave");
  assert.equal(tabNext({ start: 0, end: 40 }, 40, true, false), "leave");
});
