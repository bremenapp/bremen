// The selected settings row and the page it opens share a title.
import { all, click, draw, text, type, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { every, opened, quiet, Scope, setup, shell } from "./support/app";
import { home, task, waitFor } from "./support/shell";
import { SettingsScreen } from "../src/screens/Settings";
import { ModalHost } from "../src/ui/Modal";

test("each settings section opens under the name shown in navigation", async () => {
  const model = await opened(quiet(setup()));
  model.openSettings("general");
  const screen = await draw(<SettingsScreen model={model} />);
  const rows = all(screen, ".settings-nav-row");
  assert.deepEqual(rows.map((row) => text(row)), ["General", "Subscriptions", "Notifications", "Archive", "Advanced"]);
  for (const row of rows) {
    await click(row);
    assert.equal(row.getAttribute("aria-current"), "page");
    assert.equal(text(screen.querySelector("h1")), text(row));
  }
});

test("Archive and Trash both match the displayed folder", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [task(1), task(2, { project: "/other" })], archived_ms: {} });
  host.auto.trash = () => ({ next_before: null, tasks: [{
    task: { id: 3, request: "Notes" }, title: null, project: "/projects/demo", no_folder: false,
    deleted_ms: 1, expires_ms: Date.now() + 86400000, purging: false,
  }] });
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  const rows = () => all(screen, ".archive-row").map(text);
  await waitFor(() => rows().length === 2, "only archived tasks");
  assert.equal(screen.querySelector(".archive-empty-trash"), null);
  await type(screen.querySelector(".settings-search input"), "DEMO");
  assert.equal(rows().length, 1);
  assert.match(rows()[0]!, /demo/);
  await click(all(screen, ".segment")[1]);
  assert.equal(rows().length, 1);
  assert.match(rows()[0]!, /Notes/);
  assert.ok(screen.querySelector('[aria-label="Restore Notes"]'));
  assert.ok(screen.querySelector('[aria-label="Delete Notes permanently…"]'));
  assert.ok(rows().every((row) => row.includes("demo")));
});

test("both deletion prompts explain cleanup and Trash shows paths even when the last row disappeared first", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  host.auto.trash = () => ({ next_before: null, tasks: [{
    task: { id: 3, request: "Notes" }, project: "/projects/demo", no_folder: false,
    deleted_ms: 1, expires_ms: Date.now() + 86400000, purging: false,
  }] });
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<><SettingsScreen model={model} /><ModalHost /></>);
  await click(all(screen, ".segment")[1]);
  await waitFor(() => !!screen.querySelector(".archive-row"));
  const button = (label: string) => all(screen, "button").find((b) => text(b) === label);
  for (const action of ["Empty Trash…", "Delete…"]) {
    await click(button(action));
    const message = text(screen.querySelector(".dialog"));
    if (action === "Delete…") assert.match(message, /Notes.*demo/);
    else assert.match(message, /every task in Trash, including tasks you haven’t loaded/);
    assert.match(message, /clean worktrees/);
    assert.match(message, /unfinished checkouts/);
    assert.match(message, /files it can't verify/);
    assert.equal(host.count("delete_trashed"), 0);
    if (action === "Empty Trash…") {
      const cancel = button("Cancel")!;
      cancel.focus();
      const composing = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true, isComposing: true });
      await update(() => { cancel.dispatchEvent(composing); });
      assert.ok(cancel.isConnected, "Escape belongs to the input method during composition");
      const key = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
      await update(() => { cancel.dispatchEvent(key); });
      assert.equal(key.defaultPrevented, false, "the focused Cancel button owns Enter");
      await click(cancel);
    } else await click(button("Delete"));
  }
  assert.equal(host.request("delete_trashed").task_id, 3);
  await host.reply("delete_trashed", { next_before: null, tasks: [] });
  await waitFor(() => text(screen).includes("Trash is empty"));
  const paths = ["/data/tasks.workspaces/이전 폴더", "/data/tasks.workspaces/current"];
  host.auto.trash = () => ({ next_before: null, tasks: [], kept_worktrees: paths });
  model.changed(every(Scope.storage));
  await waitFor(() => all(screen, ".archive-path").length === 2);
  assert.deepEqual(all(screen, ".archive-path").map(text), paths);
  assert.equal(screen.querySelector(".settings-storage-error"), null);
  const copied: unknown[] = [];
  shell.commands.copy_text = (args: unknown) => { copied.push(args); return null; };
  await click(screen.querySelector('[aria-label="Copy path"]'));
  await waitFor(() => copied.length === 1);
  assert.deepEqual(copied, [{ text: paths[0] }]);
});

