// Background task creation: drafts, refresh recovery and retry after a cancelled quit.
import assert from "node:assert/strict";
import { test } from "node:test";
import { creationNews } from "../src/app/text";
import type { TaskCreation } from "../src/native/types";
import { home, pageClock, sleep, task, waitFor } from "./support/shell";
import { Scope, every, hidden, opened, quiet, setup, shutdownStatus, taskView, pane } from "./support/app";

const stages: Record<string, string> = { preparing: "prepare", checking_out: "checkout", ready: "start_lead" };
const creation = (id: string, state: string, extra: Record<string, unknown> = {}, phase = "preparing") =>
  ({ operation_id: id, state, progress: { phase, stage: stages[phase], percent: null, task_id: 9 }, ...extra });

test("a new task is created in the background and opens only when it is ready", async () => {
  const host = quiet(setup());
  const start = home({ tasks: [task(9)] });
  host.auto.home = () => start;
  const model = await opened(host, start);
  const state = () => model.store.state;
  const created = {
    task_id: 1, view: taskView("created"), home: start, run_error: null,
    git_start: { base_branch: "main", base_reference: "refs/heads/main", commit: "abc", source: "local_fallback", fetch_error: "offline", uncommitted: 2 },
  };
  model.setNewRequest("submitted request");
  let dismissed = false;
  model.createTask(() => { dismissed = true; });
  const request = host.request("new_task");
  assert.equal(request.request, "submitted request");
  assert.equal(request.base, "");
  assert.equal("mode" in request, false);
  await host.reply("new_task", creation("c1", "preparing"));
  assert.equal(state().creation?.state, "preparing");
  assert.equal(model.focused(), null);
  // The reserved task is hidden from the sidebar until it can be opened.
  assert.equal(model.taskRows().some((row) => row.id === 9), false);
  model.setNewRequest("edited while creation was pending");
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("c1", "creating", {}, "checking_out"));
  assert.equal(state().creation?.progress?.phase, "checking_out");
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("c1", "ready", { result: created }));
  assert.equal(model.focused()?.id, 1);
  assert.equal(host.sentCount("task_plan"), 0, "the Plan panel is closed");
  assert.equal(pane(model).store.state.connected, true);
  assert.equal(state().creation, null);
  assert.match(state().startNotices[1] ?? "", /main/);
  assert.equal(state().newRequest, "edited while creation was pending");
  assert.equal(dismissed, false);

  // Cancel keeps the draft for another try.
  model.createTask(() => { dismissed = true; });
  await host.reply("new_task", creation("c2", "creating"));
  model.cancelCreation(model.store.state.creation!.operation_id);
  await host.reply("cancel_task_creation", creation("c2", "stopping"));
  assert.equal(state().creation?.state, "stopping");
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("c2", "cancelled", { retained_task_id: null }));
  assert.equal(state().creation, null);
  assert.equal(state().newRequest, "edited while creation was pending");
  assert.equal(dismissed, false);

  // A failure stays on screen with the saved task until closed.
  model.setNewRequest("again");
  model.createTask(() => {});
  await host.reply("new_task", creation("c4", "creating"));
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("c4", "failed", { error: "git failed", retained_task_id: 9 }));
  assert.equal(state().creation?.state, "failed");
  assert.equal(state().creation?.retained_task_id, 9);
  model.dismissCreation();
  assert.equal(state().creation, null);
  assert.equal(state().newRequest, "");

  // One role with no folder: no project or base, and a later Home keeps the choice.
  const alone = home({
    projects: ["/dev/app"], new_task_defaults: { who: { kind: "auto" }, project: "/dev/app" },
    tasks: [task(5, {
      request: "Quick question", project: "/data/chats/task-5", workspace: "/data/chats/task-5",
      alone: { id: "role-3", name: "Research", symbol: "flask" }, no_folder: true,
    })],
  });
  host.auto.home = () => alone;
  model.selectNoFolder();
  model.setNewRequest("another request");
  model.setNewChoice({ kind: "role", id: 3 });
  model.refreshHome();
  await waitFor(() => model.isAlone(5), "the row of a role working alone");
  assert.equal(state().project, "");
  assert.deepEqual(state().newChoice, { kind: "role", id: 3 });
  assert.equal(model.isAlone(1), false);
  assert.equal(model.taskRows().some((row) => row.id === 5), true);
  model.createTask(() => {});
  assert.equal(host.count("new_task"), 0, "the saved role is still loading");
  model.loadCrews();
  await host.fail("crews", "Offline");
  assert.equal(model.whoChoice(), null);
  model.createTask(() => {});
  assert.equal(host.count("new_task"), 0);
  model.loadCrews();
  await host.reply("crews", { crews: [{ kind: "role", value: {
    reference: { id: 3, revision: 1 },
    definition: { name: "Research", instructions: "", speed: "standard", symbol: "flask", functions: [] },
  } }], models: [] });
  model.createTask(() => {});
  const chat = host.request("new_task");
  assert.equal("project" in chat, false);
  assert.equal(chat.base, "");
  assert.deepEqual(chat.who, { kind: "role", id: 3 });
  await host.reply("new_task", creation("c5", "creating"));
  model.cancelCreation(model.store.state.creation!.operation_id);
  await host.reply("cancel_task_creation", creation("c5", "cancelled"));
});

