import { field, home, task, waitFor } from "./support/shell";
import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { every, Scope, opened, pane, quiet, setup, shell, taskView } from "./support/app";
import { marksFor, setViewed } from "../src/app/viewed";
import { TaskDrafts } from "../src/app/drafts";
import { addComment, addPlanComment, editComment, reviews, reviewMessage } from "../src/app/review";

test("draft recovery isolates stores and keeps a pending receipt until delivery", async () => {
  const data = new Map<string, string>();
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
    get length() { return data.size; },
    key: (i: number) => [...data.keys()][i],
    getItem: (k: string) => data.get(k),
    setItem: (k: string, v: string) => data.set(k, v),
    removeItem: (k: string) => data.delete(k),
  } });
  try {
    const before = new TaskDrafts();
    before.open("a");
    before.rewindExplained(1, 42, "Initial");
    before.writeRewind(1, { checkpoint: 43, text: "Another approach" });
    setViewed(2, { path: [], display_path: "a", status: "modified", patch_omitted: true, versions: "1:2" }, true);
    const edit = { id: 7, expectedText: "original", text: "changed" };
    before.editQueued(1, edit);
    before.remember(1, "one");
    before.attach(1, { name: "a", path: "/a", id: "1" });
    const receipt = before.messageReceipt(1, "one", 7);
    addPlanComment({ task: 2, text: "why", item: { kind: "decision", text: "go", role: null, id: null, state: null } });
    const after = new TaskDrafts();
    assert.deepEqual(after.open("b"), []);
    assert.deepEqual(marksFor(2), {});
    assert.equal(reviews.state.plan.length, 0);
    assert.deepEqual(after.open("a").sort(), [1, 2]);
    assert.deepEqual(after.queueEdit(1), edit);
    after.editQueued(1, null);
    assert.ok(marksFor(2).a);
    assert.equal(after.attachments(1)[0]?.path, "/a");
    assert.equal(reviews.state.plan[0]?.text, "why");
    assert.deepEqual(after.messageReceipt(1, "one", 8), receipt);
    after.remember(1, "two");
    const sent = after.attachments(1);
    after.attach(1, { name: "b", path: "/b", id: "2" });
    after.messageDelivered(1, receipt.id);
    const pending = after.messageReceipt(1, "one + files", 7, { queue: true, input: { text: "one", attachments: sent } });
    after.deliveryStatus(1, pending.id, { error: "Rejected", uncertain: false });
    after.forget(2);
    assert.deepEqual(marksFor(2), {});
    after.open("a");
    assert.equal(after.queueEdit(1), null);
    assert.equal(after.explainedRewind(1), 42);
    assert.deepEqual(after.rewind(1), { checkpoint: 43, text: "Another approach" });
    after.rewindExplained(1, 43, "Another approach");
    assert.equal(after.rewind(1), null);
    assert.equal(after.text(1), "two");
    assert.equal(after.outgoing(1)[0]?.failure?.uncertain, false);
    assert.equal(after.outgoing(1)[0]?.failure?.error, "Rejected");
    assert.equal(after.outgoing(1)[0]?.id, pending.id);
    const direct = after.messageReceipt(1, "same", null, { to: 1 });
    after.messageReceipt(1, "same", null, { to: 2 });
    assert.equal(after.messageReceipt(1, "same", null, { to: 1 }).id, direct.id);
    assert.deepEqual(after.attachments(1).map(a => a.id), ["2"]);
    assert.equal(reviews.state.plan.length, 0);
    assert.deepEqual(after.open("a", true), []);
    assert.equal(data.size, 0);

    before.open("/data");
    const failed = before.messageReceipt(1, "older", 3, { queue: false });
    before.remember(1, "still writing");
    const host = quiet(setup());
    const model = await opened(host);
    assert.deepEqual(model.store.state.drafted, [1]);
    model.openTask(1);
    await host.reply("open_task", taskView("one"));
    assert.equal(pane(model).store.state.draft, "still writing");
    assert.equal(pane(model).store.state.outgoing[0]?.text, "older");
    assert.equal(pane(model).store.state.outgoing[0]?.failure?.uncertain, true);
    pane(model).retryOutgoing(pane(model).store.state.outgoing[0]!.id);
    assert.equal(field(host.request("action"), "action", "message_id"), failed.id);
    await host.reply("action", { control: taskView("one").control });
    assert.equal(pane(model).store.state.draft, "still writing");
    pane(model).sendMessage();
    await host.reply("action", { control: taskView("one").control });
    assert.deepEqual(model.store.state.drafted, []);
    assert.deepEqual(after.open("/data"), []);

    model.setNewRequest("next task");
    model.setNewChoice({ kind: "team", id: 4 });
    model.setBase("refs/heads/topic");
    pane(model).openRole("first-call");
    pane(model).setRoleDraft("for one");
    assert.deepEqual(model.store.state.drafted, [1]);
    pane(model).openRole("second-call");
    assert.equal(pane(model).store.state.roleDraft, "");
    pane(model).setRoleDraft("for two");
    for (const id of ["kept", "expired"]) {
      model.attach("/" + id, "new");
      await host.reply("import_attachment", { id, name: id, path: "/" + id, bytes: 1, sha256: "0" });
    }
    const nextHost = quiet(setup());
    const next = await opened(nextHost);
    next.createTask(() => {});
    assert.equal(nextHost.count("new_task"), 0);
    await nextHost.reply("draft_attachment_ids", ["kept"]);
    assert.deepEqual(next.store.state.newAttachments.map(a => a.id), ["kept"]);
    assert.match(next.store.state.error ?? "", /expired/);
    assert.equal(next.store.state.newRequest, "next task");
    assert.equal(next.store.state.base, "refs/heads/topic");
    assert.deepEqual(next.store.state.newChoice, { kind: "team", id: 4 });
    assert.deepEqual(next.store.state.drafted, [1]);
    next.openTask(1);
    await nextHost.reply("open_task", taskView("again"));
    pane(next).openRole("first-call");
    assert.equal(pane(next).store.state.roleDraft, "for one");
    pane(next).sendMessage(42);
    pane(next).openRole("second-call");
    await nextHost.reply("action", { control: taskView("again").control });
    assert.equal(pane(next).store.state.roleDraft, "for two");
    assert.deepEqual(next.store.state.drafted, [1]);
    pane(next).sendMessage(43);
    await nextHost.reply("action", { control: taskView("again").control });
    assert.deepEqual(next.store.state.drafted, []);
    pane(next).openRole("first-call");
    assert.equal(pane(next).store.state.roleDraft, "");
    next.setNewRequest("");
    assert.equal(data.has('task:"/data":new'), true);
    next.removeNewAttachment("kept");
    await nextHost.reply("discard_draft_attachment", {});
    const selection = JSON.parse(data.get('task:"/data":new')!);
    assert.deepEqual(selection.newAttachments, []);
    assert.equal(selection.newRequest, "");
    assert.equal(selection.base, "refs/heads/topic");
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else Reflect.deleteProperty(globalThis, "localStorage");
  }
});

