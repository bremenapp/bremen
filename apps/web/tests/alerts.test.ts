import assert from "node:assert/strict";
import { test } from "node:test";
import { menuBarTasks, TaskAlerts, type Alert } from "../src/app/alerts";
import { stamp } from "../src/app/format";
import { statusLabel } from "../src/app/text";
import type { HomeReply, NotificationPreferences, TaskNotificationState, TaskRecap } from "../src/native/types";
import { home } from "./support/shell";

const prefs: NotificationPreferences = { response_needed: "sound", completed: "silent", failed: "silent" };
const row = (id: number, status: TaskNotificationState["status"]): TaskNotificationState =>
  ({ id, request: `## Goal\nShip ${id}`, title: null, status, limit: null });

test("the first look never notifies; a change to waiting, done or an error does", () => {
  const alerts = new TaskAlerts();
  assert.deepEqual(alerts.update([row(1, { kind: "running" })], prefs, [], true), []);
  const asked = alerts.update([row(1, { kind: "response_needed", attention: "turn", reason: "approval" })], prefs, [], true);
  assert.deepEqual(asked, [{ task: 1, title: "Ship 1", body: "Waiting for your approval", sound: "turn" }]);
  const done = alerts.update([row(1, { kind: "done", reason: "completed" })], prefs, [], true);
  assert.deepEqual(done.map((a) => [a.body, a.sound]), [["Done", null]]);
});

test("a task shown to an active app is heard, not notified, and a muted category stays quiet", () => {
  const alerts = new TaskAlerts();
  alerts.update([row(1, { kind: "running" })], prefs, [1], true);
  // Its question is the sheet's to announce.
  assert.deepEqual(alerts.update([row(1, { kind: "response_needed", attention: "turn", reason: "question" })], prefs, [1], true), []);
  alerts.update([row(1, { kind: "running" })], prefs, [1], true);
  assert.deepEqual(alerts.update([row(1, { kind: "done" })], { ...prefs, completed: "off" }, [1], true),
    [{ task: 1, title: "Ship 1", body: "Done", sound: null, shown: true, recapStatus: { kind: "done" } }]);
  const muted = { ...prefs, failed: "off" as const };
  alerts.update([row(2, { kind: "running" })], muted, [], true);
  assert.deepEqual(alerts.update([row(2, { kind: "stopped", attention: "error", reason: "error" })], muted, [], true), []);
});

test("a task running again after a usage reset posts nothing", () => {
  const alerts = new TaskAlerts();
  alerts.update([row(1, { kind: "waiting", resets_ms: Date.now() })], prefs, [], false);
  assert.deepEqual(alerts.update([row(1, { kind: "running" })], prefs, [], false), []);
});

type Status = TaskNotificationState["status"];
const named = (id: number, status: Status): TaskNotificationState => ({ id, request: `Task ${id}\nmore`, title: null, status, limit: null });
const running: Status = null;
const question: Status = { kind: "response_needed", attention: "turn", reason: "question", detail: "Keep the label?", resets_ms: null };
const done: Status = { kind: "done", reason: "completed", detail: null, resets_ms: null };
const failed: Status = { kind: "stopped", attention: "error", reason: "error", detail: null, resets_ms: null };
const modes = (mode: NotificationPreferences["completed"]): NotificationPreferences =>
  ({ response_needed: mode, completed: mode, failed: mode });

test("changed files and ready queued messages get short notices", () => {
  assert.equal(TaskAlerts.body({ kind: "response_needed", attention: "turn", reason: "workspace_changed", detail: null, resets_ms: null }),
    "Files changed outside this task");
  assert.equal(TaskAlerts.body({ kind: "response_needed", attention: "turn", reason: "queued", detail: null, resets_ms: null }),
    "Queued messages are waiting");
});

test("a Lead signed out waits for the user with its own words", () => {
  const status = { kind: "response_needed", attention: "turn", reason: "signed_out", detail: null, resets_ms: null } as const;
  assert.equal(TaskAlerts.body(status), "Sign in again to continue");
  assert.equal(statusLabel(status), "Signed out");
});

test("an error alert names a labelled stop by its label", () => {
  assert.equal(TaskAlerts.body(failed), "Stopped with an error");
  assert.equal(TaskAlerts.body({ ...failed, label: "message_not_started", detail: "disk I/O error" }),
    "Message saved, not sent yet");
});

test("the oldest task still alerts once beside 54 newer rows, and only once", () => {
  const alerts = new TaskAlerts();
  const newer = Array.from({ length: 54 }, (_, i) => named(i + 2, running));
  assert.deepEqual(alerts.update([named(1, running), ...newer], prefs, [], false), []);
  assert.deepEqual(alerts.update([named(1, question), ...newer], prefs, [], false),
    [{ task: 1, title: "Task 1", body: "Keep the label?", sound: "turn", recapStatus: question }]);
  assert.deepEqual(alerts.update([named(1, question), ...newer], prefs, [], false), []);
  // The task shown to an active app is heard; another finished task notifies.
  assert.deepEqual(alerts.update([named(1, done), named(2, done)], prefs, [1], true), [
    { task: 1, title: "Task 1", body: "Done", sound: null, shown: true, recapStatus: done },
    { task: 2, title: "Task 2", body: "Done", sound: null, recapStatus: done },
  ]);
  assert.deepEqual(alerts.update([named(1, done), named(2, done)], prefs, [], false), []);
});

