import assert from "node:assert/strict";
import { test } from "node:test";
import { editNote, roleEdits, textDiff } from "../src/app/roleEdits";
import type { RoleDefinition } from "../src/native/types";

const saved = { name: "Coding", description: "Writes code and runs tests", instructions: "Write the change.\nRun the tests." };
const role = (change: Partial<RoleDefinition>): RoleDefinition => ({
  name: "Coding", description: "Writes code and runs tests", instructions: "Write the change.\nRun the tests.",
  speed: "standard", symbol: "code", functions: [], ...change,
});

test("a default role is edited when its name, description or instructions differ from Bremen's", () => {
  assert.deepEqual(roleEdits(role({}), saved), []);
  assert.equal(editNote(role({}), saved), null);
  // Spaces at the ends are not an edit.
  assert.deepEqual(roleEdits(role({ instructions: "Write the change.\nRun the tests.\n" }), saved), []);
  // A changed description alone marks the role edited, with no length note.
  const described = role({ description: "Writes code" });
  assert.deepEqual(roleEdits(described, saved).map((f) => f.label), ["Description"]);
  assert.equal(editNote(described, saved), null);
  const longer = role({ name: "My coder", instructions: "Write the change.\nRun the repo's own tests.\nTouch only the plan's files." });
  assert.deepEqual(roleEdits(longer, saved).map((f) => f.label), ["Name", "Instructions"]);
  assert.equal(editNote(longer, saved), "Bremen's default was shorter");
  assert.equal(editNote(role({ instructions: "Write it." }), saved), "Bremen's default was longer");
  // A role the user made has nothing to compare with.
  assert.deepEqual(roleEdits(longer, null), []);
});

test("the comparison keeps only changed lines, the default's removed before the role's added", () => {
  const edit = roleEdits(role({ instructions: "Write the change.\nRun the repo's own tests.\nTouch only the plan's files." }), saved)[0]!;
  assert.deepEqual(edit.lines.map((l) => [l.kind, l.text]), [
    ["removed", "Run the tests."],
    ["added", "Run the repo's own tests."],
    ["added", "Touch only the plan's files."],
  ]);
  assert.deepEqual(textDiff("a\nb\nc", "a\nc").map((l) => l.kind), ["context", "removed", "context"]);
  assert.deepEqual(textDiff("", "new").map((l) => l.kind), ["added"]);
});
