import assert from "node:assert/strict";
import { test } from "node:test";
import { menuBarTasks, TaskAlerts, type Alert } from "../src/app/alerts";
import { statusLabel } from "../src/app/text";
import type { HomeReply, NotificationPreferences, TaskNotificationState } from "../src/native/types";
import { home } from "./support/shell";

const prefs: NotificationPreferences = { response_needed: "sound", completed: "silent", failed: "silent" };
const row = (id: number, status: TaskNotificationState["status"]): TaskNotificationState =>
  ({ id, request: `## Goal\nShip ${id}`, title: null, status });

test("the first look never notifies; a change to waiting, done or an error does", () => {
  const alerts = new TaskAlerts();
  assert.deepEqual(alerts.update([row(1, { kind: "running" })], prefs, [], true), []);
  const asked = alerts.update([row(1, { kind: "response_needed", reason: "approval" })], prefs, [], true);
  assert.deepEqual(asked, [{ task: 1, title: "Ship 1", body: "Waiting for your approval", sound: "turn" }]);
  const done = alerts.update([row(1, { kind: "done", reason: "completed" })], prefs, [], true);
  assert.deepEqual(done.map((a) => [a.body, a.sound]), [["Done", null]]);
});

test("a task shown to an active app is heard, not notified, and a muted category stays quiet", () => {
  const alerts = new TaskAlerts();
  alerts.update([row(1, { kind: "running" })], prefs, [1], true);
  // Its question is the sheet's to announce.
  assert.deepEqual(alerts.update([row(1, { kind: "response_needed", reason: "question" })], prefs, [1], true), []);
  alerts.update([row(1, { kind: "running" })], prefs, [1], true);
  assert.deepEqual(alerts.update([row(1, { kind: "done" })], { ...prefs, completed: "off" }, [1], true),
    [{ task: 1, title: "Ship 1", body: "Done", sound: null, shown: true }]);
  const muted = { ...prefs, failed: "off" as const };
  alerts.update([row(2, { kind: "running" })], muted, [], true);
  assert.deepEqual(alerts.update([row(2, { kind: "stopped", reason: "error" })], muted, [], true), []);
});

test("a wait that ends with the task running again says it continued", () => {
  const alerts = new TaskAlerts();
  alerts.update([row(1, { kind: "waiting", resets_ms: Date.now() })], prefs, [], false);
  const resumed = alerts.update([row(1, { kind: "running" })], prefs, [], false);
  assert.deepEqual(resumed.map((a) => a.body), ["Continued after the usage reset"]);
});

type Status = TaskNotificationState["status"];
const named = (id: number, status: Status): TaskNotificationState => ({ id, request: `Task ${id}\nmore`, title: null, status });
const running: Status = null;
const question: Status = { kind: "response_needed", reason: "question", detail: "Keep the label?", resets_ms: null };
const done: Status = { kind: "done", reason: "completed", detail: null, resets_ms: null };
const failed: Status = { kind: "stopped", reason: "error", detail: null, resets_ms: null };
const modes = (mode: NotificationPreferences["completed"]): NotificationPreferences =>
  ({ response_needed: mode, completed: mode, failed: mode });

test("changed files and ready queued messages get short notices", () => {
  assert.equal(TaskAlerts.body({ kind: "response_needed", reason: "workspace_changed", detail: null, resets_ms: null }),
    "Files changed outside this task");
  assert.equal(TaskAlerts.body({ kind: "response_needed", reason: "queued", detail: null, resets_ms: null }),
    "Queued messages are waiting");
});

test("a Lead signed out waits for the user with its own words", () => {
  const status = { kind: "response_needed", reason: "signed_out", detail: null, resets_ms: null } as const;
  assert.equal(TaskAlerts.body(status), "Sign in again to continue");
  assert.equal(statusLabel(status), "Signed out");
});

test("an error alert names a labelled stop by its label", () => {
  assert.equal(TaskAlerts.body(failed), "Stopped on an error");
  assert.equal(TaskAlerts.body({ ...failed, label: "message_not_started", detail: "disk I/O error" }),
    "Message saved, not sent yet");
});

test("the oldest task still alerts once beside 54 newer rows, and only once", () => {
  const alerts = new TaskAlerts();
  const newer = Array.from({ length: 54 }, (_, i) => named(i + 2, running));
  assert.deepEqual(alerts.update([named(1, running), ...newer], prefs, [], false), []);
  assert.deepEqual(alerts.update([named(1, question), ...newer], prefs, [], false),
    [{ task: 1, title: "Task 1", body: "Lead asks: Keep the label?", sound: "turn" }]);
  assert.deepEqual(alerts.update([named(1, question), ...newer], prefs, [], false), []);
  // The task shown to an active app is heard; another finished task notifies.
  assert.deepEqual(alerts.update([named(1, done), named(2, done)], prefs, [1], true), [
    { task: 1, title: "Task 1", body: "Done", sound: null, shown: true },
    { task: 2, title: "Task 2", body: "Done", sound: null },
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

test("waiting for a usage reset notifies, and so does continuing after it", () => {
  const alerts = new TaskAlerts();
  alerts.update([named(4, running)], prefs, [], false);
  const waiting = alerts.update([named(4, { kind: "waiting", reason: "reset", detail: null, resets_ms: 1893456000000 })], prefs, [], false);
  assert.ok(waiting[0]?.body.startsWith("Hit a usage limit · Resumes at "));
  const resumed = alerts.update([named(4, { kind: "running", reason: null, detail: null, resets_ms: null })], prefs, [], false);
  assert.equal(resumed[0]?.body, "Continued after the usage reset");
  assert.deepEqual(alerts.update([named(4, running)], prefs, [], false), []);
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
      row(1, { kind: "response_needed", reason: "approval" }),
      row(2, { kind: "stopped", reason: "error" }),
      row(3, { kind: "done", reason: "completed" }),
      { ...row(4, { kind: "running" }), title: "Build it" },
      row(5, { kind: "stopping" }),
      row(6, null),
    ],
  }) as unknown as HomeReply;
  assert.deepEqual(menuBarTasks(value, 0), {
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
  assert.equal(menuBarTasks(value, 60_000 + 75 * 60_000).running[0]!.detail, "Coding · 1h 15m");
  assert.equal(menuBarTasks(value, 60_000 + 4 * 60_000).running[0]!.detail, "Coding · 4m");
});
