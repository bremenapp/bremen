// How a role's Actions list reads: each command once, with its state.
import assert from "node:assert/strict";
import { test } from "node:test";
import type { ApprovalOutcome, CommandRecord, ThreadRender, TrunkBlock } from "../src/native/types";
import { actionRows, commandState, foldedCommands } from "../src/screens/thread/RoleConversation";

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
  // The summary keeps only recent finished commands; the list must not rely on it.
  const render = {
    activity: [line("t1a", "Ran"), line("t1b", "Ran"), line("t1-failed", "Failed", true), line("t2d", "Running"), line("p", "Wrote")],
    work: { all: { phrases: [], commands: [broken], thought: "Worked", now: "Working" } },
  } as unknown as ThreadRender;

  const rows = actionRows(render, blocks);
  assert.deepEqual(rows.steps.map((l) => l.id), ["t1-failed", "p"], "command lines are left to the command list");
  assert.deepEqual(rows.commands.map((c) => commandState(c)), ["unobserved", "failed", "running"]);
});

test("earlier commands fold behind one control and every command stays reachable", () => {
  const ran = (id: string, fields: Partial<CommandRecord> = {}) => record({ id, command: id, ...fields });
  const commands = [ran("a", { running: true }), ran("b", { failed: true }), ran("c"), ran("d"), ran("e", { unobserved: true }), ran("f")];

  // The list holds every command, past the summary's last three.
  const tally = { records: commands, read: [], searches: 0, modified: [], commands: 6, failed: 1, declined: 0 };
  const render = { activity: [], work: { all: { phrases: [], commands: commands.slice(3), thought: "Worked", now: "Working" } } } as unknown as ThreadRender;
  assert.equal(actionRows(render, [{ tools: { id: "t", tally } }]).commands.length, 6);
  // Folded, the last three and a running command stay in view; opening shows the list.
  assert.deepEqual(foldedCommands(commands).map((c) => c.id), ["a", "d", "e", "f"], "the last three and a running command stay in view");
  assert.equal(foldedCommands(commands.slice(3)).length, 3, "three commands fold nothing away");
});

test("every answer the user sent to the call's requests leads the Actions list and never folds", () => {
  const answer = (id: string, outcome: ApprovalOutcome, verb: string, asked: string, reply: string | null = null): TrunkBlock =>
    ({ approval: { id, outcome, verb, asked, question: reply !== null, reply } });
  const tally = { records: [record({ id: "a", command: "cargo test" })], read: [], searches: 0, modified: [], commands: 1, failed: 0, declined: 0 };
  const blocks: TrunkBlock[] = [
    answer("1", "allowed", "Allowed for this session", "cargo test"),
    { work: { id: "w", steps: [{ tools: { id: "t", tally } }] } },
    answer("2", "declined", "Declined", "git push"),
    answer("3", "withdrawn", "Request withdrawn", "Write /a.rs"),
    answer("4", "answered", "Answered", "Which branch?", "main"),
  ];
  const render = { activity: [], work: {} } as unknown as ThreadRender;
  const rows = actionRows(render, blocks);
  assert.deepEqual(rows.answers.map((a) => `${a.verb} ${a.asked}`), [
    "Allowed for this session cargo test", "Declined git push", "Request withdrawn Write /a.rs", "Answered Which branch?",
  ]);
  assert.equal(rows.answers[3]?.reply, "main");
  assert.equal(rows.commands.length, 1);
});