test("every category takes every delivery mode, a finish rings done and the rest turn, and a muted change is consumed", () => {
  const alerts = new TaskAlerts();
  for (const mode of ["off", "silent", "sound"] as const) {
    const states: Status[] = [question, done, failed];
    for (const state of states) {
      alerts.update([named(1, running)], modes(mode), [], false);
      const result: Alert[] = alerts.update([named(1, state)], modes(mode), [], false);
      assert.equal(result.length, mode === "off" ? 0 : 1);
      if (result[0]) assert.equal(result[0].sound, mode !== "sound" ? null : state === done ? "done" : "turn");
      assert.deepEqual(alerts.update([named(1, state)], prefs, [], false), []);
    }
  }
});

test("turning off completions keeps questions and errors", () => {
  const alerts = new TaskAlerts();
  const mixed: NotificationPreferences = { response_needed: "sound", completed: "off", failed: "silent" };
  alerts.update([named(1, running), named(2, running), named(3, running)], mixed, [], false);
  const result = alerts.update([named(1, question), named(2, done), named(3, failed)], mixed, [], false);
  assert.deepEqual(result.map((a) => a.task), [1, 3]);
  assert.deepEqual(result.map((a) => a.sound), ["turn", null]);
});

test("enabling a category consumes a change whose muted Home update was coalesced", () => {
  const alerts = new TaskAlerts();
  alerts.update([named(1, running)], modes("off"), [], false);
  assert.deepEqual(alerts.update([named(1, question)], prefs, [], false), []);
  alerts.update([named(1, running)], prefs, [], false);
  assert.equal(alerts.update([named(1, question)], prefs, [], false).length, 1);
});

test("waiting for a usage reset with no known window notifies, and continuing after it does not", () => {
  const alerts = new TaskAlerts();
  alerts.update([named(4, running)], prefs, [], false);
  const waiting = alerts.update([named(4, { kind: "waiting", reason: "reset", detail: null, resets_ms: 1893456000000 })], prefs, [], false);
  assert.ok(waiting[0]?.body.startsWith("Hit a usage limit · Resumes at "));
  assert.deepEqual(alerts.update([named(4, { kind: "running", reason: null, detail: null, resets_ms: null })], prefs, [], false), []);
});

test("a removed task starts a fresh baseline, and a restart does not replay history", () => {
  const alerts = new TaskAlerts();
  alerts.update([named(1, running)], prefs, [], false);
  assert.deepEqual(alerts.update([], prefs, [], false), []);
  assert.deepEqual(alerts.update([named(1, done)], prefs, [], false), []);
  assert.deepEqual(new TaskAlerts().update([named(1, failed)], prefs, [], false), []);
});

test("the menu bar lists tasks the badge counts and running tasks by name", () => {
  const value = home({
    notification_tasks: [
      row(1, { kind: "response_needed", attention: "turn", reason: "approval" }),
      row(2, { kind: "stopped", attention: "error", reason: "error" }),
      row(3, { kind: "done", reason: "completed" }),
      { ...row(4, { kind: "running" }), title: "Build it" },
      row(5, { kind: "stopping" }),
      row(6, null),
      { id: 7, request: "No status yet" },
      row(8, { kind: "stopped", reason: "interrupted" }),
    ],
  }) as unknown as HomeReply;
  assert.deepEqual(menuBarTasks(value, 0).tasks, {
    waiting: [
      { id: 1, title: "Ship 1", mark: "turn", detail: statusLabel(value.notification_tasks[0]!.status) },
      { id: 2, title: "Ship 2", mark: "error", detail: statusLabel(value.notification_tasks[1]!.status) },
    ],
    running: [
      { id: 4, title: "Build it", mark: "arc", detail: statusLabel(value.notification_tasks[3]!.status) },
      { id: 5, title: "Ship 5", mark: "arc", detail: statusLabel(value.notification_tasks[4]!.status) },
    ],
  });
});

test("a running task's menu bar detail is its newest role and how long it has worked", () => {
  const value = home({
    notification_tasks: [row(4, { kind: "running" })],
    working_roles: { "4": [
      { attempt_id: 1, role: { id: 1, name: "Lead" }, started_ms: 0 },
      { attempt_id: 2, role: { id: 2, name: "Coding" }, started_ms: 60_000 },
    ] },
  }) as unknown as HomeReply;
  assert.equal(menuBarTasks(value, 60_000 + 75 * 60_000).tasks.running[0]!.detail, "Coding · 1h 15m");
  assert.equal(menuBarTasks(value, 60_000 + 4 * 60_000).tasks.running[0]!.detail, "Coding · 4m");
});

