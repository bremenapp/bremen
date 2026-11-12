// How a role's Actions list reads: each command once, with its state.
import assert from "node:assert/strict";
import { test } from "node:test";
import type { CommandRecord, ThreadRender, TrunkBlock } from "../src/native/types";
import { actionRows, commandState } from "../src/screens/thread/RoleConversation";

const record = (fields: Partial<CommandRecord>): CommandRecord => ({ id: "c", command: "sleep 300", running: false, failed: false, ...fields });

test("a command the call ended before it reported is neither a success nor a failure", () => {
  assert.equal(commandState(record({ unobserved: true })), "unobserved");
  assert.equal(commandState(record({ failed: true })), "failed");
  assert.equal(commandState(record({ running: true })), "running");
  assert.equal(commandState(record({})), "ran");
  // A record saved before the field reads as before.
  assert.equal(commandState(record({ unobserved: undefined })), "ran");
});

test("the Actions list shows each command once and keeps the role's other steps", () => {
  const stopped = record({ id: "a", command: "python3 -m http.server", unobserved: true });
  const broken = record({ id: "b", command: "false", failed: true });
  const live = record({ id: "d", command: "npm run watch", running: true });
  const tally = { read: [], searches: 0, modified: [], commands: 3, failed: 1, declined: 0 };
  const blocks: TrunkBlock[] = [
    { work: { id: "w", steps: [{ tools: { id: "t1", tally: { ...tally, records: [stopped, broken] } } }] } },
    { tools: { id: "t2", tally: { ...tally, records: [live] } } },
  ];
  const line = (id: string, verb: string, failed = false) => ({ id, verb, text: "", mono: false, failed });
  const render = {
    activity: [line("t1a", "Ran"), line("t1b", "Ran"), line("t1-failed", "Failed", true), line("t2d", "Running"), line("p", "Wrote")],
    work: { all: { phrases: [], commands: [stopped, broken], thought: "Worked", now: "Working" } },
  } as unknown as ThreadRender;

  const rows = actionRows(render, blocks);
  assert.deepEqual(rows.steps.map((l) => l.id), ["t1-failed", "p"], "command lines are left to the command list");
  assert.deepEqual(rows.commands.map((c) => commandState(c)), ["unobserved", "failed", "running"]);
});