test("one damaged draft does not block startup or hide valid messages and receipts", async t => {
  const entries = new Map([
    ['task:"/data":draft:1', JSON.stringify({ text: "kept", attachments: [null], roles: { first: null, second: "ok" },
      pending: [null, { id: "saved", text: "sent", reply: null, to: null, queue: true }] })],
    ['task:"/data":draft:2', JSON.stringify({ text: "", attachments: [], pending: {}, roles: [1] })],
    ['task:"/data":draft:3', JSON.stringify({ text: "unaffected", attachments: [] })],
  ]);
  const before = new Map(entries);
  localDrafts(t, entries);
  const model = await opened(quiet(setup()));
  assert.equal(model.store.state.opened, true);
  assert.match(model.store.state.error ?? "", /drafts/);
  assert.deepEqual([...model.store.state.drafted].sort(), [1, 3]);
  assert.equal(model.drafts.text(1), "kept");
  assert.equal(model.drafts.role(1, "second"), "ok");
  assert.equal(model.drafts.outgoing(1)[0]?.id, "saved");
  assert.deepEqual(entries, before);
});

function localDrafts(t: TestContext, entries: Map<string, string>) {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else Reflect.deleteProperty(globalThis, "localStorage");
  });
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
    get length() { return entries.size; }, key: (i: number) => [...entries.keys()][i], getItem: (k: string) => entries.get(k),
    setItem: (k: string, v: string) => entries.set(k, v), removeItem: (k: string) => entries.delete(k),
  } });
}