test("Trash searches unread pages, retries failures and restores the browsing cursor", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const row = (id: number, request: string) => ({
    task: { id, request }, title: null, project: "/projects/demo", no_folder: false,
    deleted_ms: 1, expires_ms: Date.now() + 86400000, purging: false,
  });
  host.auto.trash = ({ before }) => before == null
    ? { next_before: { task_id: 2, deleted_ms: 1 }, tasks: [row(2, "Recent")] }
    : { next_before: null, tasks: [row(1, "Earlier")] };
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  await click(all(screen, ".segment")[1]);
  const more = () => screen.querySelector(".settings-more");
  await waitFor(() => more() !== null);
  const respond = host.auto.trash;
  delete host.auto.trash;
  assert.ok(screen.querySelector(".archive-empty-trash"));
  await type(screen.querySelector(".settings-search input"), "earlier");
  assert.equal(screen.querySelector(".archive-empty-trash"), null);
  await waitFor(() => text(screen).includes("Searching older tasks"));
  assert.doesNotMatch(text(screen), /No task in Trash matches/);
  await host.fail("trash", "offline");
  await waitFor(() => text(screen).includes("Try again"));
  host.auto.trash = respond;
  await click(all(screen, "button").find(b => text(b) === "Try again"));
  await waitFor(() => all(screen, ".archive-row").length === 1);
  assert.match(text(screen), /Earlier/);
  assert.equal(screen.querySelector(".archive-empty-trash"), null);
  assert.match(text(screen), /Delete…/);
  assert.ok(screen.querySelector('[aria-label^="Restore "]'));
  assert.equal(more(), null);
  await type(screen.querySelector(".settings-search input"), "");
  assert.ok(screen.querySelector(".archive-empty-trash"));
  assert.equal(all(screen, ".archive-row").length, 1);
  await click(more());
  await waitFor(() => all(screen, ".archive-row").length === 2);
  assert.match(text(screen), /Trash 2/);
});

test("only a successful empty archive says it is empty", async () => {
  const host = quiet(setup());
  delete host.auto.archive;
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  assert.doesNotMatch(text(screen), /Archive is empty|Archived 0/);
  await host.fail("archive", "offline");
  await waitFor(() => text(screen).includes("Try again"));
  assert.doesNotMatch(text(screen), /Archive is empty/);
  await click(all(screen, "button").find(b => text(b) === "Try again"));
  await host.reply("archive", { tasks: [], archived_ms: {} });
  await waitFor(() => text(screen).includes("Archive is empty"));
});

test("a confirmed deletion stays unavailable if refreshing its older page fails", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const page = (id: number) => ({
    tasks: [{ task: { id, request: "Task " + id }, title: null, project: "/demo", no_folder: false,
      deleted_ms: 1, expires_ms: Date.now() + 86400000, purging: false }],
    next_before: id === 2 ? { task_id: 2, deleted_ms: 1 } : null,
  });
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  await click(all(screen, ".segment")[1]);
  await host.reply("trash", page(2));
  await waitFor(() => !!screen.querySelector(".settings-more"));
  await click(screen.querySelector(".settings-more"));
  await host.reply("trash", page(1));
  await waitFor(() => all(screen, ".archive-row").length === 2);
  model.deleteTrashed(1);
  await host.reply("delete_trashed", page(2));
  await host.fail("trash", "offline");
  await waitFor(() => text(screen).includes("Try again"));
  assert.deepEqual(all(screen, '[aria-label^="Restore "]').map(b => b.hasAttribute("disabled")), [false, true]);
  assert.deepEqual(all(screen, ".archive-row .settings-quiet-action").map(b => b.hasAttribute("disabled")), [false, true]);
});

