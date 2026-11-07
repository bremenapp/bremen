import assert from "node:assert/strict";
import { test } from "node:test";
import { TaskAlerts } from "../src/app/alerts";
import type { NotificationPreferences, TaskNotificationState } from "../src/native/types";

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
