// When the model reads the core again: change hints, retries after failed
// reads, and quitting.
// Failed reads retry after half a second (RefreshRead in src/app/model.ts).
import assert from "node:assert/strict";
import { test } from "node:test";
import { control, execution, home, sleep, storage, task, userItem, view, waitFor } from "./support/shell";
import { Scope, every, changes, hidden, opened, quiet, setup, shown, shutdownStatus, taskView, usageReport, pane, type Model } from "./support/app";

const burst = (model: Model, scope: number) => {
  for (let i = 0; i < 1000; i++) model.changed(every(scope));
};

test("a burst of task changes shares one poll, and a change during a poll is not lost", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  burst(model, Scope.task);
  await waitFor(() => host.count("poll") === 1, "poll");
  burst(model, Scope.task);
  await sleep(150);
  assert.equal(host.count("poll"), 1);
  await host.reply("poll", taskView("one", {}, { report: usageReport(10) }));
  assert.equal(pane(model).store.state.report?.tokens[0]?.tokens.input_tokens, 10);
  await waitFor(() => host.count("poll") === 1, "the poll for the change during the last one");
  await host.reply("poll", taskView("one"));
  await sleep(1100);
  assert.equal(host.count("poll"), 0);
  // A request in progress holds the poll back.
  pane(model).action({ kind: "run" });
  model.changed(every(Scope.task));
  await sleep(150);
  assert.equal(host.count("poll"), 0);
  await host.reply("action", { control: taskView("one").control });
  await host.reply("poll", taskView("one"));
  // A hidden window drops a late poll and reads nothing until shown.
  pane(model).poll();
  hidden(model);
  await host.reply("poll", taskView("stale"));
  await sleep(150);
  assert.equal(pane(model).store.state.connected, false);
  assert.equal(host.count("poll"), 0);
  shown(model);
  await host.reply("open_task", taskView("fresh"));
  await waitFor(() => host.count("poll") === 1, "poll after reopening");
  await host.reply("poll", taskView("fresh"));
  assert.equal(pane(model).store.state.control?.session, "fresh");
});

test("Home and storage changes read only those, retry a failed read on their own, and task changes never read Home", async () => {
  const host = setup();
  host.auto.task_execution = () => execution();
  host.auto.diff = () => changes("");
  const model = await opened(host);
  // The open reply is Home with storage; neither is read again.
  await sleep(200);
  assert.equal(host.sentCount("home") + host.sentCount("storage"), 0);
  assert.equal(model.store.state.selected, null);
  assert.equal(host.sentCount("poll"), 0);
  hidden(model);

  const changed = home({
    tasks: [task(2, { request: "Background task", state: "Waiting", status: { kind: "response_needed", reason: "question" }, last_activity_ms: 12 })],
    response_needed: 3,
    usage: [{ provider: "openai", account: "a", plan: "pro", windows: [
      { product: "codex", window: "300m", duration_minutes: 300, used_percent: 81, resets_ms: Date.now() + 3_600_000, observed_ms: 12 }] }],
    connection_checks: [{ provider: "codex", stage: "connected", stages: ["checking_login", "connected"], inheritance: [] }],
  });
  burst(model, Scope.home);
  await waitFor(() => host.count("home") === 1, "home");
  model.changed(every(Scope.home));
  await host.reply("home", changed);
  const state = () => model.store.state;
  assert.equal(state().home?.response_needed, 3);
  assert.equal(model.taskRows()[0]?.id, 2);
  assert.equal(state().home?.usage[0]?.windows[0]?.used_percent, 81);
  assert.equal(state().home?.connection_checks?.[0]?.stage, "connected");
  await waitFor(() => host.count("home") === 1, "the Home read for the change during the last one");
  await host.reply("home", changed);
  await sleep(200);
  assert.equal(host.count("home"), 0);
  assert.equal(host.sentCount("poll"), 0);

  // A failed last read recovers with no further change.
  model.changed(every(Scope.home));
  await waitFor(() => host.count("home") === 1, "home");
  await host.fail("home", "database temporarily unavailable");
  await sleep(150);
  assert.equal(host.count("home"), 0);
  assert.equal(state().home?.response_needed, 3);
  await waitFor(() => host.count("home") === 1, "the retried Home read");
  await host.reply("home", { ...changed, response_needed: 4 });
  assert.equal(state().home?.response_needed, 4);
  model.changed(every(Scope.storage));
  await waitFor(() => host.count("storage") === 1, "storage");
  await host.reply("storage", { bytes: 123, measured_ms: 12, error: null });
  assert.equal(state().storage?.bytes, 123);
  assert.equal(host.count("home"), 0);

  shown(model);
  await host.reply("home", changed);
  model.openTask(1);
  await host.reply("open_task", taskView("scope"));
  model.changed(every(Scope.task));
  await waitFor(() => host.count("poll") === 1, "poll");
  await host.reply("poll", taskView("scope"));
  await sleep(200);
  while (host.count("home") > 0) await host.reply("home", changed);
  while (host.count("storage") > 0) await host.reply("storage", storage());
  const homeReads = host.sentCount("home");
  burst(model, Scope.task);
  await waitFor(() => host.count("poll") === 1, "poll");
  await host.reply("poll", taskView("scope"));
  await sleep(200);
  assert.equal(host.sentCount("home"), homeReads);
  assert.equal(host.count("poll"), 0);
});