test("Try again continues at the failed Trash page", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  await click(all(screen, ".segment")[1]);
  const cursor = { task_id: 2, deleted_ms: 1 };
  const row = (id: number) => ({ task: { id, request: "Task " + id }, title: null, project: "/demo",
    no_folder: false, deleted_ms: 1, expires_ms: Date.now() + 86400000, purging: false });
  await host.reply("trash", { tasks: [row(2)], next_before: cursor });
  await waitFor(() => !!screen.querySelector(".settings-more"));
  await click(screen.querySelector(".settings-more"));
  await host.fail("trash", "offline");
  await waitFor(() => text(screen).includes("Try again"));
  await click(all(screen, "button").find(b => text(b) === "Try again"));
  assert.deepEqual(host.request("trash").before, cursor);
  await host.reply("trash", { tasks: [row(1)], next_before: null });
  await waitFor(() => all(screen, ".archive-row").length === 2);
  assert.equal(host.sentCount("trash"), 3);
});

test("restoring a search result keeps the other matches and the browsing cursor", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const row = (id: number) => ({ task: { id, request: "Task " + id }, title: null, project: "/demo",
    no_folder: false, deleted_ms: 1, expires_ms: Date.now() + 86400000, purging: false });
  const cursor = { task_id: 3, deleted_ms: 1 };
  host.auto.trash = ({ before }) => before
    ? { tasks: [row(2), row(1)], next_before: null }
    : { tasks: [row(3)], next_before: cursor };
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  await click(all(screen, ".segment")[1]);
  const field = screen.querySelector(".settings-search input");
  await type(field, "Task");
  const titles = () => all(screen, ".archive-row .settings-line-title").map(text);
  await waitFor(() => titles().length === 3);
  delete host.auto.trash;
  await click(all(screen, '[aria-label^="Restore "]')[1]);
  await host.reply("restore_task", home({ tasks: [task(2)] }));
  await waitFor(() => !model.store.state.busy);
  assert.deepEqual(titles(), ["Task 3", "Task 1"]);
  assert.equal(host.sentCount("trash"), 2);
  await type(field, "");
  assert.deepEqual(titles(), ["Task 3"]);
  await click(screen.querySelector(".settings-more"));
  assert.deepEqual(host.request("trash").before, cursor);
});

test("confirmed moves leave Archive even if refreshing it fails", async () => {
  const host = quiet(setup());
  delete host.auto.archive;
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  await host.reply("archive", { tasks: [task(1), task(2)], archived_ms: { 1: 123 } });
  const count = () => all(screen, ".archive-row").length;
  await waitFor(() => count() === 2);
  model.archiveTasks([1], false);
  await host.reply("archive_task", { archived: false });
  await waitFor(() => count() === 1);
  assert.deepEqual(model.store.state.archive?.archived_ms, {});
  await host.fail("archive", "offline");
  await waitFor(() => text(screen).includes("Try again"));
  assert.equal(count(), 1);
  await click(all(screen, "button").find(b => text(b) === "Try again"));
  assert.equal(count(), 1);
  model.trashTask(2);
  await host.reply("trash_task", home());
  await waitFor(() => count() === 0);
  await host.reply("archive", { tasks: [task(2)], archived_ms: {} });
  assert.equal(count(), 0);
});

const trashPage = (id: number) => ({
  tasks: [{ task: { id, request: "Task " + id }, title: null, project: "/demo",
    no_folder: false, deleted_ms: 1, expires_ms: Date.now() + 86400000, purging: false }],
  next_before: id === 1 ? null : { task_id: id, deleted_ms: 1 },
});

