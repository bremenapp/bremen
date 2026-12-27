// Since you left (E14): each row says what happened from the task's records,
// "PR #631 · tests pass · 2 Review blocks fixed", the Lead's question, or the
// role that failed, with the marks of the roles that worked under the time.
import { all, click, draw, text, update } from "./support/dom";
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

test("an activity change hides the previous recap even if the next read fails", async () => {
  const host = quiet(setup());
  const snapshot = (time: number) => home({ tasks: [task(1, { last_activity_ms: time,
    status: { kind: "stopped", attention: "error", reason: "error", label: null, detail: "Stopped", resets_ms: null },
  })] });
  const model = await opened(host, snapshot(10));
  const screen = await draw(<NewTaskScreen model={model} />);
  await host.reply("task_recaps", [{ task_id: 1, roles: [coding], failed: coding, failed_exit: 137,
    alone: null, pull_request: null, checks: checks() }]);
  await waitFor(() => text(screen).includes("137"));
  host.auto.home = () => snapshot(20);
  model.refreshHome();
  await waitFor(() => host.count("task_recaps") === 1);
  assert.doesNotMatch(text(screen), /137/);
  await host.fail("task_recaps", "Unavailable");
  assert.doesNotMatch(text(screen), /137/);
  assert.equal(all(screen, ".home-since").length, 1);
});

test("Since you left ranks older tasks by activity without paging the sidebar", async () => {
  const host = quiet(setup());
  const status = { kind: "response_needed", attention: "turn", reason: "question", label: null, detail: "Continue?" };
  const tasks = Array.from({ length: 50 }, (_, i) => task(51 - i, { status, last_activity_ms: 51 - i }));
  const model = await opened(host, home({ tasks, next_before: 2,
    notification_tasks: [{ id: 1, request: "Old project", status }],
  }));
  const screen = await draw(<NewTaskScreen model={model} />);
  await host.reply("task_activity", { 1: 100 });
  await waitFor(() => text(all(screen, ".home-since")[0]).includes("Old project"));
  assert.equal(all(screen, ".home-since").length, 5);
  await waitFor(() => host.count("task_recaps") === 1);
  assert.deepEqual(host.request("task_recaps").task_ids, [1, 51, 50, 49, 48]);
  assert.equal(host.sentCount("older_tasks"), 0);
  assert.equal(model.store.state.home?.next_before, 2);
});

test("opening a loaded older result marks the activity shown in Since you left", async () => {
  const host = quiet(setup());
  const status = { kind: "done", reason: "pull_request_open", label: null, detail: null, resets_ms: null };
  const model = await opened(host, home({ tasks: [task(2)], next_before: 2,
    notification_tasks: [{ id: 1, request: "Finished", status }],
  }));
  model.loadOlderTasks();
  await host.reply("older_tasks", { tasks: [task(1, { status, last_activity_ms: 10 })], next_before: null });
  const screen = await draw(<NewTaskScreen model={model} />);
  await host.reply("task_activity", { 1: 20 });
  await waitFor(() => all(screen, ".home-since").length === 1);
  await model.openListedTask(1);
  assert.equal(model.store.state.seen[1], 20);
});

test("failed activity reads keep known work and retry without reloading folders", async () => {
  const host = quiet(setup());
  const status = { kind: "response_needed", attention: "turn", reason: "question", label: null, detail: "Continue?" };
  const done = { kind: "done", reason: "pull_request_open", label: null, detail: null };
  const model = await opened(host, home({ tasks: [task(3)], next_before: 3,
    notification_tasks: [{ id: 2, request: "Finished", status: done }, { id: 1, request: "Waiting", status }],
  }));
  model.loadOlderTasks();
  await host.reply("older_tasks", { tasks: [task(2, { status: done, last_activity_ms: 10 })], next_before: 2 });
  const screen = await draw(<NewTaskScreen model={model} />);
  await host.fail("task_activity", "Offline");
  await waitFor(() => all(screen, ".home-since").length === 2);
  assert.match(text(screen), /Waiting/);
  await click(screen.querySelector(".home-list button"));
  assert.equal(all(screen, ".home-since").length, 2);
  await host.reply("task_activity", { 1: 20, 2: 10 });
  await waitFor(() => !text(screen).includes("Try again"));
  assert.match(text(all(screen, ".home-since")[0]), /Waiting/);
  assert.equal(host.sentCount("task_folders"), 0);
});

test("an activity refresh failure retains the last confirmed finish until it is read", async () => {
  const host = quiet(setup());
  const status = { kind: "done", reason: "pull_request_open", label: null, detail: null };
  const snapshot = () => home({ tasks: [task(2)], next_before: 2, notification_tasks: [{ id: 1, request: "Finished", status }] });
  const model = await opened(host, snapshot());
  const screen = await draw(<NewTaskScreen model={model} />);
  await host.reply("task_activity", { 1: 30 });
  await waitFor(() => all(screen, ".home-since").length === 1);
  host.auto.home = snapshot;
  model.refreshHome();
  await waitFor(() => host.count("task_activity") === 1);
  await host.fail("task_activity", "Offline");
  await waitFor(() => text(screen).includes("Try again"));
  assert.match(text(screen), /Finished/);
  model.store.set({ seen: { 1: 30 } });
  await waitFor(() => all(screen, ".home-since").length === 0);
});

test("a failed folder read only offers first tries after retry confirms an empty folder", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(2)], next_before: 2 }));
  model.selectProject("/empty");
  const screen = await draw(<NewTaskScreen model={model} />);
  await host.fail("task_folders", "Offline");
  await waitFor(() => text(screen).includes("Try again"));
  assert.equal(all(screen, ".home-try").length, 0);
  await click(screen.querySelector(".home-list button"));
  await host.reply("task_folders", { 1: "/other" });
  await waitFor(() => all(screen, ".home-try").length === 3);
  assert.equal(host.sentCount("task_activity"), 0);
});

test("first tries wait for older folders and never replace an existing project", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(2)], next_before: 2 }));
  model.selectProject("/old");
  const screen = await draw(<NewTaskScreen model={model} />);
  assert.equal(all(screen, ".home-try").length, 0);
  await host.reply("task_folders", { 1: "/old" });
  model.selectProject("/empty");
  await waitFor(() => all(screen, ".home-try").length === 3);
  model.selectProject("/old");
  await waitFor(() => all(screen, ".home-try").length === 0);
  assert.equal(host.sentCount("task_folders"), 1);
});

test("a visible finish is read even with the sidebar hidden", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1, {
    last_activity_ms: 42, status: { kind: "done", reason: "pull_request_open", label: null, detail: null, resets_ms: null },
  })] }));
  if (!model.store.state.sidebarHidden) model.toggleSidebar();
  model.openTask(1);
  assert.equal(model.store.state.seen[1], 42);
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

test("first tries only fill an empty composer, including while an attachment is copying", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.selectProject("/empty");
  model.setNewRequest("Keep my goal");
  const screen = await draw(<NewTaskScreen model={model} />);
  assert.equal(all(screen, ".home-try").length, 0);
  await update(() => { model.setNewRequest(""); });
  assert.equal(all(screen, ".home-try").length, 3);
  await update(() => { model.attach("/note", "new"); });
  assert.equal(all(screen, ".home-try").length, 0);
  await update(async () => {
    await host.reply("import_attachment", { id: "note", name: "note", path: "/note", bytes: 1, sha256: "0" });
  });
  assert.equal(model.store.state.newAttachments.length, 1);
  assert.equal(all(screen, ".home-try").length, 0);
});
