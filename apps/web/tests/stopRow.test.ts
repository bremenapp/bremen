// What the Lead's stop row names while a connection or request retry waits.
import assert from "node:assert/strict";
import { test } from "node:test";
import { requestRetryText, retryClockText, transportStop } from "../src/screens/Composer";

test("a CLI that stalled before any model request is named, not the network", () => {
  assert.deepEqual(transportStop("unresponsive", "Codex"), { network: false, text: "Codex not responding" });
  assert.deepEqual(transportStop("disconnected", "Codex"), { network: true, text: "Connection lost" });
  for (const reason of ["signed_out", "other", null, undefined] as const) assert.equal(transportStop(reason, "Codex"), null);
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