test("Trash search keeps matches and retries only the unread page", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  await click(all(screen, ".segment")[1]);
  await host.reply("trash", trashPage(3));
  await type(screen.querySelector(".settings-search input"), "Task");
  await host.reply("trash", trashPage(2));
  await host.fail("trash", "offline");
  await waitFor(() => text(screen).includes("Try again"));
  assert.match(text(screen), /Task 2/);
  await click(all(screen, "button").find(b => text(b) === "Try again"));
  assert.deepEqual(host.request("trash").before, trashPage(2).next_before);
  await host.reply("trash", trashPage(1));
  await waitFor(() => all(screen, ".archive-row").length === 3);
  await type(screen.querySelector(".settings-search input"), "");
  assert.equal(all(screen, ".archive-row").length, 1);
});

test("search waits for Show older tasks and continues from its next page", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  await click(all(screen, ".segment")[1]);
  await host.reply("trash", trashPage(3));
  await waitFor(() => !!screen.querySelector(".settings-more"));
  await click(screen.querySelector(".settings-more"));
  const input = screen.querySelector(".settings-search input");
  await type(input, "Task");
  assert.equal(host.sentCount("trash"), 2);
  await host.reply("trash", trashPage(2));
  await waitFor(() => host.sentCount("trash") === 3);
  assert.deepEqual(host.request("trash").before, trashPage(2).next_before);
  await type(input, "");
  await host.reply("trash", trashPage(1));
  assert.equal(all(screen, ".archive-row").length, 2);
  assert.equal(model.store.state.trash?.browseCount, undefined);
});

test("refresh keeps older Trash matches through failure and retries only the missing page", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  await click(all(screen, ".segment")[1]);
  await host.reply("trash", trashPage(3));
  const input = screen.querySelector(".settings-search input");
  await type(input, "Task");
  await host.reply("trash", trashPage(2));
  await host.reply("trash", trashPage(1));
  const titles = () => all(screen, ".archive-row .settings-line-title").map(text);
  await waitFor(() => titles().length === 3);
  model.refreshTrash();
  await host.reply("trash", trashPage(3));
  await waitFor(() => host.sentCount("trash") === 5);
  assert.deepEqual(titles(), ["Task 3", "Task 2", "Task 1"]);
  await host.fail("trash", "offline");
  await waitFor(() => text(screen).includes("Try again"));
  assert.deepEqual(titles(), ["Task 3", "Task 2", "Task 1"]);
  await click(all(screen, "button").find(b => text(b) === "Try again"));
  assert.deepEqual(host.request("trash").before, trashPage(3).next_before);
  await host.reply("trash", trashPage(1));
  await waitFor(() => titles().length === 2);
  assert.deepEqual(titles(), ["Task 3", "Task 1"]);
  await type(input, "");
  assert.deepEqual(titles(), ["Task 3"]);
});

test("an open Trash disables restore and delete when the task expires", async (t) => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  await click(all(screen, ".segment")[1]);
  const page = trashPage(1);
  const now = Date.now;
  let elapsed = 0;
  t.mock.method(Date, "now", () => now() + elapsed);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  page.tasks[0]!.expires_ms = Date.now() + 60_000;
  await host.reply("trash", page);
  const restore = () => screen.querySelector('[aria-label^="Restore "]');
  await waitFor(() => !!restore());
  assert.equal(restore()?.hasAttribute("disabled"), false);
  elapsed = 60_000;
  t.mock.timers.tick(elapsed);
  await waitFor(() => text(screen).includes("removing soon"), "expiration", 1000);
  assert.ok(restore()?.hasAttribute("disabled"));
  assert.ok(screen.querySelector(".archive-row .settings-quiet-action")?.hasAttribute("disabled"));
  assert.equal(host.sentCount("trash"), 1);
});

