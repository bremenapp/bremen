// Keyboard navigation through the sidebar, including tasks outside its loaded pages.
import { all, click, draw, text, type, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { render } from "preact";
import { AppModel, opened, quiet, Scope, setup, shell, taskView, track } from "./support/app";
import { home, pageClock, task, waitFor } from "./support/shell";
import { ChooserHost } from "../src/ui/Chooser";
import { Sidebar, goToTask, nextTaskNeedingYou } from "../src/screens/Sidebar";

test("Needs you follows folder order, then unloaded tasks, then wraps", async () => {
  const status = { kind: "response_needed", attention: "turn", reason: null, label: null, detail: null, resets_ms: null };
  const data = home({
    tasks: [task(4), task(3, { project: "/other" }), task(2)],
    notification_tasks: [4, 3, 2, 1].map((id) => ({ id, request: "", title: null, status, limit: null })),
  });
  const host = quiet(setup());
  host.auto.home = () => data;
  const model = await opened(host, data);
  const visits: number[] = [];
  model.currentTaskId = () => visits.at(-1) ?? null;
  model.openTask = (id) => { visits.push(id); };
  for (let i = 0; i < 5; i++) nextTaskNeedingYou(model);
  assert.deepEqual(visits, [4, 2, 3, 1, 4]);
});

test("⌘K finds a task by folder and skips commands with no open task", async () => {
  const data = home({
    clients: [{ provider: "claude", executable: "claude", account: "account" }],
    tasks: [task(1, { title: "Review" }), task(2, { title: "Review", project: "/work/Bremen" })],
  });
  const host = quiet(setup());
  host.auto.home = () => data;
  const model = await opened(host, data);
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  assert.doesNotMatch(text(screen), /Show Plan/);
  assert.match(text(screen), /New task/);
  await type(screen.querySelector(".chooser-filter input"), "bremen");
  const rows = all(screen, "[role=option]");
  assert.equal(rows.length, 1);
  assert.match(text(rows[0]!), /Review.*Bremen/);
});

test("⌘K searches unloaded folders once and opens a full task without moving the page cursor", async () => {
  const host = quiet(setup());
  const data = home({
    tasks: [task(8)], next_before: 8,
    notification_tasks: [8, 5, 2].map((id) => ({ id, title: null, request: "Review " + id, status: null, limit: null })),
  });
  host.auto.home = () => data;
  const model = await opened(host, data);
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  const field = screen.querySelector(".chooser-filter input");
  assert.equal(host.sentCount("task_folders"), 0);
  await type(field, "review");
  assert.equal(host.request("task_folders").before, 8);
  await type(field, "bremen");
  await host.reply("task_folders", { 5: null, 2: "/work/Bremen" });
  await waitFor(() => text(screen).includes("Review 2"), "older task");
  assert.doesNotMatch(text(screen), /Review 5/);
  await type(field, "no folder");
  assert.match(text(screen), /Review 5/);
  assert.equal(host.sentCount("task_folders"), 1);
  const visits: number[] = [];
  model.openTask = (id) => { visits.push(id); };
  await click(all(screen, "[role=option]")[0]);
  assert.equal(host.request("listed_task").task_id, 5);
  await host.reply("listed_task", task(5, { no_folder: true }));
  assert.deepEqual(visits, [5]);
  assert.equal(model.taskRow(5)?.no_folder, true);
  model.loadOlderTasks();
  assert.equal(host.request("older_tasks").before, 8);
  await host.reply("older_tasks", { tasks: [task(7), task(5), task(2)], next_before: null });
  assert.deepEqual(model.taskRows().map((row) => row.id), [8, 7, 5, 2]);
});

test("a notification supersedes an older Needs you read and prepares the selected task", async () => {
  const host = quiet(setup());
  const status = { kind: "response_needed", attention: "turn", reason: null, label: null, detail: null, resets_ms: null };
  const data = home({
    tasks: [task(8)], next_before: 8,
    notification_tasks: [5, 2].map((id) => ({ id, title: null, request: "Review", status, limit: null })),
  });
  host.auto.home = () => data;
  const model = await opened(host, data);
  nextTaskNeedingYou(model);
  assert.equal(host.request("listed_task").task_id, 5);
  model.openNotificationTask(2);
  await host.reply("listed_task", task(5), (r) => r.task_id === 5);
  assert.equal(host.count("open_task"), 0);
  await host.reply("listed_task", task(2, { prepared: false, no_folder: true }));
  assert.equal(host.request("prepare_task").task_id, 2);
  assert.equal(model.taskRow(2)?.no_folder, true);
  assert.equal(model.focused()?.id, 2);
  assert.equal(model.hasOlderTasks(), true);
});

const projects = ["/repo/one", "/repo/old-prototype", "/repo/two"];
const projectHome = (folder_missing: string[]) => home({
  projects, folder_missing, tasks: projects.map((project, i) => task(i + 1, { project })),
});

test("a folder check during Open marks only the missing project in the sidebar", async () => {
  const host = quiet(setup());
  const model = track(new AppModel());
  const opening = model.open();
  await waitFor(() => host.count("open") === 1, "open");
  host.auto.home = () => projectHome([projects[1]!]);
  model.changed({ scopes: Scope.home, tasks: null });
  await host.reply("open", projectHome([]));
  await opening;
  const screen = await draw(<Sidebar model={model} />);
  await waitFor(() => model.folderMissing(projects[1]!), "folder probe reaches the sidebar");
  await waitFor(() => all(screen, ".group-missing").length === 1);
  assert.equal(screen.querySelector(".group-missing")?.getAttribute("aria-label"), "old-prototype folder not found");
  assert.equal(model.taskRows().length, 3);
  assert.equal(host.sentCount("home"), 1);
});

test("returning to a visible window rechecks missing and restored project folders", async () => {
  const host = quiet(setup());
  const model = await opened(host, projectHome([]));
  const screen = await draw(<Sidebar model={model} />);
  assert.equal(all(screen, ".group-missing").length, 0);
  delete host.auto.home;
  model.visibility(true, false);
  model.visibility(true, true);
  await waitFor(() => host.count("home") === 1, "folder check on focus");
  // The first Home reply can still have the old list. The probe sends a
  // change notice when it finishes, even while Home is answering.
  model.changed({ scopes: Scope.home, tasks: null });
  await host.reply("home", projectHome([]));
  await waitFor(() => host.count("home") === 1, "the probe result");
  await host.reply("home", projectHome([projects[1]!]));
  await waitFor(() => all(screen, ".group-missing").length === 1, "the missing folder");
  assert.equal(screen.querySelector(".group-missing")?.getAttribute("aria-label"), "old-prototype folder not found");
  model.visibility(true, false);
  model.visibility(true, true);
  model.visibility(true, true);
  await waitFor(() => host.count("home") === 1, "folder check on return");
  await host.reply("home", projectHome([]));
  await waitFor(() => !screen.querySelector(".group-missing"), "the folder returning");
  assert.equal(model.taskRows().length, 3);
  assert.equal(host.sentCount("home"), 3);
  assert.equal(host.sentCount("detach"), 0);
});

test("Undo keeps its remaining time while another request is busy", async t => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1)] }));
  const screen = await draw(<Sidebar model={model} />);
  const advance = pageClock(t);
  const undo = () => screen.querySelector<HTMLButtonElement>(".sidebar-note-button");
  await update(() => model.setNote({ kind: "trashed", ids: [2], name: "Two" }));
  await advance(3000);
  await update(() => model.renameTask(1, "One"));
  assert.equal(undo()?.disabled, true);
  await advance(9000);
  assert.ok(undo());
  await update(async () => { await host.reply("rename_task", home({ tasks: [task(1)] })); });
  assert.equal(undo()?.disabled, false);
  await advance(4999);
  assert.ok(undo());
  await update(async () => { await advance(1); });
  assert.equal(undo(), null);
});

