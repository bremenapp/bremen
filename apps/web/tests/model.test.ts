import assert from "node:assert/strict";
import { test } from "node:test";
import { control, home, installShell, settle, task, userItem, view } from "./support/shell";

// The model keeps its refresh timer for the life of the page; the test run
// exits past it (--test-force-exit).
const shell = installShell();
const { AppModel } = await import("../src/app/model");
const pane = (model: InstanceType<typeof AppModel>) => model.focused()!;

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
  assert.deepEqual(shell.calls.find((c) => c.cmd === "set_status")?.args, { badge: 2, active: false, tasks: { waiting: [], running: [] }, usage: [] });

  model.openTask(7);
  await settle();
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["u1"]);
  assert.equal(pane(model).store.state.connected, true);

  pane(model).setDraft("Again");
  pane(model).sendMessage();
  await settle();
  const message = sent.find((r) => r.op === "action") as { action: Record<string, unknown> };
  assert.equal(message.action.action, "message");
  assert.equal(message.action.text, "Again");
  assert.equal(message.action.reply_to, undefined);
  assert.equal(pane(model).store.state.draft, "");
});

test("a folder's files for @ are read once, then again after a while", async () => {
  let reads = 0;
  shell.core = (request) => {
    if (request.op === "detach") return { ok: true, data: {} };
    assert.equal(request.op, "workspace_files");
    assert.equal(request.path, "/projects/demo");
    reads++;
    return { ok: true, data: { entries: [{ path: "src", folder: true }], truncated: false } };
  };
  const model = new AppModel();
  assert.deepEqual((await model.mentionFiles("/projects/demo")).entries, [{ path: "src", folder: true }]);
  await model.mentionFiles("/projects/demo");
  assert.equal(reads, 1);
  model.visibility(true, true);
  model.visibility(false, false);
  await model.mentionFiles("/projects/demo");
  assert.equal(reads, 2);
});

test("a browser note joins the task's draft with its picture, and the browser opens for the task", async () => {
  shell.commands.bootstrap = () => ({ dataDirectory: "/data" });
  shell.core = (request) => {
    switch (request.op) {
      case "open":
      case "home": return { ok: true, data: home({ tasks: [task(7)] }) };
      case "open_task": return { ok: true, data: view([]) };
      case "task_plan": return { ok: true, data: { goal: "", items: [], decisions: [] } };
      case "detach": return { ok: true, data: { detached: true } };
      case "import_attachment":
        return { ok: true, data: { id: "a1", task_id: 7, name: "Browser note.jpg", path: "/data/attachments/a1.jpg", bytes: 2842, sha256: "0" } };
      default: return { ok: false, error: `No fake reply for ${request.op}` };
    }
  };
  const model = new AppModel();
  await model.open();
  await settle();
  model.openTask(7);
  await settle();
  pane(model).setDraft("Also check the footer.");
  model.browserNote({ task_id: 7, text: "This button overlaps.", paths: ["/tmp/bremen-paste-1/5/Browser note.jpg"] });
  await settle();
  assert.equal(pane(model).store.state.draft, "Also check the footer.\n\nThis button overlaps.");
  assert.deepEqual(pane(model).store.state.attachments.map((a) => a.name), ["Browser note.jpg"]);
  assert.deepEqual(shell.calls.find((c) => c.cmd === "discard_pasted")?.args, { path: "/tmp/bremen-paste-1/5/Browser note.jpg" });

  model.browserNote({ task_id: 7, text: "Check the menu.", paths: [] });
  assert.ok(pane(model).store.state.draft.endsWith("\n\nCheck the menu."));
  assert.match(model.store.state.error ?? "", /without a screenshot/);
  pane(model).openBrowser(20060);
  await settle();
  assert.deepEqual(shell.calls.find((c) => c.cmd === "open_browser")?.args,
    { task: 7, project: "/projects/demo", url: "http://localhost:20060" });
});