test("Try again on a creation that kept its task never creates another", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.setNewRequest("Check out the big repository");
  model.createTask(() => {});
  await host.reply("new_task", creation("c1", "failed", { error: "checkout failed", retained_task_id: 9 }));
  void model.loadWorkspaceRetry(9);
  await host.fail("workspace_retry_info", "The partial worktree directory is missing");
  assert.deepEqual(model.store.state.workspaceRetries.get(9), { error: "The partial worktree directory is missing" });
  assert.equal(host.sentCount("new_task"), 1);
  assert.equal(model.store.state.creation?.retained_task_id, 9);

  // A retry already read is used as it is.
  const retry = { token: "t", preserved_path: "/data/task-old", checkout_commit: "abc", previous_branch: "task/old" };
  model.loadWorkspaceRetry(9);
  await host.reply("workspace_retry_info", { retry, preserved_paths: [] });
  model.retryWorkspace(9, retry.token);
  await waitFor(() => host.count("retry_workspace") === 1, "the retry");
  assert.equal(host.request("retry_workspace").token, "t");
  assert.equal(host.sentCount("workspace_retry_info"), 2);
  await host.reply("retry_workspace", creation("retry", "creating"));
  const previous = model.store.state.creation!;
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("retry", "ready", {
    result: { task_id: 9, view: taskView("nine"), home: home({ tasks: [task(9)] }), run_error: null },
  }));
  assert.equal(model.store.state.newRequest, "");
  assert.equal(host.sentCount("new_task"), 1);
  model.setNewRequest("Next task");
  model.createTask(() => {});
  await host.reply("new_task", creation("next", "preparing", { progress: null }));
  model.cancelCreation(previous.operation_id);
  assert.equal(host.sentCount("cancel_task_creation"), 0);
  assert.equal(host.sentCount("new_task"), 2);
});

test("a failed creation read retries on its own, once, after a pause, even with the window hidden", async t => {
  const advance = pageClock(t);
  const host = quiet(setup());
  const model = await opened(host);
  model.setNewRequest("Keep preparing this task");
  model.createTask(() => {});
  await host.reply("new_task", { operation_id: "retry-creation", state: "creating" });
  hidden(model);
  for (let i = 0; i < 1000; i++) model.changed(every(Scope.task));
  assert.equal(host.count("poll_task_creation"), 1);
  await host.fail("poll_task_creation", "Temporary creation status failure");
  for (let i = 0; i < 1000; i++) model.changed(every(Scope.task));
  await advance(999);
  assert.equal(host.count("poll_task_creation"), 0);
  assert.equal(model.store.state.creation?.state, "creating");
  await advance(1);
  assert.equal(host.count("poll_task_creation"), 1);
  assert.equal(host.request("poll_task_creation").operation_id, "retry-creation");
  await host.reply("poll_task_creation", { operation_id: "retry-creation", state: "cancelled" });
  assert.equal(model.store.state.creation, null);
  assert.equal(model.store.state.newRequest, "Keep preparing this task");
  const reads = host.sentCount("poll_task_creation");
  await advance(1100);
  assert.equal(host.sentCount("poll_task_creation"), reads);
  assert.equal(host.sentCount("new_task"), 1);
  assert.equal(host.sentCount("action"), 0);
});