test("Archive and Trash restore their own position after switching or clearing a search", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [task(2)], archived_ms: {} });
  host.auto.trash = () => trashPage(1);
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  const scroll = screen.querySelector(".page-scroll")!;
  const input = screen.querySelector(".settings-search input");
  const tabs = all(screen, ".segment");
  scroll.scrollTop = 120;
  await click(tabs[1]);
  assert.equal(scroll.scrollTop, 0);
  scroll.scrollTop = 240;
  await type(input, "Task");
  assert.equal(scroll.scrollTop, 0);
  scroll.scrollTop = 80;
  await type(input, "Task 2");
  assert.equal(scroll.scrollTop, 0);
  await click(tabs[0]);
  await click(screen.querySelector('[aria-label="Clear search"]'));
  assert.ok(document.activeElement === input);
  assert.equal(scroll.scrollTop, 120);
  await click(tabs[1]);
  assert.equal(scroll.scrollTop, 240);
});

test("Archive and Trash explain a request match outside the displayed title", async () => {
  const host = quiet(setup());
  const request = "Release notes\nInclude the changelog";
  host.auto.archive = () => ({ tasks: [task(2, { request, title: null }), task(3, { request, title: "Saved" })], archived_ms: {} });
  const page = trashPage(1);
  page.tasks[0]!.task.request = request;
  host.auto.trash = () => page;
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  const input = screen.querySelector(".settings-search input");
  for (const tab of all(screen, ".segment")) {
    await click(tab);
    await type(input, "CHANGELOG");
    assert.deepEqual(all(screen, ".archive-row .settings-line-title").map(text), ["Release notes"]);
    assert.match(text(screen), /Matches request/);
    await type(input, "release");
    assert.doesNotMatch(text(screen), /Matches request/);
    assert.equal(all(screen, ".archive-row").length, 1);
  }
});

test("General waits for macOS and shows what it kept after a failed save", async t => {
  const model = await opened(quiet(setup()));
  model.openSettings("general");
  let finish!: (value: boolean) => void;
  shell.commands.menu_bar_shown = () => new Promise<boolean>(resolve => { finish = resolve; });
  t.after(() => { delete shell.commands.menu_bar_shown; delete shell.commands.set_menu_bar_shown; });
  const screen = await draw(<SettingsScreen model={model} />);
  const menu = () => screen.querySelector<HTMLInputElement>('[aria-label="Show in menu bar"]');
  assert.ok(!menu());
  finish(false);
  await waitFor(() => !!menu());
  assert.equal(menu()?.checked, false);
  shell.commands.menu_bar_shown = () => false;
  shell.commands.set_menu_bar_shown = () => { throw new Error("Save failed"); };
  await click(menu());
  await waitFor(() => text(screen).includes("Save failed") && !!menu());
  assert.equal(menu()?.checked, false);
});

test("returning from System Settings supersedes an older permission read", async t => {
  const model = await opened(quiet(setup()));
  model.openSettings("notifications");
  let finish!: (value: string) => void;
  shell.commands.notification_permission = () => new Promise<string>(resolve => { finish = resolve; });
  t.after(() => { delete shell.commands.notification_permission; });
  const screen = await draw(<SettingsScreen model={model} />);
  shell.commands.notification_permission = () => "allowed";
  await update(() => model.visibility(true, false));
  await update(() => model.visibility(true, true));
  await waitFor(() => text(screen).includes("macOS notifications allowed"));
  await update(async () => {
    finish("denied");
    await new Promise(resolve => setTimeout(resolve, 0));
  });
  assert.match(text(screen), /macOS notifications allowed/);
});

test("a failed permission check can be retried without leaving Notifications", async t => {
  const model = await opened(quiet(setup()));
  model.openSettings("notifications");
  shell.commands.notification_permission = () => { throw new Error("Permission unavailable"); };
  t.after(() => { delete shell.commands.notification_permission; });
  const screen = await draw(<SettingsScreen model={model} />);
  await waitFor(() => text(screen).includes("Permission unavailable"));
  shell.commands.notification_permission = ({ ask }) => ask ? "allowed" : "not_asked";
  await click(screen.querySelector(".settings-button"));
  await waitFor(() => text(screen).includes("Ask now"));
  await click(screen.querySelector(".settings-button"));
  await waitFor(() => text(screen).includes("macOS notifications allowed"));
});
