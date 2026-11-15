// What a folded work line of the Lead keeps in sight.
import assert from "node:assert/strict";
import { test } from "node:test";
import type { CommandRecord, ThreadRender } from "../src/native/types";
import { previewCommands } from "../src/screens/thread/blocks";

const record = (id: string): CommandRecord => ({ id, command: `echo ${id}`, running: false, failed: false });
const render = {
  activity: [], files: [], streaming: false,
  work: { w: { phrases: [], commands: [record("a"), record("b"), record("c")], thought: "Worked", now: "Working" } },
} as ThreadRender;

test("a running Lead entry keeps its latest commands under the work line, a finished one drops them", () => {
  assert.deepEqual(previewCommands("w", true, render).map((r) => r.id), ["a", "b", "c"]);
  assert.deepEqual(previewCommands("w", false, render), []);
  assert.deepEqual(previewCommands("missing", true, render), []);
});
