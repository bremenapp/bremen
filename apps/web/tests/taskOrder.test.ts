import assert from "node:assert/strict";
import { test } from "node:test";
import { nextNeedingUser, shownTasks } from "../src/app/taskOrder";
import type { TaskNotificationState, TaskRow } from "../src/native/types";

const waiting = (id: number, status: TaskNotificationState["status"]): TaskNotificationState =>
  ({ id, request: "", title: null, status });
const ask = { kind: "response_needed", reason: "question" } as const;

test("the next task needing the user cycles through the island's order", () => {
  const rows = [
    waiting(1, ask),
    waiting(2, { kind: "done", reason: "completed" }),
    waiting(3, { kind: "stopped", reason: "error" }),
    waiting(4, { kind: "stopped", reason: "interrupted" }),
    waiting(5, ask),
  ];
  assert.equal(nextNeedingUser(rows, null), 1);
  assert.equal(nextNeedingUser(rows, 2), 1);
  assert.equal(nextNeedingUser(rows, 1), 3);
  assert.equal(nextNeedingUser(rows, 3), 5);
  assert.equal(nextNeedingUser(rows, 5), 1);
  assert.equal(nextNeedingUser([waiting(1, ask)], 1), null);
  assert.equal(nextNeedingUser([], null), null);
});

test("⌘1–9 count the tasks the sidebar shows: folders first, No folder last, folded skipped", () => {
  const row = (id: number, project: string, noFolder = false) =>
    ({ id, project, no_folder: noFolder }) as TaskRow;
  const rows = [row(1, "/a"), row(2, "/x", true), row(3, "/b"), row(4, "/a")];
  assert.deepEqual(shownTasks(rows, []).map((r) => r.id), [1, 4, 3, 2]);
  assert.deepEqual(shownTasks(rows, ["/a"]).map((r) => r.id), [3, 2]);
  assert.deepEqual(shownTasks(rows, ["no-folder"]).map((r) => r.id), [1, 4, 3]);
});