test("new task and review recovery keep valid entries without rewriting damaged originals", async t => {
  const file = { id: "a", name: "a.txt", path: "/a" };
  const comment = { id: "review", task: 1, text: "check", path: "a", basis: { kind: "task", baseline: null, baseBranch: null },
    lines: [{ id: 0, kind: "added", old: null, new: 1, text: "ok" }] };
  const plan = { id: "plan", task: 1, text: "keep", item: { kind: "decision", id: null, role: null, state: null, text: "go" } };
  const entries = new Map([
    ['task:"/data":new', JSON.stringify({ newRequest: "keep", newAttachments: [null, file, {}], newChoice: { kind: "team" },
      project: "", base: "", attachmentDraftID: crypto.randomUUID() })],
    ['task:"/data":reviews', JSON.stringify({ comments: [null, comment, { ...comment, lines: [null] }],
      plan: [{ ...plan, item: null }, plan] })],
  ]);
  const before = new Map(entries);
  localDrafts(t, entries);
  const host = quiet(setup());
  const model = await opened(host);
  await host.reply("draft_attachment_ids", ["a"]);
  assert.match(model.store.state.error ?? "", /drafts/);
  assert.equal(model.store.state.newRequest, "keep");
  assert.deepEqual(model.store.state.newAttachments, [file]);
  assert.deepEqual(model.store.state.newChoice, { kind: "auto" });
  assert.deepEqual(reviews.state, { comments: [comment], plan: [plan] });
  assert.deepEqual(entries, before);
});

test("Trash keeps notes, viewed files and delivery identity across restart until a confirmed purge", async t => {
  const entries = new Map<string, string>();
  localDrafts(t, entries);
  const first = quiet(setup());
  const model = await opened(first, home({ tasks: [task(1)] }));
  model.drafts.rememberRole(1, "branch-3", "role text");
  const receipt = model.drafts.messageReceipt(1, "uncertain", null, { queue: true });
  model.drafts.remember(1, "lead text");
  model.drafts.writeRewind(1, { checkpoint: 3, text: "Wrong approach" });
  model.drafts.editQueued(1, { id: 4, expectedText: "old", text: "new" });
  addComment({ task: 1, path: "gone", basis: { kind: "task", baseline: null, baseBranch: null },
    lines: [{ id: 1, old: null, new: 1, text: "code", kind: "added" }], text: "", draft: "in progress" });
  model.drafts.attach(1, { id: "a", name: "a.txt", path: "/a" });
  setViewed(1, { path: [], display_path: "a", status: "modified", patch_omitted: true, versions: "1:2" }, true);
  addPlanComment({ task: 1, text: "why", item: { kind: "decision", text: "go", role: null, id: null, state: null } });
  model.trashTask(1);
  await first.reply("trash_task", home());
  const host = quiet(setup());
  shell.commands.defaults_get = ({ key }) => key === "seenActivity" ? '{"1":10,"2":20}' : null;
  t.after(() => { delete shell.commands.defaults_get; });
  const next = await opened(host);
  assert.equal(host.sentCount("missing_task_ids"), 1);
  assert.deepEqual(host.request("missing_task_ids").task_ids, [1, 2]);
  await host.fail("missing_task_ids", "Busy");
  assert.deepEqual(next.store.state.seen, { 1: 10, 2: 20 });
  next.restoreTask(1);
  await host.reply("restore_task", home({ tasks: [task(1)] }));
  assert.equal(next.drafts.text(1), "lead text");
  assert.equal(next.drafts.rewind(1)?.text, "Wrong approach");
  assert.equal(next.drafts.queueEdit(1)?.text, "new");
  assert.equal(reviews.state.comments[0]?.draft, "in progress");
  assert.equal(next.drafts.role(1, "branch-3"), "role text");
  assert.equal(next.drafts.attachments(1)[0]?.id, "a");
  assert.equal(next.drafts.outgoing(1)[0]?.id, receipt.id);
  assert.ok(marksFor(1).a);
  assert.equal(reviews.state.plan[0]?.text, "why");
  assert.equal(host.sentCount("action"), 0);
  next.trashTask(1);
  await host.reply("trash_task", home());
  next.changed(every(Scope.storage));
  await waitFor(() => host.count("missing_task_ids") > 0);
  await host.reply("missing_task_ids", [1]);
  assert.deepEqual(next.store.state.seen, { 2: 20 });
  assert.equal(next.drafts.hasInput(1), false);
  assert.equal(next.drafts.rewind(1), null);
  assert.equal(next.drafts.queueEdit(1), null);
  assert.equal(next.drafts.outgoing(1).length, 0);
  assert.equal(next.drafts.attachments(1).length, 0);
  assert.equal(reviews.state.comments.length, 0);
  assert.equal(reviews.state.plan.length, 0);
  assert.deepEqual(marksFor(1), {});
  assert.equal(entries.has('task:"/data":draft:1'), false);
  assert.equal(entries.has('task:"/data":reviews:1'), false);
});