// Tasks stopped by the same provider, account and window.
const RESETS = 1893456000000;
const limited = (id: number, status: Status, account = "work", window: string | null = "five_hour"): TaskNotificationState => ({
  ...named(id, status),
  limit: { provider: "openai", account, window, window_label: window ? "5-hour" : null, resets_ms: RESETS },
});
const asked: Status = { kind: "response_needed", attention: "turn", reason: "limit", detail: null, resets_ms: RESETS };
const waits: Status = { kind: "waiting", reason: "reset", detail: null, resets_ms: RESETS };
const codex = () => new TaskAlerts((id) => (id === "openai" ? "Codex" : id));

test("one limit cause alerts once for every task it stopped, opening the first of them", () => {
  const alerts = codex();
  alerts.update([named(1, running), named(2, running), named(3, running)], prefs, [], false);
  assert.deepEqual(alerts.update([limited(1, asked), limited(2, asked), named(3, running)], prefs, [], false), [
    { task: 1, title: "Codex hit its 5-hour limit", body: `2 tasks are waiting · resets ${stamp(RESETS)}`, sound: "turn" },
  ]);
  // Waiting for the reset, another task joining, and the reset itself stay quiet.
  assert.deepEqual(alerts.update([limited(1, waits), limited(2, waits), named(3, running)], prefs, [], false), []);
  assert.deepEqual(alerts.update([limited(1, waits), limited(2, waits), limited(3, asked)], prefs, [], false), []);
  assert.deepEqual(alerts.update([named(1, running), named(2, running), named(3, running)], prefs, [], false), []);
  // Once nothing waits on it, the cause alerts again.
  assert.deepEqual(alerts.update([named(1, running), named(2, running), limited(3, asked)], prefs, [], false).map((a) => [a.task, a.body]),
    [[3, `1 task is waiting · resets ${stamp(RESETS)}`]]);
});

test("another account or window is another cause, and a limit with no window alerts per task", () => {
  const alerts = codex();
  alerts.update([named(1, running), named(2, running), named(3, running), named(4, running)], prefs, [], false);
  const result = alerts.update([
    limited(1, asked), limited(2, asked, "home"), limited(3, asked, "work", null), limited(4, asked, "work", null),
  ], prefs, [], false);
  assert.deepEqual(result.map((a) => [a.task, a.title, a.body]), [
    [1, "Codex hit its 5-hour limit", `1 task is waiting · resets ${stamp(RESETS)}`],
    [2, "Codex hit its 5-hour limit", `1 task is waiting · resets ${stamp(RESETS)}`],
    [3, "Task 3", "Hit a usage limit"],
    [4, "Task 4", "Hit a usage limit"],
  ]);
});

test("a limit already there at the first look, or on the task an active app shows, posts nothing", () => {
  const alerts = codex();
  assert.deepEqual(alerts.update([limited(1, asked), named(2, running)], prefs, [], false), []);
  assert.deepEqual(alerts.update([limited(1, asked), limited(2, asked)], prefs, [], false), []);
  const shown = codex();
  shown.update([named(1, running), named(2, running)], prefs, [2], true);
  assert.deepEqual(shown.update([limited(1, asked), limited(2, asked)], prefs, [2], true), []);
});

// What the task's records add to its notification, as its card says it.
const recap = (extra: Partial<TaskRecap> = {}): TaskRecap => ({
  task_id: 1, roles: [], checks: { tests: [], review: null }, failed: null, alone: null, pull_request: null, ...extra,
});
const coding = { id: "coding", name: "Coding", symbol: "code" as const };

test("the records name who asks, the PR and tests, and the role that failed", () => {
  assert.equal(TaskAlerts.recorded(question, recap()), "Lead asks: Keep the label?");
  assert.equal(TaskAlerts.recorded(question, recap({ alone: coding })), "Coding asks: Keep the label?");
  const tests = [{ label: "npm test", passed: true, count: 3, attempt_id: 1, role: null }];
  assert.equal(TaskAlerts.recorded(done, recap({ pull_request: 631, checks: { tests, review: null } })),
    "Done · PR #631 · tests pass");
  assert.equal(TaskAlerts.recorded(done, recap({ checks: {
    tests: tests.map(t => ({ ...t, passed: null, count: null })), review: null,
  } })), "Done · test result unknown");
  assert.equal(TaskAlerts.recorded(done, recap({ checks: {
    tests: tests.map(t => ({ ...t, label: "check.sh", project_check: true, count: null })), review: null,
  } })), "Done");
  assert.equal(TaskAlerts.recorded(done, recap()), "Done");
  assert.equal(TaskAlerts.recorded(failed, recap({ failed: coding })), "Coding failed");
  assert.equal(TaskAlerts.recorded(failed, recap()), "Stopped with an error");
  // A labelled stop keeps its label.
  assert.equal(TaskAlerts.recorded({ ...failed, label: "message_not_started" }, recap({ failed: coding })),
    "Message saved, not sent yet");
});

test("a different account or window can stop the same task without an intervening run", () => {
  const alerts = codex();
  const update = (account: string, window: string) =>
    alerts.update([limited(1, asked, account, window)], prefs, [], false);
  assert.equal(update("work", "daily").length, 0);
  assert.equal(update("home", "daily").length, 1);
  assert.equal(update("home", "weekly").length, 1);
  assert.equal(update("home", "weekly").length, 0);
});
