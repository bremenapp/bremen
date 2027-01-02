// A notification says what the task's card says first (E65): the model reads
// the task's records before posting, and posts the plain line if it cannot.
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, setup, shell } from "./support/app";
import { home, task, waitFor } from "./support/shell";

const row = (status: Record<string, unknown> | null) =>
  home({ notification_tasks: [{ id: 5, request: "Show worktree steps", title: null, status, limit: null }] });
const running = { kind: "running", reason: null, label: null, detail: null, resets_ms: null };
const done = { kind: "done", reason: "pull_request_open", label: null, detail: null, resets_ms: null };
const recap = {
  task_id: 5, roles: [], failed: null, alone: null, pull_request: 631,
  checks: { tests: [{ label: "npm test", passed: true, count: 3, attempt_id: 1, role: null }], review: null },
};
const posted = () => shell.calls.filter((c) => c.cmd === "notify").map((c) => [c.args.title, c.args.body]);

test("a finished task's notification names its PR and tests from its records", async () => {
  const host = setup();
  const model = await opened(host, row(running));
  shell.calls.length = 0;
  model.refreshHome();
  await host.reply("home", row(done));
  assert.deepEqual(host.request("task_recaps").task_ids, [5]);
  await host.reply("task_recaps", [recap]);
  await waitFor(() => posted().length === 1, "notify");
  assert.deepEqual(posted(), [["Show worktree steps", "Done · PR #631 · tests pass"]]);
});

test("without the records the notification still posts its plain line", async () => {
  const host = setup();
  const model = await opened(host, row(running));
  shell.calls.length = 0;
  model.refreshHome();
  await host.reply("home", row(done));
  await host.fail("task_recaps", "cannot read");
  await waitFor(() => posted().length === 1, "notify");
  assert.deepEqual(posted(), [["Show worktree steps", "Done · Pull request open"]]);
});

test("a failed task's notification names the role and the exit code its call ended with", async () => {
  const host = setup();
  const model = await opened(host, row(running));
  shell.calls.length = 0;
  model.refreshHome();
  const failed = { kind: "stopped", reason: "error", label: null, detail: null, resets_ms: null };
  await host.reply("home", row(failed));
  const coding = { id: "role-6", name: "Coding", symbol: "code" };
  await host.reply("task_recaps", [{ ...recap, failed: coding, failed_exit: 137 }]);
  await waitFor(() => posted().length === 1, "notify");
  assert.deepEqual(posted(), [["Show worktree steps", "Coding failed · exit 137"]]);
});

test("opening a finished task before its recap arrives cancels the notification", async () => {
  const host = setup();
  const model = await opened(host, row(running));
  shell.calls.length = 0;
  model.refreshHome();
  await host.reply("home", row(done));
  model.openTask(5);
  model.openSettings();
  await host.reply("task_recaps", [recap]);
  assert.deepEqual(posted(), []);
});

test("a resumed task drops the old notification even if its recap fails", async () => {
  const host = setup();
  const model = await opened(host, row(running));
  shell.calls.length = 0;
  model.refreshHome();
  await host.reply("home", row(done));
  model.refreshHome();
  await host.reply("home", row(running));
  await host.fail("task_recaps", "Unavailable");
  assert.deepEqual(posted(), []);
  model.refreshHome();
  await host.reply("home", row(done));
  await host.reply("task_recaps", [recap]);
  assert.equal(posted().length, 1);
});

test("muting completions while the records load cancels a pending notification", async () => {
  const host = setup();
  const model = await opened(host, row(running));
  shell.calls.length = 0;
  model.refreshHome();
  await host.reply("home", row(done));
  model.refreshHome();
  await host.reply("home", { ...row(done), notifications: { response_needed: "sound", completed: "off", failed: "silent" } });
  await host.reply("task_recaps", [recap]);
  assert.deepEqual(posted(), []);
});

test("an alert waiting on records uses the latest title and permitted sound", async () => {
  const host = setup();
  const model = await opened(host, row(running));
  shell.calls.length = 0;
  model.refreshHome();
  await host.reply("home", { ...row(done), notifications: { response_needed: "sound", completed: "sound", failed: "silent" } });
  model.refreshHome();
  await host.reply("home", home({ notification_tasks: [{ id: 5, request: "Original", title: "Renamed", status: done }] }));
  await host.reply("task_recaps", [recap]);
  assert.deepEqual(posted(), [["Renamed", "Done · PR #631 · tests pass"]]);
  assert.equal(shell.calls.find(c => c.cmd === "notify")?.args.sound, null);
});

test("a question without a recap names only a known speaker", async () => {
  const host = setup();
  const model = await opened(host, row(running));
  shell.calls.length = 0;
  const ask = { kind: "response_needed", reason: "question", detail: "Continue?" };
  for (const tasks of [[], [task(5, { alone: { id: "r1", name: "Coding", symbol: "code" } })]]) {
    model.refreshHome();
    await host.reply("home", { ...row(ask), tasks });
    await host.fail("task_recaps", "Offline");
    model.refreshHome();
    await host.reply("home", row(running));
  }
  assert.deepEqual(posted().map(pair => pair[1]), ["Continue?", "Coding asks: Continue?"]);
});
