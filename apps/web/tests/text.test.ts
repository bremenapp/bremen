import assert from "node:assert/strict";
import { test } from "node:test";
import { recall, taskTitle } from "../src/app/text";

test("a task is named by its first line of prose, not a heading", () => {
  assert.equal(taskTitle("## Goal\nShip the web view\nmore"), "Ship the web view");
  assert.equal(taskTitle("## Goal\n\n### Next"), "Goal");
  assert.equal(taskTitle("  Fix the bug  \n"), "Fix the bug");
  assert.equal(taskTitle("#hashtag first"), "#hashtag first");
  assert.equal(taskTitle(""), "");
});

test("↑ in an empty box recalls sent messages newest first; ↓ comes back; an edit ends it", () => {
  const sent = ["first", "second", "third"];
  assert.deepEqual(recall(sent, "", null, "up"), { at: 0, text: "third" });
  assert.deepEqual(recall(sent, "third", 0, "up"), { at: 1, text: "second" });
  assert.deepEqual(recall(sent, "first", 2, "up"), { at: 2, text: "first" });
  assert.deepEqual(recall(sent, "second", 1, "down"), { at: 0, text: "third" });
  assert.deepEqual(recall(sent, "third", 0, "down"), { at: null, text: "" });
  assert.equal(recall(sent, "third!", 0, "up"), null);
  assert.equal(recall(sent, "draft", null, "up"), null);
  assert.equal(recall(sent, "", null, "down"), null);
  assert.equal(recall([], "", null, "up"), null);
});
