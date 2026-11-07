import assert from "node:assert/strict";
import { test } from "node:test";
import { call, NativeFailure, setTransport } from "../src/native/host";
import { requests } from "../src/native/requests";

test("a request carries its operation and omits unset fields", async () => {
  let sent = "";
  setTransport(async (request) => {
    sent = request;
    return JSON.stringify({ ok: true, data: { bytes: null, measured_ms: null, error: null } });
  });
  await call(requests.storage());
  assert.deepEqual(JSON.parse(sent), { op: "storage" });
  await call(requests.home()).catch(() => {});
  assert.deepEqual(JSON.parse(sent), { op: "home" });
});

test("core failures keep their message and flags", async () => {
  setTransport(async () => JSON.stringify({ ok: false, error: "Gone", stale_question: true, folder_access: "pending" }));
  await assert.rejects(call(requests.storage()), (error: unknown) => {
    assert.ok(error instanceof NativeFailure);
    assert.equal(error.message, "Gone");
    assert.deepEqual(error.detail, { staleQuestion: true, folderAccess: "pending" });
    return true;
  });
});

test("a reply that breaks the contract is an invalid response", async () => {
  setTransport(async () => JSON.stringify({ ok: true, data: { bytes: "many" } }));
  await assert.rejects(call(requests.storage()), (error: unknown) =>
    error instanceof NativeFailure && error.detail.invalidResponse === true);
});