test("review migration survives an interrupted move and never resurrects discarded comments", t => {
  const key = 'task:"/data":reviews';
  const item = { kind: "decision", id: null, role: null, state: null, text: "go" };
  const plan = [1, 2].map(task => ({ id: String(task), task, text: "old", item }));
  const old = JSON.stringify({ plan, comments: [] });
  const data = new Map([[key, old]]);
  localDrafts(t, data);
  const drafts = new TaskDrafts();
  assert.deepEqual(drafts.open("/data").sort(), [1, 2]);
  editComment("1", "revised");
  assert.equal(JSON.parse(data.get(key)!).plan.length, 1);
  const other = data.get(key);
  editComment("1", "latest");
  assert.equal(data.get(key), other);
  data.set(key, old);
  drafts.open("/data");
  assert.deepEqual(reviews.state.plan.map(c => c.text), ["latest", "old"]);
  drafts.forget(1);
  assert.deepEqual(drafts.open("/data"), [2]);
  assert.equal(data.has(key + ":1"), false);
  editComment("2", "moved");
  assert.equal(data.has(key), false);
  assert.equal(data.has(key + ":2"), true);
  assert.deepEqual(drafts.open("/data", true), []);
  assert.equal(data.size, 0);
});

test("only a rejected message can return to an empty composer with its original files", () => {
  const drafts = new TaskDrafts();
  const input = { text: "edit", attachments: [{ id: "file", name: "a", path: "/a" }] };
  const { id } = drafts.messageReceipt(104, "edit + files", null, { queue: true, input });
  drafts.deliveryStatus(104, id, { error: "Lost", uncertain: true });
  assert.equal(drafts.restoreRejected(104, id), false);
  drafts.deliveryStatus(104, id, { error: "Rejected", uncertain: false });
  drafts.remember(104, "new");
  assert.equal(drafts.restoreRejected(104, id), false);
  drafts.remember(104, "");
  assert.equal(drafts.restoreRejected(104, id), true);
  assert.equal(drafts.text(104), input.text);
  assert.deepEqual(drafts.attachments(104), input.attachments);
  assert.equal(drafts.outgoing(104).length, 0);
});

test("opening older role sends recovers the original IDs without replacing later input", async t => {
  const direct = [2, 3].map(to => ({ id: String(to), to, text: "sent", reply: null }));
  const saved = { text: "sent", attachments: [], roles: { "branch-2": "sent", "branch-3": "new" }, direct };
  localDrafts(t, new Map([['task:"/data":draft:1', JSON.stringify(saved)]]));
  const model = await opened(quiet(setup()));
  assert.equal(model.drafts.text(1), "sent");
  assert.equal(model.drafts.role(1, "branch-2"), "");
  assert.equal(model.drafts.role(1, "branch-3"), "new");
  assert.deepEqual(model.drafts.outgoing(1).map(r => [r.id, r.to, r.failure?.uncertain]), [["2", 2, true], ["3", 3, true]]);
});

