// The result card's test and review rows (E12, E13): the tests roles ran, by
// runner with their passed counts, and Review's result, each opening the call
// it comes from. Nothing in them comes from a model's summary.
import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, setup, changes } from "./support/app";
import { execution, home, storage, task, view, waitFor } from "./support/shell";
import { Result } from "../src/screens/thread/Result";

const done = { kind: "done", reason: "completed", label: null, detail: null, resets_ms: null };
const code = { id: "role-2", name: "Code", symbol: "code" };
const review = { id: "role-3", name: "Review", symbol: "shield_check" };

async function card(checks: Record<string, unknown> | null, file = "README.md", row: Record<string, unknown> = {}, items: unknown[] = [], report: unknown = null) {
  const host = setup();
  const shown = view(items, { result_checks: checks, report });
  Object.assign(host.auto, {
    home: () => home({ tasks: [task(1, { status: done, title: "Add a greeting", ...row })] }),
    storage: () => storage(), task_execution: () => execution(), diff: () => changes(file),
    merge_plan: () => null, pull_request_plan: () => null, poll: () => shown,
  });
  const model = await opened(host, home({ tasks: [task(1, { status: done, title: "Add a greeting", ...row })] }));
  model.openTask(1);
  await host.reply("open_task", shown);
  if (file) await waitFor(() => (pane(model).store.state.changes?.files.length ?? 0) > 0, "changes");
  const opened_: number[] = [];
  pane(model).openCall = (attempt: number) => { opened_.push(attempt); };
  const screen = await draw(<Result task={pane(model)} openFile={() => {}} />);
  return { screen, opened: opened_ };
}

// A loaded role call, so a check row can sign with the model it ran on.
const call = (attempt: number, model: string) => ({
  id: `branch-${attempt}`, ordinal: 0, revision: 1, summary_text: null, render: { activity: [], work: {}, files: [], streaming: false },
  value: { branch: { _0: { attemptID: attempt, title: "", role: "Code", symbol: "code", model, provider: "openai", state: "done", redo: 0, blocks: [] } } },
});

test("passing tests and a passed review each take a row that opens the role's call", async () => {
  const { screen, opened } = await card({
    tests: [
      { label: "cargo test", passed: true, count: 14, attempt_id: 7, role: code },
      { label: "npm test", passed: true, count: 212, attempt_id: 9, role: code },
    ],
    review: { attempt_id: 11, role: review, open: 0, fixed: 2 },
  }, "README.md", {}, [call(9, "gpt-6.1-sol")]);
  const rows = [...all(screen, ".result-check")];
  assert.deepEqual(rows.map((r) => text(r.querySelector(".result-check-text"))), ["Tests pass · cargo test 14, npm test 212", "Review passed · 2 blocks fixed"]);
  // Each row is signed with its role and the model its call ran on (G1).
  assert.equal(text(rows[0]?.querySelector(".result-check-signer")), "Code · GPT-6.1 Sol");
  assert.ok(rows.every((r) => r.classList.contains("passed")));
  await click(rows[0]);
  await click(rows[1]);
  assert.deepEqual(opened, [9, 11]);
});

// The task's record of a call, with the model it was admitted on.
const record = (id: number, model: string) => ({
  submitted_turns: 1, usage: [],
  attempt: { id, account_label: null, assignment: { role: "review", model: { provider: "anthropic", account: "a", product: "claude", model },
    billing: "Subscription", selection: null, writes_workspace: false }, started_ms: 0, ended_ms: 1, outcome: null, stop: null },
});

test("a call the thread has not loaded signs with the model its record names, never the team setting", async () => {
  const { screen } = await card({
    tests: [{ label: "npm test", passed: true, count: 3, attempt_id: 9, role: code }],
    review: { attempt_id: 11, role: review, open: 0, fixed: 0 },
  }, "README.md", {}, [], { account_labels: [], attempts: [record(11, "claude-opus-5-5")], tokens: [] });
  const rows = [...all(screen, ".result-check")];
  assert.equal(text(rows[1]?.querySelector(".result-check-signer")), "Review · Opus 5.5");
  // No loaded item and no record: the role alone.
  assert.equal(text(rows[0]?.querySelector(".result-check-signer")), "Code");
});

test("a failed runner comes first and open review blocks say so", async () => {
  const { screen } = await card({
    tests: [
      { label: "cargo test", passed: true, count: 14, attempt_id: 7, role: code },
      { label: "go test", passed: false, count: null, attempt_id: 8, role: code },
    ],
    review: { attempt_id: 11, role: review, open: 1, fixed: 0 },
  });
  const rows = [...all(screen, ".result-check")];
  assert.deepEqual(rows.map((r) => text(r.querySelector(".result-check-text"))), ["Tests fail · go test, cargo test 14", "Review: 1 block open"]);
  assert.ok(rows.every((r) => r.classList.contains("failed")));
});

test("changed files with no test run say Tests not run, and no review adds no row", async () => {
  const { screen } = await card({ tests: [], review: null });
  assert.deepEqual([...all(screen, ".result-check")].map((r) => text(r)), ["—Tests not run"]);
});

test("a task that changed nothing and ran nothing shows no check rows", async () => {
  const { screen } = await card({ tests: [], review: null }, "");
  assert.equal(all(screen, ".result-check").length, 0);
});

test("a role working alone shows the rows without opening a call, since its turns are the conversation", async () => {
  const quick = { id: "role-1", name: "Quick", symbol: "cursor" };
  const { screen } = await card({
    tests: [{ label: "node --test", passed: true, count: 1, attempt_id: 4, role: quick }],
    review: null,
  }, "README.md", { alone: quick });
  const rows = [...all(screen, ".result-check")];
  assert.deepEqual(rows.map((r) => [text(r.querySelector(".result-check-text")), r.tagName]), [["Tests pass · node --test 1", "DIV"]]);
  // A call the thread has not loaded signs with the role alone when the task has no team.
  assert.equal(text(rows[0]?.querySelector(".result-check-signer")), "Quick");
});
