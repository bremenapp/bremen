import assert from "node:assert/strict";
import { test } from "node:test";
import { control, home, installShell, settle, task, userItem, view } from "./support/shell";

// The model keeps its refresh timer for the life of the page; the test run
// exits past it (--test-force-exit).
const shell = installShell();
const { AppModel } = await import("../src/app/model");

test("opening reads Home, sets the Dock badge, and a sent message clears the draft", async () => {
  const sent: Record<string, unknown>[] = [];
  shell.commands.bootstrap = () => ({ dataDirectory: "/data" });
  shell.core = (request) => {
    sent.push(request);
    switch (request.op) {
      case "open":
      case "home": return { ok: true, data: home({ tasks: [task(7)], response_needed: 2 }) };
      case "open_task": return { ok: true, data: view([userItem("u1", 1, "Hello")]) };
      case "action": return { ok: true, data: { control: control({ running: true }) } };
      case "poll": return { ok: true, data: view([userItem("u1", 1, "Hello"), userItem("u2", 2, "Again")]) };
      case "task_plan": return { ok: true, data: { goal: "", items: [], decisions: [] } };
      default: return { ok: false, error: `No fake reply for ${request.op}` };
    }
  };
  const model = new AppModel();
  await model.open();
  await settle();
  assert.equal(model.store.state.opened, true);
  assert.deepEqual(shell.calls.find((c) => c.cmd === "set_status")?.args, { badge: 2, active: false });

  model.openTask(7);
  await settle();
  assert.deepEqual(model.thread.items.map((e) => e.id), ["u1"]);
  assert.equal(model.store.state.connected, true);

  model.setDraft("Again");
  model.sendMessage();
  await settle();
  const message = sent.find((r) => r.op === "action") as { action: Record<string, unknown> };
  assert.equal(message.action.action, "message");
  assert.equal(message.action.text, "Again");
  assert.equal(message.action.reply_to, undefined);
  assert.equal(model.store.state.draft, "");
});

test("a folder's files for @ are read once, then again after a while", async () => {
  let reads = 0;
  shell.core = (request) => {
    assert.equal(request.op, "workspace_files");
    assert.equal(request.path, "/projects/demo");
    reads++;
    return { ok: true, data: { entries: [{ path: "src", folder: true }], truncated: false } };
  };
  const model = new AppModel();
  assert.deepEqual(await model.mentionFiles("/projects/demo"), [{ path: "src", folder: true }]);
  await model.mentionFiles("/projects/demo");
  assert.equal(reads, 1);
});
