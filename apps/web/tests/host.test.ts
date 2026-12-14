import assert from "node:assert/strict";
import { test } from "node:test";
import { call, NativeFailure, setTransport } from "../src/native/host";
import { requests } from "../src/native/requests";

test("a request carries its operation and omits unset fields", async () => {
  let sent = "";
  setTransport(async (request) => {
    sent = request;
    return { ok: true, data: { error: null } };
  });
  await call(requests.storage());
  assert.deepEqual(JSON.parse(sent), { op: "storage" });
  await call(requests.home()).catch(() => {});
  assert.deepEqual(JSON.parse(sent), { op: "home" });
});

test("core failures keep their message and flags", async () => {
  setTransport(async () => ({ ok: false, error: "Gone", stale_question: true, stale_terminal: true, folder_access: "pending" }));
  await assert.rejects(call(requests.storage()), (error: unknown) => {
    assert.ok(error instanceof NativeFailure);
    assert.equal(error.message, "Gone");
    assert.deepEqual(error.detail, { hostReported: true, staleQuestion: true, staleTerminal: true, folderAccess: "pending", startup: undefined });
    return true;
  });
});

test("a failed open carries its startup kind, and a malformed one only its text", async () => {
  const startup = { kind: "newer_store", path: "/data/tasks.sqlite", saved_schema: 4, supported_schema: 3 };
  setTransport(async () => ({ ok: false, error: "Newer", startup }));
  await assert.rejects(call(requests.open("/data")), (error: unknown) =>
    error instanceof NativeFailure && error.message === "Newer" && JSON.stringify(error.detail.startup) === JSON.stringify(startup));
  setTransport(async () => ({ ok: false, error: "Broken", startup: { kind: "newer_store" } }));
  await assert.rejects(call(requests.open("/data")), (error: unknown) =>
    error instanceof NativeFailure && error.message === "Broken" && error.detail.startup === undefined
    && error.detail.invalidResponse === undefined);
});

test("a reply that breaks the contract is an invalid response", async () => {
  setTransport(async () => ({ ok: true, data: { bytes: "many" } }));
  await assert.rejects(call(requests.storage()), (error: unknown) =>
    error instanceof NativeFailure && error.detail.invalidResponse === true);
});
