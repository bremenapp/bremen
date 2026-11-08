import assert from "node:assert/strict";
import { test } from "node:test";
import { menuBarTasks, TaskAlerts, type Alert } from "../src/app/alerts";
import type { HomeReply, NotificationPreferences, TaskNotificationState } from "../src/native/types";
import { home } from "./support/shell";

const prefs: NotificationPreferences = { response_needed: "sound", completed: "silent", failed: "silent" };
const row = (id: number, status: TaskNotificationState["status"]): TaskNotificationState =>
  ({ id, request: `## Goal\nShip ${id}`, title: null, status });

test("the first look never notifies; a change to waiting, done or an error does", () => {
  const alerts = new TaskAlerts();
  assert.deepEqual(alerts.update([row(1, { kind: "running" })], prefs, null, true), []);
  const asked = alerts.update([row(1, { kind: "response_needed", reason: "approval" })], prefs, null, true);
  assert.deepEqual(asked, [{ task: 1, title: "Ship 1", body: "Waiting for your approval", sound: true }]);
  const done = alerts.update([row(1, { kind: "done", reason: "completed" })], prefs, null, true);
  assert.deepEqual(done.map((a) => [a.body, a.sound]), [["Finished", false]]);
});

test("a task shown to an active app and a muted category stay quiet", () => {
  const alerts = new TaskAlerts();
  alerts.update([row(1, { kind: "running" })], prefs, null, true);
  assert.deepEqual(alerts.update([row(1, { kind: "done" })], prefs, 1, true), []);
  const muted = { ...prefs, failed: "off" as const };
  alerts.update([row(2, { kind: "running" })], muted, null, true);
  assert.deepEqual(alerts.update([row(2, { kind: "stopped", reason: "error" })], muted, null, true), []);
});

test("a wait that ends with the task running again says it continued", () => {
  const alerts = new TaskAlerts();
  alerts.update([row(1, { kind: "waiting", resets_ms: Date.now() })], prefs, null, false);
  const resumed = alerts.update([row(1, { kind: "running" })], prefs, null, false);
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

test("the oldest task still alerts once beside 54 newer rows, and only once", () => {
  const alerts = new TaskAlerts();
  const newer = Array.from({ length: 54 }, (_, i) => named(i + 2, running));
  assert.deepEqual(alerts.update([named(1, running), ...newer], prefs, null, false), []);
  assert.deepEqual(alerts.update([named(1, question), ...newer], prefs, null, false),
    [{ task: 1, title: "Task 1", body: "Question: Keep the label?", sound: true }]);
  assert.deepEqual(alerts.update([named(1, question), ...newer], prefs, null, false), []);
  // The task shown to an active app stays quiet; another finished task does not.
  assert.deepEqual(alerts.update([named(1, done), named(2, done)], prefs, 1, true),
    [{ task: 2, title: "Task 2", body: "Finished", sound: false }]);
  assert.deepEqual(alerts.update([named(1, done), named(2, done)], prefs, null, false), []);
});

test("every category takes every delivery mode, and a muted change is consumed", () => {
  const alerts = new TaskAlerts();
  for (const mode of ["off", "silent", "sound"] as const) {
    const states: Status[] = [question, done, failed];
    for (const state of states) {
      alerts.update([named(1, running)], modes(mode), null, false);
      const result: Alert[] = alerts.update([named(1, state)], modes(mode), null, false);
      assert.equal(result.length, mode === "off" ? 0 : 1);
      if (result[0]) assert.equal(result[0].sound, mode === "sound");
      assert.deepEqual(alerts.update([named(1, state)], prefs, null, false), []);
    }
  }
});

test("turning off completions keeps questions and errors", () => {
  const alerts = new TaskAlerts();
  const mixed: NotificationPreferences = { response_needed: "sound", completed: "off", failed: "silent" };
  alerts.update([named(1, running), named(2, running), named(3, running)], mixed, null, false);
  const result = alerts.update([named(1, question), named(2, done), named(3, failed)], mixed, null, false);
  assert.deepEqual(result.map((a) => a.task), [1, 3]);
  assert.deepEqual(result.map((a) => a.sound), [true, false]);
});

test("enabling a category consumes a change whose muted Home update was coalesced", () => {
  const alerts = new TaskAlerts();
  alerts.update([named(1, running)], modes("off"), null, false);
  assert.deepEqual(alerts.update([named(1, question)], prefs, null, false), []);
  alerts.update([named(1, running)], prefs, null, false);
  assert.equal(alerts.update([named(1, question)], prefs, null, false).length, 1);
});

test("waiting for a usage reset notifies, and so does continuing after it", () => {
  const alerts = new TaskAlerts();
  alerts.update([named(4, running)], prefs, null, false);
  const waiting = alerts.update([named(4, { kind: "waiting", reason: "reset", detail: null, resets_ms: 1893456000000 })], prefs, null, false);
  assert.ok(waiting[0]?.body.startsWith("Usage limit reached. Resumes"));
  const resumed = alerts.update([named(4, { kind: "running", reason: null, detail: null, resets_ms: null })], prefs, null, false);
  assert.equal(resumed[0]?.body, "Continued after the usage reset");
  assert.deepEqual(alerts.update([named(4, running)], prefs, null, false), []);
});

test("a removed task starts a fresh baseline, and a restart does not replay history", () => {
  const alerts = new TaskAlerts();
  alerts.update([named(1, running)], prefs, null, false);
  assert.deepEqual(alerts.update([], prefs, null, false), []);
  assert.deepEqual(alerts.update([named(1, done)], prefs, null, false), []);
  assert.deepEqual(new TaskAlerts().update([named(1, failed)], prefs, null, false), []);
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
  assert.deepEqual(menuBarTasks(value), {
    waiting: [{ id: 1, title: "Ship 1" }, { id: 2, title: "Ship 2" }],
    running: [{ id: 4, title: "Build it" }, { id: 5, title: "Ship 5" }],
  });
});
