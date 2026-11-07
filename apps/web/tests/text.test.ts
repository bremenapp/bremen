import assert from "node:assert/strict";
import { test } from "node:test";
import { taskTitle } from "../src/app/text";

test("a task is named by its first line of prose, not a heading", () => {
  assert.equal(taskTitle("## Goal\nShip the web view\nmore"), "Ship the web view");
  assert.equal(taskTitle("## Goal\n\n### Next"), "Goal");
  assert.equal(taskTitle("  Fix the bug  \n"), "Fix the bug");
  assert.equal(taskTitle("#hashtag first"), "#hashtag first");
  assert.equal(taskTitle(""), "");
});
