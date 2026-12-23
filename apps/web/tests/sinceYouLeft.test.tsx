// Since you left (E14): each row says what happened from the task's records,
// "PR #631 · tests pass · 2 Review blocks fixed", the Lead's question, or the
// role that failed, with the marks of the roles that worked under the time.
import { all, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { every, opened, quiet, Scope, setup, shell } from "./support/app";
import { home, task, waitFor } from "./support/shell";
import { NewTaskScreen } from "../src/screens/NewTask";

const lead = { id: "lead", name: "Lead", symbol: "compass" };
const coding = { id: "coding", name: "Coding", symbol: "code" };
const review = { id: "review", name: "Review", symbol: "shield_check" };
const checks = (extra: Record<string, unknown> = {}) => ({ tests: [], review: null, ...extra });

test("rows summarize the result, the question and the failure, with the roles that worked", async () => {
  const host = setup();
  const tasks = [
    task(1, {
      title: "Show worktree steps", last_activity_ms: 3000,
      status: { kind: "done", reason: "pull_request_open", label: null, detail: null, resets_ms: null },
      pull_requests: [{ number: 631, url: "https://example.com/631", state: "open", title: null, additions: null, deletions: null }],
    }),
    task(2, {
      title: "Add a README line", last_activity_ms: 2000,
      status: { kind: "response_needed", attention: "turn", reason: "question", label: null, detail: "Use another role?", resets_ms: null },
    }),
    task(3, {
      title: "Eval memory", last_activity_ms: 1000,
      status: { kind: "stopped", attention: "error", reason: "error", label: null, detail: "Coding exited", resets_ms: null },
    }),
  ];
  Object.assign(host.auto, {
    task_recaps: () => [
      { task_id: 1, roles: [lead, coding, review], failed: null, alone: null, pull_request: null, checks: checks({
        tests: [{ label: "cargo test", passed: true, count: 14, attempt_id: 4, role: coding }],
        review: { attempt_id: 6, role: review, open: 0, fixed: 2 },
      }) },
      { task_id: 2, roles: [lead], failed: null, alone: null, pull_request: null, checks: checks() },
      { task_id: 3, roles: [lead, coding], failed: coding, failed_exit: 137, alone: null, pull_request: null, checks: checks() },
    ],
  });
  const model = await opened(host, home({ tasks }));
  const screen = await draw(<NewTaskScreen model={model} />);
  await waitFor(() => all(screen, ".home-since-roles .role-mark, .home-since-roles svg").length > 0, "role marks");
  const rows = [...all(screen, ".home-since")];
  assert.deepEqual(rows.map((r) => text(r.querySelector(".home-since-summary"))), [
    "PR #631 · tests pass · 2 Review blocks fixed",
    "Lead: Use another role?",
    "Coding failed · exit 137",
  ]);
  assert.deepEqual(rows.map((r) => r.querySelectorAll(".home-since-roles > *").length), [3, 1, 2]);
  assert.deepEqual(host.sent.filter((r) => r.op === "task_recaps").at(-1)?.task_ids, [1, 2, 3]);
});

test("read marks survive a failed check and only purged task IDs are forgotten", async () => {
  const host = setup();
  let saved = '{"1":42,"2":54}';
  shell.commands.defaults_get = ({ key }) => key === "seenActivity" ? saved : null;
  shell.commands.defaults_set = ({ value }) => { saved = String(value); };
  const model = await opened(quiet(host));
  await host.fail("missing_task_ids", "Unavailable");
  assert.deepEqual(JSON.parse(saved), { 1: 42, 2: 54 });
  model.changed(every(Scope.storage));
  await waitFor(() => host.count("missing_task_ids") === 1);
  assert.deepEqual(host.request("missing_task_ids").task_ids, [1, 2]);
  await host.reply("missing_task_ids", [2]);
  await waitFor(() => !("2" in model.store.state.seen));
  assert.deepEqual(JSON.parse(saved), { 1: 42 });
});

test("a saved role never appears as Auto while its catalog is unavailable", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ clients: [{ provider: "claude", executable: "claude", account: "account" }] }));
  model.selectNoFolder();
  model.setNewRequest("Review");
  model.setNewChoice({ kind: "role", id: 3 });
  const screen = await draw(<NewTaskScreen model={model} floating />);
  const send = () => screen.querySelector<HTMLButtonElement>("button.send")!;
  assert.match(text(screen), /Loading selection/);
  assert.ok(send().disabled);
  await host.fail("crews", "Offline");
  await waitFor(() => text(screen).includes("Selection unavailable"));
  assert.ok(send().disabled);
  model.loadCrews();
  await host.reply("crews", { crews: [], models: [] });
  await waitFor(() => !send().disabled);
  assert.match(text(screen), /Auto/);
  send().click();
  assert.deepEqual(host.request("new_task").who, { kind: "auto" });
});