test("cancelling Quit restores a creation retry that failed while quitting", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.setNewRequest("Keep preparing after cancelling Quit");
  model.createTask(() => {});
  await host.reply("new_task", { operation_id: "quit-creation", state: "creating" });
  model.changed(every(Scope.task));
  assert.equal(host.count("poll_task_creation"), 1);
  const check = model.checkShutdown();
  assert.equal(model.store.state.closing, true);
  // A failed read cannot schedule its retry while quitting.
  await host.fail("poll_task_creation", "Creation status temporarily unavailable");
  await waitFor(() => host.count("shutdown_status") === 1, "shutdown_status");
  await host.reply("shutdown_status", shutdownStatus(0, true));
  assert.equal((await check).creating_task, true);
  model.cancelShutdownCheck();
  assert.equal(model.store.state.closing, false);
  assert.equal(model.store.state.creation?.state, "creating");
  await sleep(150);
  assert.equal(host.count("poll_task_creation"), 0);
  // Cancelling Quit restores the delayed retry without another change hint.
  await waitFor(() => host.count("poll_task_creation") === 1, "the restored creation read");
  assert.equal(host.request("poll_task_creation").operation_id, "quit-creation");
  await host.reply("poll_task_creation", { operation_id: "quit-creation", state: "cancelled" });
  assert.equal(model.store.state.creation, null);
  assert.equal(host.sentCount("new_task"), 1);
  assert.equal(host.sentCount("action"), 0);
  assert.equal(host.sentCount("shutdown"), 0);
});

test("a refresh keeps who the user picked but applies Home's default before any pick", async () => {
  const host = quiet(setup());
  const team = { kind: "team", id: 7 } as const;
  const bugFix = { kind: "team", id: 3 } as const;
  const auto = { kind: "auto" } as const;
  const start = home({ new_task_defaults: { who: team } });
  host.auto.home = () => start;
  const model = await opened(host, start);
  const choice = () => model.store.state.newChoice;
  assert.deepEqual(choice(), team, "the default applies before any pick");

  host.auto.home = () => home({ new_task_defaults: { who: auto } });
  model.refreshHome();
  await waitFor(() => choice().kind === "auto", "the changed default");

  model.setNewChoice(bugFix);
  const reads = host.sentCount("home");
  model.refreshHome();
  await waitFor(() => host.sentCount("home") > reads, "another Home read");
  await sleep(50);
  assert.deepEqual(choice(), bugFix, "the pick survives a refresh");
});

test("over a task, New task floats and the created task joins the sidebar without taking the screen", async () => {
  const host = quiet(setup());
  const start = home({ tasks: [task(9)], clients: [{ provider: "claude", executable: "claude", account: "account" }] });
  host.auto.home = () => start;
  const model = await opened(host, start);
  const state = () => model.store.state;
  model.openTask(9);
  await host.reply("open_task", taskView("nine"));
  model.startNewTask();
  assert.equal(state().floatNew, true);
  assert.equal(state().screen, "work");
  model.setNewRequest("floating request");
  let dismissed = false;
  model.createTask(() => { dismissed = true; });
  const created = { task_id: 1, view: taskView("created"), home: start, run_error: null };
  await host.reply("new_task", creation("c1", "ready", { result: created }));
  assert.equal(model.focused()?.id, 9);
  assert.deepEqual([state().note?.kind, state().note?.ids], ["started", [1]]);
  assert.equal(state().floatNew, false);
  assert.equal(state().newRequest, "");
  assert.equal(dismissed, true);
  // A saved task consumes its draft on failure, but only a successful retry
  // closes the floating recovery card.
  model.startNewTask();
  model.setNewRequest("retry over nine");
  model.createTask(() => {});
  await host.reply("new_task", creation("saved", "failed", { retained_task_id: 3 }));
  assert.equal(state().floatNew, true);
  assert.equal(state().newRequest, "");
  void model.loadWorkspaceRetry(3);
  await host.reply("workspace_retry_info", { retry: { token: "r", checkout_commit: "abc" } });
  model.retryWorkspace(3, "r");
  await host.reply("retry_workspace", creation("r", "ready", { result: { ...created, task_id: 3 } }));
  assert.equal(state().floatNew, false);
  assert.equal(model.focused()?.id, 9);
  // Closed while it is being created, the task still only joins the sidebar.
  model.startNewTask();
  model.setNewRequest("closed early");
  model.createTask(() => {});
  model.closeNewTask();
  await host.reply("new_task", creation("c2", "ready", { result: { ...created, task_id: 2 } }));
  assert.equal(model.focused()?.id, 9);
  // Elsewhere the screen opens as before, and leaving it closes nothing stale.
  model.setScreen("settings");
  model.startNewTask();
  assert.equal(state().screen, "newTask");
  assert.equal(state().floatNew, false);
});

