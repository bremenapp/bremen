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

async function card(checks: Record<string, unknown> | null, file = "README.md", row: Record<string, unknown> = {}, edited?: number) {
  const host = setup();
  const shown = view([], { result_checks: checks });
  Object.assign(host.auto, {
    home: () => home({ tasks: [task(1, { status: done, title: "Add a greeting", ...row })] }),
    storage: () => storage(), task_execution: () => execution(), diff: () => ({ ...changes(file), latest_edit_ms: edited }),
    git_status: () => null, pull_request_plan: () => null, poll: () => edited ? view([], { result_checks: {
      ...checks, latest_edit_ms: edited,
      tests: (checks?.tests as { started_ms?: number }[]).map(t => ({ ...t, outdated: t.started_ms !== undefined && t.started_ms < edited })),
    } }) : shown,
  });
  const model = await opened(host, home({ tasks: [task(1, { status: done, title: "Add a greeting", ...row })] }));
  model.openTask(1);
  await host.reply("open_task", shown);
  if (file) await waitFor(() => (pane(model).store.state.changes?.files.length ?? 0) > 0, "changes");
  if (edited) await waitFor(() => pane(model).store.state.resultChecks?.latest_edit_ms === edited, "checks after diff");
  const opened_: number[] = [];
  pane(model).openCall = (attempt: number) => { opened_.push(attempt); };
  const screen = await draw(<Result task={pane(model)} openFile={() => {}} />);
  return { screen, opened: opened_, host };
}

test("passing tests and a passed review each take a row that opens the role's call", async () => {
  const { screen, opened } = await card({
    tests: [
      { label: "cargo test", passed: true, count: 14, attempt_id: 7, role: code },
      { label: "npm test", passed: true, count: 212, attempt_id: 9, role: code, run: { model: "gpt-6.1-sol", effort: "high" } },
    ],
    review: { attempt_id: 11, role: review, open: 0, fixed: 2 },
  });
  const rows = [...all(screen, ".result-check")];
  assert.deepEqual(rows.map((r) => text(r.querySelector(".result-check-text"))), ["Tests pass · cargo test 14", "Tests pass · npm test 212", "Review passed · 2 blocks fixed"]);
  // Each row is signed with its role and the model and effort its call ran on (G1).
  assert.equal(text(rows[1]?.querySelector(".result-check-signer")), "CodeGPT-6.1 Sol · high");
  assert.ok(rows.every((r) => r.classList.contains("passed")));
  await click(rows[0]);
  await click(rows[1]);
  await click(rows[2]);
  assert.deepEqual(opened, [7, 9, 11]);
});

test("a row signs with the run the core recorded for its call, never the team setting", async () => {
  const { screen } = await card({
    tests: [{ label: "npm test", passed: true, count: 3, attempt_id: 9, role: code }],
    review: { attempt_id: 11, role: review, open: 0, fixed: 0, run: { model: "claude-opus-5-5", effort: null } },
  });
  const rows = [...all(screen, ".result-check")];
  // A call recorded before its effort was kept names the model alone.
  assert.equal(text(rows[1]?.querySelector(".result-check-signer")), "ReviewOpus 5.5");
  // No recorded run: the role alone.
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
  assert.deepEqual(rows.map((r) => text(r.querySelector(".result-check-text"))), ["Tests fail · go test", "Tests pass · cargo test 14", "Review: 1 block open"]);
  assert.deepEqual(rows.map(r => r.classList.contains("failed")), [true, false, true]);
});

test("changed files with no recognized tests say so, and no review adds no row", async () => {
  const { screen } = await card({ tests: [], review: null });
  assert.deepEqual([...all(screen, ".result-check")].map((r) => text(r)), ["—No test command recognized"]);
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

test("the card distinguishes draft PRs and missing command records", async () => {
  const { screen } = await card({ tests: [], review: null, has_finished_commands: false }, "a", {
    pull_requests: [{ number: 12, state: "draft", url: "https://github.com/a/b/pull/12" }],
  });
  assert.equal(text(screen.querySelector(".result-check")), "—No finished commands recorded");
  assert.equal(text(screen.querySelector(".result-pr")), "Draft#12");
});

test("a change after the last run no longer reports passing tests", async () => {
  const { screen } = await card({ tests: [
    { label: "cargo test", passed: true, outdated: true, count: 14, attempt_id: 7, role: code },
  ], review: null });
  assert.equal(text(screen.querySelector(".result-check-text")), "Changes since last run · cargo test");
});

test("a failed PR creation stands on its own without a push failure", async () => {
  const { screen } = await card({ tests: [], review: null, pr_create_failed: true }, "");
  assert.equal(text(screen.querySelector(".result-check.failed")), "Couldn’t create the pull request");
});

test("a verification-only task opens only the selected command on demand", async () => {
  const { host, screen } = await card({ tests: [
    { label: "npm test", passed: true, count: 12, attempt_id: 7, tool_id: 101, role: code },
    { label: "cargo test", passed: false, count: 3, attempt_id: 9, tool_id: 102, role: code },
  ], review: null }, "");
  assert.equal(host.count("reference"), 0);
  await click(screen.querySelector('button[aria-label="Show command and output for cargo test"]')!);
  assert.deepEqual(host.request("reference").reference, { kind: "tool", id: 102 });
  await host.reply("reference", "cargo test");
});

test("an ambiguous command and a later local edit cannot show a pass", async () => {
  const { screen } = await card({ tests: [
    { label: "pytest", passed: null, count: null, attempt_id: 1, role: code },
    { label: "npm test", started_ms: 100, passed: true, count: 2, attempt_id: 2, role: code },
  ], review: null }, "local.ts", {}, 101);
  assert.deepEqual([...all(screen, ".result-check-text")].map(r => text(r)),
    ["Result unknown · pytest", "Changes since last run · npm test"]);
});

test("a project check reports its exit status without claiming tests ran", async () => {
  for (const passed of [true, false]) {
    const { screen } = await card({
      tests: [{ label: "check.sh", project_check: true, passed, count: null, attempt_id: 7, role: code }],
      review: null,
    });
    assert.equal(text(screen.querySelector(".result-check-text")), passed ? "Check passed · check.sh" : "Check failed · check.sh");
  }
});
