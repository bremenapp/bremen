// What the Lead's stop row names while a connection or request retry waits,
// and once the Lead stopped on an error.
import assert from "node:assert/strict";
import { test } from "node:test";
import { leadStopLine, requestRetryText, retryClockText, transportStop } from "../src/screens/Composer";
import type { TaskStatus } from "../src/native/types";

const failed = (status: Partial<TaskStatus>): TaskStatus => ({ kind: "stopped", attention: "error", reason: "error", ...status });

test("a CLI that stalled before any model request is named, not the network", () => {
  assert.deepEqual(transportStop("unresponsive", "Codex"), { network: false, title: "Codex not responding", text: "" });
  assert.deepEqual(transportStop("disconnected", "Codex"), { network: true, title: "Offline", text: "Lead continues when the connection is back" });
  for (const reason of ["signed_out", "other", null, undefined] as const) assert.equal(transportStop(reason, "Codex"), null);
});

test("a CLI the retry gave up on is named for how it failed, with the text saved with the task", () => {
  // After a restart Home has no status; the saved text still says why.
  assert.deepEqual(leadStopLine("kept_exiting", "Codex", null, "exit status 1"),
    { title: "Codex keeps exiting", text: "exit status 1" });
  assert.deepEqual(leadStopLine("kept_not_responding", "Claude", failed({ detail: "Execution stopped: no answer" }), "no answer"),
    { title: "Claude not responding", text: "no answer" });
});

test("a labelled stop is titled by its label, with the error under it", () => {
  const cases = [
    ["retry_failed", "Reconnecting stopped"],
    ["stop_check_failed", "Couldn't confirm the run stopped"],
    ["message_not_started", "Message saved, not sent yet"],
  ] as const;
  for (const [label, title] of cases) {
    assert.deepEqual(leadStopLine("other", "Codex", failed({ label, detail: "disk I/O error" }), null),
      { title, text: "disk I/O error" });
  }
  // A worker that stopped has no error of its own, so the row says what to do.
  assert.deepEqual(leadStopLine("other", "Codex", failed({ label: "worker_exited" }), null),
    { title: "Task worker stopped unexpectedly", text: "Confirm the run stopped before you resume." });
});

test("any other Lead error keeps its text, and a lifted sign-out shows no error", () => {
  assert.deepEqual(leadStopLine("other", "Codex", failed({ detail: "Execution stopped: boom" }), "boom"),
    { title: "Lead stopped", text: "Execution stopped: boom" });
  assert.equal(leadStopLine(null, "Codex", failed({ detail: "x" }), null), null);
  assert.equal(leadStopLine("other", "Codex", { kind: "stopped", reason: "interrupted" }, null), null);
});

test("a request retry names the provider whose attempt retries it", () => {
  assert.equal(requestRetryText("Claude"), "Claude request failed");
  assert.equal(requestRetryText("Codex"), "Codex request failed");
});

test("a request retry without a time reads as going now", () => {
  assert.equal(retryClockText(null, 1_000), "Trying again");
  assert.equal(retryClockText(1_000, 1_000), "Trying again");
  assert.match(retryClockText(61_000, 1_000), /^Trying again in /);
});