test("Open remains available after an older task lookup fails", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(9)], next_before: 9, notification_tasks: [{ id: 8, request: "Eight" }] }));
  model.setNote({ kind: "started", ids: [8], name: "Eight" });
  const screen = await draw(<Sidebar model={model} />);
  await click(screen.querySelector(".sidebar-note-button"));
  await update(async () => { await host.fail("listed_task", "Try later"); });
  assert.ok(screen.querySelector(".sidebar-note-button"));
  await click(screen.querySelector(".sidebar-note-button"));
  await update(async () => { await host.reply("listed_task", task(8)); });
  assert.equal(model.currentTaskId(), 8);
  assert.equal(model.store.state.note, null);
});

test("older search results preserve the keyboard choice until the query changes", async () => {
  const host = quiet(setup());
  const data = home({ tasks: [task(9), task(8)], next_before: 8,
    notification_tasks: [9, 8, 7].map(id => ({ id, request: "Task " + id })) });
  host.auto.home = () => data;
  const model = await opened(host, data);
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  const field = screen.querySelector(".chooser-filter input")!;
  const active = () => document.getElementById(field.getAttribute("aria-activedescendant")!)?.dataset.choice;
  await type(field, "Task");
  await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })); });
  assert.equal(active(), "task 8");
  await update(async () => { await host.reply("task_folders", { 7: "/old" }); });
  assert.equal(active(), "task 8");
  await type(field, "Task 9");
  assert.equal(active(), "task 9");
});