test("a failed poll reattaches the view after a pause, keeps the thread, draft and receipt, and polls from where it was", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const initial = view([userItem("e1", 1, "Saved progress")]);
  await host.reply("open_task", initial);
  pane(model).setDraft("Preserve this message");
  pane(model).sendMessage();
  const receipt = (host.request("action").action as Record<string, unknown>).message_id;
  await host.fail("action", "Reply lost after message receipt");
  pane(model).poll();
  const cursor = host.request("poll").since_revision;
  await host.fail("poll", "Reopen the task view");
  assert.equal(pane(model).store.state.connected, false);
  assert.equal(pane(model).thread.headRevision, 1);
  await sleep(150);
  assert.equal(host.count("open_task"), 0);
  await waitFor(() => host.count("open_task") === 1, "reattaching open_task");
  assert.equal(host.request("open_task").task_id, 1);
  await host.reply("open_task", view([], { control: control({ session: "renewed" }) }));
  assert.equal(pane(model).store.state.connected, true);
  assert.equal(pane(model).store.state.control?.session, "renewed");
  assert.equal(pane(model).thread.headRevision, 1);
  assert.equal((pane(model).thread.items[0]?.value as { user?: { text: string } }).user?.text, "Saved progress");
  assert.equal(pane(model).store.state.draft, "Preserve this message");
  assert.equal(host.sentCount("action"), 1);
  assert.equal(host.sentCount("prepare_task"), 0);
  await waitFor(() => host.count("poll") === 1, "poll after reattaching");
  assert.equal(host.request("poll").since_revision, cursor);
  assert.equal(host.request("poll").session, "renewed");
  await host.reply("poll", { ...initial, control: control({ session: "renewed" }) });
  pane(model).sendMessage();
  assert.equal((host.request("action").action as Record<string, unknown>).message_id, receipt);
  await host.reply("action", { control: control({ session: "renewed" }) });
  assert.equal(pane(model).store.state.draft, "");
});

