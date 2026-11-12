// How a role's command row reads: running, failed, ended with its call, or ran.
import assert from "node:assert/strict";
import { test } from "node:test";
import type { CommandRecord } from "../src/native/types";
import { commandState } from "../src/screens/thread/RoleConversation";

const record = (fields: Partial<CommandRecord>): CommandRecord => ({ id: "c", command: "sleep 300", running: false, failed: false, ...fields });

test("a command the call ended before it reported is neither a success nor a failure", () => {
  assert.equal(commandState(record({ unobserved: true })), "unobserved");
  assert.equal(commandState(record({ failed: true })), "failed");
  assert.equal(commandState(record({ running: true })), "running");
  assert.equal(commandState(record({})), "ran");
  // A record saved before the field reads as before.
  assert.equal(commandState(record({ unobserved: undefined })), "ran");
});