test("explicit choices survive closing and restarting before typing, and clear on success", async t => {
  const entries = new Map<string, string>();
  localDrafts(t, entries);
  const info = { git: { uncommitted: 0, branches: [
    { name: "topic", reference: "refs/heads/topic", commit: "abc", current: true, default: false },
  ] }, setup: null };
  const data = home({ clients: [{ provider: "claude", executable: "claude", account: "account" }] });
  const host = quiet(setup());
  const model = await opened(host, data);
  assert.equal(entries.has('task:"/data":new'), false);
  model.selectProject("/work");
  await host.reply("project_info", info);
  model.setBase("refs/heads/topic");
  model.setNewChoice({ kind: "auto" });
  model.openSettings();
  model.startNewTask();
  assert.equal(model.store.state.base, "refs/heads/topic");
  const nextHost = quiet(setup());
  const next = await opened(nextHost, home({ new_task_defaults: { project: "/else", who: { kind: "team", id: 7 } } }));
  await nextHost.reply("project_info", info);
  next.setNewRequest("start");
  next.createTask(() => {});
  const request = nextHost.request("new_task");
  assert.equal(request.project, "/work");
  assert.equal(request.base, "refs/heads/topic");
  assert.deepEqual(request.who, { kind: "auto" });
  await nextHost.reply("new_task", { operation_id: "done", state: "ready", result: {
    task_id: 1, home: data, view: taskView("created"), run_error: null,
  } });
  assert.equal(entries.has('task:"/data":new'), false);
});

test("an unconfirmed review keeps its ID and question through handoff and restart", async t => {
  localDrafts(t, new Map());
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one", { question: "Proceed?", workflow_revision: 7 }));
  pane(model).sendReview("Check this line", () => assert.fail("no confirmation"));
  const id = field(host.request("action"), "action", "message_id");
  await host.reply("action", { control: {} });
  const again = quiet(setup());
  const next = await opened(again);
  next.openTask(1);
  await again.reply("open_task", taskView("one"));
  pane(next).sendToLead("Coding");
  await again.reply("action", { control: taskView("one").control });
  pane(next).sendReview("Check this line", () => {});
  assert.equal(field(again.request("action"), "action", "message_id"), id);
  assert.equal(field(again.request("action"), "action", "reply_to"), 7);
  await again.reply("action", { control: taskView("one").control });
  pane(next).sendReview("Check this line", () => {});
  assert.notEqual(field(again.request("action"), "action", "message_id"), id);
});

test("a saved review from before separate delivery IDs keeps its original ID", async t => {
  const entries = new Map<string, string>();
  localDrafts(t, entries);
  const drafts = new TaskDrafts();
  drafts.open("/data");
  addPlanComment({ task: 1, text: "why", item: { kind: "decision", text: "go", role: null, id: null, state: null } });
  const message = reviewMessage([], reviews.state.plan);
  const original = drafts.messageReceipt(1, message, 3);
  drafts.open("/data");
  drafts.messageReceipt(1, "Other answer", 4);
  assert.equal(drafts.messageReceipt(1, message, 5, { purpose: "review" }).id, original.id);
});

test("a saved checkout owns its text and files across restart before anyone retries", async t => {
  localDrafts(t, new Map());
  const host = quiet(setup());
  const model = await opened(host);
  model.setNewRequest("Start here");
  model.attach("/one", "new");
  await host.reply("import_attachment", { id: "a", name: "one", path: "/one", bytes: 1, sha256: "a" });
  model.createTask(() => {});
  await host.reply("new_task", { operation_id: "a", state: "failed", retained_task_id: 9 });
  assert.equal(model.store.state.newRequest, "");
  assert.deepEqual(model.store.state.newAttachments, []);
  const next = await opened(quiet(setup()));
  assert.equal(next.store.state.newRequest, "");
  assert.deepEqual(next.store.state.newAttachments, []);
});
