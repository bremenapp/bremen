import assert from "node:assert/strict";
import { test } from "node:test";
import { shownTasks, stepFrom } from "../src/app/taskOrder";
import type { TaskRow } from "../src/native/types";

test("⌘1–9 count the tasks the sidebar shows: folders first, No folder last, folded skipped except the open task", () => {
  const row = (id: number, project: string, noFolder = false) =>
    ({ id, project, no_folder: noFolder }) as TaskRow;
  const rows = [row(1, "/a"), row(2, "/x", true), row(3, "/b"), row(4, "/a")];
  assert.deepEqual(shownTasks(rows, [], []).map((r) => r.id), [1, 4, 3, 2]);
  assert.deepEqual(shownTasks(rows, ["/a"], []).map((r) => r.id), [3, 2]);
  assert.deepEqual(shownTasks(rows, ["no-folder"], []).map((r) => r.id), [1, 4, 3]);
  // A folded group keeps the task open in a pane.
  assert.deepEqual(shownTasks(rows, ["/a"], [4]).map((r) => r.id), [4, 3, 2]);
});

test("⇧⌘[ and ⇧⌘] step through the order and wrap", () => {
  const order = [1, 2, 3, 4].map((id) => ({ id }) as TaskRow);
  const at = (current: number | null, step: 1 | -1) => stepFrom(order, current, step)?.id ?? null;
  assert.equal(at(2, 1), 3);
  assert.equal(at(4, 1), 1);
  assert.equal(at(1, -1), 4);
  assert.equal(at(null, 1), 1);
  assert.equal(at(null, -1), 4);
  assert.equal(stepFrom([], null, 1), null);
});