test("VoiceOver hears each step once, an interrupting failure and the start, not Git's percent", async () => {
  const host = quiet(setup());
  const start = home({ tasks: [task(9)] });
  host.auto.home = () => start;
  const heard: [string, boolean][] = [];
  const model = await opened(host, start, (text, urgent = false) => { heard.push([text, urgent]); });
  const percent = (id: string, value: number) =>
    creation(id, "creating", { progress: { phase: "checking_out", stage: "checkout", percent: value, task_id: 9 } });
  model.setNewRequest("first");
  model.createTask(() => {});
  await host.reply("new_task", creation("c1", "preparing"));
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("c1", "preparing"));
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", percent("c1", 10));
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", percent("c1", 60));
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("c1", "creating", {}, "ready"));
  model.changed(every(Scope.task));
  const created = { task_id: 1, view: taskView("created"), home: start, run_error: null };
  await host.reply("poll_task_creation", creation("c1", "ready", { result: created }));
  assert.deepEqual(heard, [
    ["Preparing the branch", false], ["Writing files", false], ["Starting Lead", false], ["Started New task", false],
  ]);

  // A full disk interrupts with the failure's title.
  heard.length = 0;
  model.setNewRequest("second");
  model.createTask(() => {});
  await host.reply("new_task", percent("c2", 40));
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("c2", "failed", { git_failure: "disk_full", git_error: "No space left on device" }));
  assert.deepEqual(heard, [["Writing files", false], ["Disk is full", true]]);
  model.dismissCreation();

  // Stopping is a step too; a cancelled creation says nothing more.
  heard.length = 0;
  model.createTask(() => {});
  await host.reply("new_task", creation("c3", "creating"));
  model.cancelCreation(model.store.state.creation!.operation_id);
  await host.reply("cancel_task_creation", creation("c3", "stopping"));
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("c3", "cancelled"));
  assert.deepEqual(heard, [["Preparing the branch", false], ["Stopping", false]]);
});

test("a creation is heard again only for a new step, a new creation or a new state", () => {
  const at = (id: string, state: string, percent: number | null, stage = "checkout") =>
    ({ operation_id: id, state, progress: { phase: "checking_out", stage, percent, task_id: 9 } }) as TaskCreation;
  assert.equal(creationNews(at("c1", "creating", 10), at("c1", "creating", 60)), null);
  assert.deepEqual(creationNews(at("c1", "creating", 60), at("c2", "creating", 60)), { text: "Writing files", urgent: false });
  assert.deepEqual(creationNews(at("c1", "creating", 60), at("c1", "creating", null, "start_lead")), { text: "Starting Lead", urgent: false });
  const failed = { ...at("c1", "failed", 60), git_failure: "other" } as TaskCreation;
  assert.deepEqual(creationNews(at("c1", "creating", 60), failed), { text: "Couldn't write the files", urgent: true });
  assert.equal(creationNews(failed, failed), null);
  assert.equal(creationNews(at("c1", "stopping", 60), at("c1", "stopping", 70)), null);
  assert.equal(creationNews(at("c1", "stopping", 60), at("c1", "cancelled", null)), null);
});

test("a task created from the floating composer is heard once, through its sidebar note", async () => {
  const host = quiet(setup());
  const start = home({ tasks: [task(9)] });
  host.auto.home = () => start;
  const heard: string[] = [];
  const model = await opened(host, start, (text) => { heard.push(text); });
  model.openTask(9);
  await host.reply("open_task", taskView("nine"));
  model.startNewTask();
  model.setNewRequest("floating request");
  model.createTask(() => {});
  const created = { task_id: 1, view: taskView("created"), home: start, run_error: null };
  await host.reply("new_task", creation("c1", "ready", { result: created }));
  assert.equal(heard.filter((text) => text.startsWith("Started")).length, 1);
});

