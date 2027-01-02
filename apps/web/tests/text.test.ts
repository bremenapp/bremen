import assert from "node:assert/strict";
import { test } from "node:test";
import { cliCopyLine, cliLoginLine, newerCliReason, recall, taskTitle } from "../src/app/text";
import type { CliCopy } from "../src/native/types";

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

const copy = (fields: Partial<CliCopy>): CliCopy => ({
  version: "0.173.0", installing: null, ready: null, unverified: null, failure: null, new_models: [], requested: false, ...fields,
});

test("Subscriptions shows actions and progress without version numbers", () => {
  assert.equal(cliCopyLine(copy({ version: null, installing: { version: "0.173.0", received: 180_000_000, total: 290_000_000 } }), true),
    "Preparing connection · 180 of 290 MB");
  const installing = { version: "0.174.0", received: 170_807_300, total: 170_807_300 };
  assert.equal(cliCopyLine(copy({ version: null, installing: { ...installing, received: installing.total - 1 } }), true),
    "Preparing connection · 170 of 171 MB");
  assert.equal(cliCopyLine(copy({ version: null, installing }), true), "Finishing setup");
  assert.equal(cliCopyLine(copy({ installing }), true), "Preparing update");
  assert.equal(cliCopyLine(copy({}), true), "");
  assert.equal(cliCopyLine(copy({ version: null }), true), "");
  assert.equal(cliCopyLine(copy({}), false), "");
  assert.equal(cliCopyLine(copy({ ready: "0.174.0" }), true), "Updating after current tasks finish");
  assert.equal(cliCopyLine(copy({ ready: "0.174.0" }), false), "Update available");
  assert.equal(cliCopyLine(copy({ unverified: "0.174.0" }), true), "");
  assert.equal(cliCopyLine(copy({ failure: { version: "0.174.0", message: "", retry_at_ms: null } }), true), "Download cancelled");
  assert.match(cliCopyLine(copy({ failure: { version: "0.174.0", message: "", retry_at_ms: Date.now() } }), true),
    /^Download failed · retrying at \d{1,2}:\d{2}/);
});

test("a model only a newer CLI offers says what it waits for", () => {
  assert.equal(newerCliReason(copy({ ready: "0.174.0" }), "Codex", false), "Needs Codex 0.174.0 · automatic updates are off");
  assert.equal(newerCliReason(copy({ ready: "0.174.0" }), "Codex", true), "Needs Codex 0.174.0 · installs when no Codex role is working");
  assert.equal(newerCliReason(copy({ ready: "0.174.0", requested: true }), "Codex", false), "Needs Codex 0.174.0 · installs when no Codex role is working");
  assert.equal(newerCliReason(copy({ unverified: "0.174.0" }), "Codex", true), "Bremen hasn't verified Codex 0.174.0 yet");
});

test("E84: an unconnected CLI says whether its copy finds a sign-in on this Mac", () => {
  assert.equal(cliLoginLine({ signed_in: true, account: "a@b.c", plan: "max" }), "Signed in on this Mac · a@b.c · Max");
  assert.equal(cliLoginLine({ signed_in: true, account: null, plan: null }), "Signed in on this Mac");
  assert.equal(cliLoginLine({ signed_in: false, account: null, plan: null }), "Not signed in · you sign in once in your browser");
});