test("a vanished search result leaves the filter and current task in place", async () => {
  const host = quiet(setup());
  delete host.auto.home;
  const model = await opened(host, home({ tasks: [task(8), task(7)] }));
  model.openTask(7);
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  const field = screen.querySelector<HTMLInputElement>(".chooser-filter input")!;
  await type(field, "Task 8");
  model.refreshHome();
  await host.reply("home", home({ tasks: [task(7)] }));
  await click(screen.querySelector("[data-choice='task 8']"));
  assert.equal(model.currentTaskId(), 7);
  assert.equal(host.sentCount("open_task"), 1);
  assert.equal(field.value, "Task 8");
  assert.equal(all(screen, "[role=option]").length, 0);
  assert.match(text(screen), /No matches/);
  assert.equal(await model.openListedTask(8, true), false);
});

test("Command-Return cannot open a stale older result in split view", async () => {
  const host = quiet(setup());
  delete host.auto.home;
  const model = await opened(host, home({ tasks: [task(9)], next_before: 9,
    notification_tasks: [{ id: 7, request: "Earlier" }] }));
  model.openTask(9);
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  const field = screen.querySelector(".chooser-filter input")!;
  await type(field, "Earlier");
  await update(async () => { await host.reply("task_folders", { 7: "/old" }); });
  assert.equal(all(screen, "[role=option]").length, 1);
  model.refreshHome();
  await host.reply("home", home({ tasks: [task(9)], next_before: 9 }));
  await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true })); });
  assert.match(text(screen), /No matches/);
  assert.equal(host.sentCount("listed_task"), 0);
  assert.equal(model.store.state.panes.length, 1);
});

async function renameField() {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1, { title: "First" }), task(2)] }));
  const screen = await draw(<Sidebar model={model} />);
  await update(() => {
    screen.querySelector(".task-row")!.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
  });
  const menu = shell.calls.filter(call => call.cmd === "show_menu").at(-1)!;
  const items = menu.args.items as { id: string; title: string }[];
  await update(() => shell.emit("context-menu", items.find(item => item.title === "Rename")!.id));
  const input = screen.querySelector<HTMLInputElement>(".task-rename")!;
  const press = (key: string, isComposing = false) => update(() => {
    input.dispatchEvent(new KeyboardEvent("keydown", { key, isComposing, bubbles: true, cancelable: true }));
  });
  return { host, model, input, press };
}

test("renaming survives a sidebar update and Escape during composition", async () => {
  const { host, model, input, press } = await renameField();
  assert.equal(input.value, "First");
  await type(input, "한글 제목");
  await update(() => model.setNote({ kind: "trashed", name: "Other", ids: [3] }));
  await press("Escape", true);
  assert.ok(input.isConnected);
  assert.equal(input.value, "한글 제목");
  await press("Escape");
  assert.ok(!input.isConnected);
  assert.equal(host.sentCount("rename_task"), 0);
});

test("a busy or failed rename keeps the typed name until a retry succeeds", async () => {
  const { host, model, input, press } = await renameField();
  await type(input, "New name");
  await update(() => model.renameTask(2, "Other"));
  await press("Enter");
  assert.equal(host.sentCount("rename_task"), 1);
  const saved = (title: string) => home({ tasks: [task(1, { title }), task(2, { title: "Other" })] });
  await update(async () => { await host.reply("rename_task", saved("First")); });
  await press("Enter");
  await update(() => input.blur());
  assert.equal(host.sentCount("rename_task"), 2);
  await update(async () => { await host.fail("rename_task", "Save failed"); });
  assert.ok(input.isConnected);
  assert.equal(input.value, "New name");
  input.focus();
  await press("Enter");
  assert.equal(host.request("rename_task").title, "New name");
  await update(async () => { await host.reply("rename_task", saved("New name")); });
  assert.ok(!input.isConnected);
  assert.equal(host.sentCount("rename_task"), 3);
});

test("Undo counts only visible time across window hides and sidebar remounts", async t => {
  const host = quiet(setup());
  const model = await opened(host);
  const screen = await draw(<Sidebar model={model} />);
  const advance = pageClock(t);
  await update(() => model.setNote({ kind: "trashed", ids: [2], name: "Two" }));
  await advance(3000);
  await update(() => model.visibility(false, false));
  await advance(9000);
  assert.ok(model.store.state.note);
  await update(() => render(null, screen));
  await update(() => model.visibility(true, true));
  await advance(9000);
  await update(() => render(<Sidebar model={model} obscured />, screen));
  await advance(9000);
  await update(() => render(<Sidebar model={model} />, screen));
  assert.equal(screen.querySelector<HTMLElement>(".sidebar-note-time")?.style.animationDelay, "-3000ms");
  await advance(4999);
  assert.ok(model.store.state.note);
  await advance(1);
  assert.equal(model.store.state.note, null);
});