test("a late creation poll cannot reopen a cancelled task", async () => {
  const host = quiet(setup());
  const model = await opened(host, home());
  model.setNewRequest("first");
  model.createTask(() => {});
  await host.reply("new_task", creation("late", "creating"));
  model.changed(every(Scope.task));
  assert.equal(host.count("poll_task_creation"), 1);
  model.cancelCreation(model.store.state.creation!.operation_id);
  await host.reply("cancel_task_creation", creation("late", "cancelled"));
  await host.reply("poll_task_creation", creation("late", "creating"));
  assert.equal(model.store.state.creation, null);
});

test("a new task waits for every attachment and keeps the text after a failed copy", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.setNewRequest("read this");
  model.attach("/one", "new");
  model.attach("/two", "new");
  model.createTask(() => {});
  assert.equal(host.count("new_task"), 0);
  await host.reply("import_attachment", { id: "first", task_id: null, name: "one", path: "/one", bytes: 1, sha256: "a" });
  model.createTask(() => {});
  assert.equal(host.count("new_task"), 0);
  await host.fail("import_attachment", "copy failed");
  assert.equal(model.store.state.newRequest, "read this");
  assert.equal(host.count("new_task"), 0);
  model.createTask(() => {});
  assert.deepEqual(host.request("new_task").attachments, ["first"]);
  await host.reply("new_task", creation("c", "preparing"));
});

test("creation confirms only submitted attachments and keeps a later copy in flight", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const file = (id: string) => ({ id, task_id: null, name: id, path: "/" + id, bytes: 1, sha256: "a" });
  model.setNewRequest("Review");
  model.attach("/one", "new");
  await host.reply("import_attachment", file("one"));
  model.createTask(() => assert.fail("keep the newer draft open"));
  assert.deepEqual(host.request("new_task").attachments, ["one"]);
  model.attach("/two", "new");
  await host.reply("import_attachment", file("two"));
  model.attach("/three", "new");
  await host.reply("new_task", creation("create", "ready", {
    result: { task_id: 9, view: taskView("nine"), home: home({ tasks: [task(9)] }), run_error: null },
  }));
  await host.reply("import_attachment", file("three"));
  assert.equal(model.store.state.newRequest, "");
  assert.deepEqual(model.store.state.newAttachments.map(a => a.id), ["two", "three"]);
});

test("two worktree offers keep their own tokens and a separate retry leaves the composer alone", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.setNewRequest("Unrelated draft");
  for (const id of [9, 10]) {
    const read = model.loadWorkspaceRetry(id);
    await host.reply("workspace_retry_info", { retry: { token: String(id), preserved_path: "/old", checkout_commit: "abc", previous_branch: "old" }, preserved_paths: [] });
    await read;
  }
  model.retryWorkspace(9, "10");
  assert.equal(host.sentCount("retry_workspace"), 0);
  model.retryWorkspace(9, "9");
  const stale = model.loadWorkspaceRetry(9);
  assert.equal(host.request("retry_workspace").task_id, 9);
  await host.reply("retry_workspace", creation("retry", "ready", {
    result: { task_id: 9, view: taskView("nine"), home: home({ tasks: [task(9)] }), run_error: null },
  }));
  await host.reply("workspace_retry_info", { retry: { token: "9", checkout_commit: "abc" } });
  await stale;
  assert.equal(model.store.state.newRequest, "Unrelated draft");
  assert.deepEqual([...model.store.state.workspaceRetries.keys()], [10]);
});

for (const close of [false, true]) test(`retry completion preserves the other pane when the retry pane is ${close ? "closed" : "unfocused"}`, async () => {
  const host = quiet(setup());
  const data = home({ tasks: [task(9), task(10)] });
  host.auto.home = () => data;
  const model = await opened(host, data);
  model.openTask(9);
  await host.reply("open_task", taskView("old"));
  model.openInSplit(10);
  await host.reply("open_task", taskView("other"));
  const other = pane(model);
  model.focusPane(0);
  const read = model.loadWorkspaceRetry(9);
  await host.reply("workspace_retry_info", { retry: { token: "t", checkout_commit: "abc" } });
  await read;
  model.retryWorkspace(9, "t");
  await host.reply("retry_workspace", creation("retry", "creating"));
  if (close) model.closePane(0);
  else model.focusPane(1);
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("retry", "ready", {
    result: { task_id: 9, view: taskView("fresh"), home: data, run_error: null },
  }));
  assert.deepEqual(model.store.state.panes.map(p => p.id), close ? [10] : [9, 10]);
  assert.equal(model.focused(), other);
  if (close) assert.deepEqual(model.store.state.note?.ids, [9]);
  else assert.equal(model.pane(9)?.store.state.control?.session, "fresh");
});