test("failed crew and changes reads retry on their own, and again after a cancelled quit", async () => {
  const host = setup();
  host.auto.home = () => home();
  host.auto.storage = () => (storage());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([userItem("e1", 1, "Preserved progress")], { control: control({ session: "auxiliary" }) }));
  await host.fail("task_execution", "Temporary execution snapshot read failure");
  await host.fail("diff", "The workspace writer has not released its lock");
  const state = () => model.store.state;
  assert.equal(pane(model).store.state.connected, true);
  assert.equal(pane(model).store.state.changes, null);
  assert.equal(pane(model).store.state.taskCrew, null);
  await sleep(150);
  assert.equal(host.count("task_execution") + host.count("diff"), 0);
  await waitFor(() => host.count("task_execution") === 1 && host.count("diff") === 1, "retried crew and changes reads");
  const crew = execution("Recovered crew", [{ id: "writing", name: "Writing" }]);
  await host.reply("task_execution", crew);
  await host.reply("diff", changes("a"));
  assert.equal(pane(model).store.state.taskCrew?.name, "Recovered crew");
  assert.equal(pane(model).roleLabel("writing").name, "Writing");
  assert.equal(pane(model).store.state.changes?.files[0]?.display_path, "a");
  assert.equal(pane(model).thread.headRevision, 1);
  assert.equal(host.sentCount("action"), 0);
  assert.equal(host.sentCount("open_task"), 1);
  await sleep(200);
  assert.equal(host.count("task_execution") + host.count("diff"), 0);

  // Replies that arrive while quitting are not applied; cancelling reads them again.
  model.openTask(2);
  await host.reply("open_task", view([], { control: control({ session: "history-auxiliary" }) }));
  assert.equal(host.count("task_execution"), 1);
  assert.equal(host.count("diff"), 1);
  const check = model.checkShutdown();
  await waitFor(() => host.count("shutdown_status") === 1, "shutdown_status");
  await host.reply("task_execution", crew);
  await host.reply("diff", changes("a"));
  assert.equal(state().closing, true);
  assert.equal(pane(model).store.state.taskCrew, null);
  assert.equal(pane(model).store.state.changes, null);
  await host.reply("shutdown_status", shutdownStatus(1));
  assert.equal((await check).running_tasks, 1);
  model.cancelShutdownCheck();
  await waitFor(() => host.count("poll") === 1, "poll");
  await host.reply("poll", view([], { control: control({ session: "history-auxiliary" }) }));
  await waitFor(() => host.count("task_execution") === 1 && host.count("diff") === 1, "crew and changes reads after the cancelled quit");
  assert.equal(host.request("task_execution").task_id, 2);
  assert.equal(host.request("diff").task_id, 2);
  await host.reply("task_execution", crew);
  await host.reply("diff", changes("a"));
  assert.equal(pane(model).store.state.taskCrew?.name, "Recovered crew");
  assert.equal(pane(model).store.state.changes?.files[0]?.display_path, "a");
  assert.equal(host.sentCount("action"), 0);
  assert.equal(host.sentCount("open_task"), 2);
});

test("a reattach that returns after the user moved on or hid the window is dropped, and a hidden window stops retrying", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("first"));
  pane(model).poll();
  await host.fail("poll", "temporary failure");
  await waitFor(() => host.count("open_task") === 1, "reattaching open_task");
  model.openTask(2);
  assert.equal(host.count("open_task"), 2);
  await host.reply("open_task", taskView("stale-retry"));
  assert.equal(model.store.state.selected, 2);
  assert.equal(pane(model).store.state.control === null, true);
  assert.equal(pane(model).store.state.connected, false);
  await host.reply("open_task", taskView("second"));
  pane(model).poll();
  await host.fail("poll", "temporary failure");
  await waitFor(() => host.count("open_task") === 1, "reattaching open_task");
  hidden(model);
  await host.reply("open_task", taskView("hidden-retry"));
  assert.equal(pane(model).store.state.control?.session, "second");
  assert.equal(pane(model).store.state.connected, false);
  const reads = host.sentCount("open_task");
  await sleep(600);
  assert.equal(host.sentCount("open_task"), reads);
});

test("a quit check waits for chained saves, freezes new work, and a cancel or failure unfreezes it", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.setLimits([
    { provider: "openai", account: "first", limits: { "300m": 80 } },
    { provider: "openai", account: "second", limits: { "300m": 70 } },
  ]);
  const first = model.checkShutdown();
  assert.equal(host.count("shutdown_status"), 0);
  await host.reply("set_limits", home());
  await sleep(150);
  assert.equal(host.count("shutdown_status"), 0);
  assert.equal(host.request("set_limits").account, "second");
  await host.reply("set_limits", home());
  await waitFor(() => host.count("shutdown_status") === 1, "shutdown_status");
  await host.reply("shutdown_status", shutdownStatus());
  const idle = await first;
  assert.deepEqual([idle.running_tasks, idle.creating_task, idle.connecting], [0, false, false]);
  assert.equal(model.store.state.closing, true);
  assert.equal(host.sentCount("set_limits"), 2);
  model.cancelShutdownCheck();

  model.openTask(1);
  await host.reply("open_task", taskView("quit"));
  const busy = model.checkShutdown();
  assert.equal(model.store.state.closing, true);
  assert.equal(model.canAct(), false);
  pane(model).action({ kind: "run" });
  model.beginConnection("codex");
  model.createTask(() => {});
  assert.equal(host.count("action") + host.count("begin_connection") + host.count("new_task"), 0);
  await waitFor(() => host.count("shutdown_status") === 1, "shutdown_status");
  await host.reply("shutdown_status", shutdownStatus(51));
  assert.equal((await busy).running_tasks, 51);
  assert.equal(model.store.state.closing, true);
  assert.equal(model.canAct(), false);
  assert.equal(host.sentCount("shutdown"), 0);
  model.changed(every(Scope.all));
  model.cancelShutdownCheck();
  assert.equal(model.store.state.closing, false);
  assert.equal(model.canAct(), true);
  await waitFor(() => host.count("poll") === 1, "poll after the cancelled quit");
  await host.reply("poll", taskView("quit"));

  const failing = model.checkShutdown().then(() => null, (error: unknown) => error);
  await waitFor(() => host.count("shutdown_status") === 1, "shutdown_status");
  await host.fail("shutdown_status", "Could not inspect worker ownership");
  assert.match(String(await failing), /Could not inspect worker ownership/);
  assert.equal(model.store.state.closing, false);
  assert.equal(model.canAct(), true);
  assert.equal(host.sentCount("shutdown"), 0);
  const last = model.checkShutdown();
  await waitFor(() => host.count("shutdown_status") === 1, "shutdown_status");
  await host.reply("shutdown_status", shutdownStatus());
  assert.equal((await last).running_tasks, 0);
});