test("New task follows the floating composer without another sidebar update", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({
    clients: [{ provider: "claude", executable: "claude", account: "account" }],
    tasks: [task(1)],
  }));
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const screen = await draw(<Sidebar model={model} />);
  const current = () => screen.querySelector(".nav-row")?.getAttribute("aria-current");
  assert.equal(current(), null);
  await update(() => model.startNewTask());
  assert.equal(current(), "page");
  await update(() => model.closeNewTask());
  assert.equal(current(), null);
});

test("a failed lookup keeps the task query and selection for retry, Escape cancels a late reply", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(9)], next_before: 9,
    notification_tasks: [{ id: 7, request: "Earlier" }] }));
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  const field = screen.querySelector<HTMLInputElement>("input")!;
  await type(field, "Earlier");
  await update(async () => { await host.reply("task_folders", { 7: "/old" }); });
  await click(screen.querySelector("[data-choice='task 7']"));
  await update(async () => { await host.fail("listed_task", "Offline"); });
  assert.equal(screen.querySelector("input")?.value, "Earlier");
  assert.match(text(screen), /Select it again/);
  assert.equal(screen.querySelector(".active")?.getAttribute("data-choice"), "task 7");
  await click(screen.querySelector("[data-choice='task 7']"));
  await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  await host.reply("listed_task", task(7));
  assert.equal(host.sentCount("open_task"), 0);
});

test("older titles stay searchable before and after a failed folder read", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(9)], next_before: 9,
    notification_tasks: [{ id: 7, request: "Earlier" }] }));
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  await type(screen.querySelector("input"), "Earlier");
  assert.match(text(screen), /Earlier/);
  assert.doesNotMatch(text(screen), /No folder/);
  await update(async () => { await host.fail("task_folders", "Offline"); });
  assert.match(text(screen), /Earlier/);
  await click(screen.querySelector("[data-choice='task 7']"));
  await update(async () => { await host.reply("listed_task", task(7)); });
  assert.equal(model.currentTaskId(), 7);
  assert.equal(screen.querySelector("input"), null);
});

test("folder matches can move the selected task past a page without changing the pick", async () => {
  const host = quiet(setup());
  const ids = Array.from({ length: 120 }, (_, index) => 120 - index);
  const data = home({ tasks: [task(121)], next_before: 121,
    notification_tasks: ids.map(id => ({ id, request: id <= 2 ? "Match " + id : "Other " + id })) });
  const model = await opened(host, data);
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  const field = screen.querySelector("input")!;
  await type(field, "match");
  await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })); });
  const selected = () => screen.querySelector(".active")?.getAttribute("data-choice");
  assert.equal(selected(), "task 1");
  await update(async () => {
    await host.reply("task_folders", Object.fromEntries(ids.map(id => [id, "/match"])));
  });
  assert.equal(selected(), "task 1");
  assert.ok(all(screen, "[role=option]").length <= 100);
});

test("tasks needing attention sort first whether their page is loaded or not", async () => {
  const host = quiet(setup());
  const status = { kind: "response_needed", attention: "turn", reason: null, label: null, detail: null, resets_ms: null };
  const data = home({ tasks: [task(9)], next_before: 9,
    notification_tasks: [{ id: 9, request: "Task 9" }, { id: 8, request: "Task 8", status }] });
  const model = await opened(host, data);
  const screen = await draw(<ChooserHost />);
  const search = async () => {
    await update(() => goToTask(model));
    await type(screen.querySelector("input"), "Task ");
    return all(screen, "[data-choice^='task ']").map(row => row.getAttribute("data-choice"));
  };
  assert.deepEqual(await search(), ["task 8", "task 9"]);
  await update(async () => { await host.reply("task_folders", { 8: "/projects/demo" }); });
  model.loadOlderTasks();
  await host.reply("older_tasks", { tasks: [task(8, { status })], next_before: null });
  assert.deepEqual(await search(), ["task 8", "task 9"]);
});

test("searching already loaded pages also bounds the rows and wraps to the last task", async () => {
  const host = quiet(setup());
  const rows = Array.from({ length: 250 }, (_, i) => task(250 - i, { request: "Record " + (250 - i) }));
  const model = await opened(host, home({ tasks: rows.slice(0, 50), next_before: 201 }));
  for (let start = 50; start < rows.length; start += 50) {
    model.loadOlderTasks();
    await host.reply("older_tasks", { tasks: rows.slice(start, start + 50), next_before: start === 200 ? null : 201 - start });
  }
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  const field = screen.querySelector("input")!;
  await type(field, "Record");
  assert.equal(all(screen, "[role=option]").length, 50);
  await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true })); });
  assert.equal(screen.querySelector(".active")?.getAttribute("data-choice"), "task 1");
  assert.ok(all(screen, "[role=option]").length <= 100);
  assert.equal(host.sentCount("task_folders"), 0);
});