test("New task inherits No folder, never the internal workspace or a replacement for a draft", async () => {
  const host = quiet(setup());
  const data = home({ tasks: [task(9, { no_folder: true, project: "/data/chats/task-9" })],
    clients: [{ provider: "claude", executable: "claude", account: "account" }] });
  const model = await opened(host, data);
  model.openTask(9);
  await host.reply("open_task", taskView("nine"));
  model.startNewTask();
  assert.equal(model.store.state.project, "");
  assert.equal(host.sentCount("project_info"), 0);
  model.closeNewTask();
  model.startNewTask("/explicit");
  model.setNewRequest("Keep this folder");
  model.closeNewTask();
  model.startNewTask();
  assert.equal(model.store.state.project, "/explicit");
});

test("a creation that finishes after navigation leaves Settings open and offers Open", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.setScreen("newTask");
  model.setNewRequest("Create in the background");
  model.createTask(() => {});
  model.openSettings();
  await host.reply("new_task", creation("late", "creating"));
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", creation("late", "ready", {
    result: { task_id: 9, view: taskView("nine"), home: home({ tasks: [task(9)] }), run_error: null },
  }));
  assert.equal(model.store.state.screen, "settings");
  assert.equal(model.focused(), null);
  assert.equal(model.store.state.newRequest, "");
  assert.deepEqual(model.store.state.note?.ids, [9]);
});

test("a late lookup cannot replace the task behind New task, even after the box closes", async () => {
  const host = quiet(setup());
  const data = home({ tasks: [task(9)], next_before: 9,
    clients: [{ provider: "claude", executable: "claude", account: "account" }],
    notification_tasks: [9, 8].map(id => ({ id, request: "Task" })) });
  host.auto.home = () => data;
  const model = await opened(host, data);
  model.openTask(9);
  await host.reply("open_task", taskView("nine"));
  const lookup = model.openListedTask(8);
  model.startNewTask();
  model.setNewRequest("Keep writing");
  model.closeNewTask();
  await host.reply("older_tasks", { tasks: [task(8)], next_before: null });
  await lookup;
  assert.equal(model.currentTaskId(), 9);
  assert.equal(host.sentCount("open_task"), 1);
  assert.equal(model.store.state.newRequest, "Keep writing");
});

const repository = (...names: string[]) => ({
  git: { uncommitted: 0, branches: names.map((name, i) => ({
    name, reference: "refs/heads/" + name, commit: "abc", default: i === 0, current: i === 0,
  })) }, setup: null,
});

test("a Home refresh cannot move a draft to another folder or team", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ new_task_defaults: { project: "/a", who: { kind: "auto" } } }));
  await host.reply("project_info", repository("main"));
  model.setNewRequest("Keep the original context");
  const changed = home({ new_task_defaults: { project: "/b", who: { kind: "team", id: 4 } } });
  delete host.auto.home;
  model.refreshHome();
  await host.reply("home", changed);
  model.createTask(() => {});
  const sent = host.request("new_task");
  assert.equal(sent.project, "/a");
  assert.deepEqual(sent.who, { kind: "auto" });
});

test("a missing starting branch needs a new choice before submission", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.selectProject("/a");
  await host.reply("project_info", repository("main", "topic"));
  model.setBase("refs/heads/topic");
  model.setNewRequest("test");
  model.selectProject("/a");
  await host.reply("project_info", repository("main"));
  assert.equal(model.store.state.base, "refs/heads/topic");
  assert.ok(model.missingBase());
  model.createTask(() => {});
  assert.equal(host.count("new_task"), 0);
  model.setBase("refs/heads/main");
  model.createTask(() => {});
  assert.equal(host.request("new_task").base, "refs/heads/main");
});

test("creation does not clear choices made for the next request", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.setNewRequest("first");
  model.createTask(() => assert.fail("keep the updated selection"));
  model.selectProject("/next");
  await host.reply("project_info", repository("main", "topic"));
  model.setBase("refs/heads/topic");
  await host.reply("new_task", creation("create", "ready", {
    result: { task_id: 9, view: taskView("nine"), home: home({ tasks: [task(9)] }), run_error: null },
  }));
  assert.equal(model.store.state.newRequest, "");
  assert.equal(model.store.state.project, "/next");
  assert.equal(model.store.state.base, "refs/heads/topic");
});