test("showing the window again reattaches the view and catches the thread up instead of opening it anew", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([userItem("u1", 1, "Hello"), userItem("u2", 2, "Again")], { control: control({ session: "one" }) }));
  const thread = pane(model).thread;
  thread.opened_("u1").add("fold");
  hidden(model);
  shown(model);
  // The reattach carries a fresh full view; the thread keeps its items and folds.
  await host.reply("open_task", view([userItem("u1", 1, "Hello")], { control: control({ session: "two" }) }));
  assert.equal(pane(model).thread, thread);
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["u1", "u2"]);
  assert.ok(pane(model).thread.opened_("u1").has("fold"));
  await waitFor(() => host.count("poll") === 1, "the catch-up poll");
  const poll = host.request("poll");
  assert.deepEqual([poll.session, poll.since_revision], ["two", 2]);
  await host.reply("poll", view([userItem("u3", 3, "New", 3)], { control: control({ session: "two" }), thread: {
    items: [userItem("u3", 3, "New", 3)], deleted: [], total: 3, head_revision: 3, has_earlier: false, queued: [], changes_revision: 0,
  } }));
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["u1", "u2", "u3"]);
});

test("Changes still being written are asked again at a steady pace, and a run's end reads them at once", async () => {
  const host = quiet(setup());
  let updating = true;
  const at: number[] = [];
  host.auto.diff = () => {
    at.push(performance.now());
    return { ...changes(), updating };
  };
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one", { running: true }));
  const reads = () => host.sentCount("diff");
  await waitFor(() => reads() === 1, "the first Changes read");
  // Not a failure: the next asks come a second apart, not twice as far each time.
  await waitFor(() => reads() === 3, "two more Changes reads", 3000);
  const gaps = [at[1]! - at[0]!, at[2]! - at[1]!];
  assert.ok(gaps.every((gap) => gap > 900 && gap < 1400), `steady asks, not a back-off: ${gaps.map(Math.round).join(", ")} ms`);
  assert.equal(pane(model).store.state.changes, null);
  updating = false;
  await waitFor(() => pane(model).store.state.changes !== null, "the written Changes");

  // Stop's own reply ends the run: the finished card's changes are read again
  // without waiting for a poll to see it.
  const before = reads();
  pane(model).action({ kind: "cancel" });
  await host.reply("action", { control: taskView("one").control });
  await waitFor(() => reads() === before + 1, "the Changes read after Stop", 600);
});

test("an unchanged poll keeps the shown snapshots and wakes no screen", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const shown = view([userItem("u1", 1, "Hello")]);
  await host.reply("open_task", structuredClone(shown));
  await sleep(300);
  let published = 0;
  pane(model).store.subscribe(() => published++);
  for (let i = 0; i < 10; i++) {
    pane(model).poll();
    await host.reply("poll", structuredClone(shown));
  }
  assert.equal(published, 0);
});

test("showing the window reads Home once, which carries storage", async () => {
  const host = setup();
  host.auto.home = () => home();
  host.auto.storage = () => storage();
  const model = await opened(host);
  hidden(model);
  shown(model);
  await sleep(300);
  assert.deepEqual([host.sentCount("home"), host.sentCount("storage")], [1, 0]);
});

test("a folder's @ file list leaves once it is stale and another folder is read", async () => {
  const { dropStale } = await import("../src/app/model");
  const lists = new Map([["/old", { at: 1 }], ["/recent", { at: 20 }]]);
  dropStale(lists, 10);
  assert.deepEqual([...lists.keys()], ["/recent"]);
});
