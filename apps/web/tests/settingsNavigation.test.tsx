// The selected settings row and the page it opens share a title.
import { all, click, draw, text, type } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, quiet, setup } from "./support/app";
import { task, waitFor } from "./support/shell";
import { SettingsScreen } from "../src/screens/Settings";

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
  await waitFor(() => rows().length === 3, "archived and trashed tasks");
  await type(screen.querySelector(".settings-search input"), "DEMO");
  assert.equal(rows().length, 2);
  assert.ok(rows().every((row) => row.includes("demo")));
});

test("Trash keeps loaded rows and offers older matches only when the host has another page", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const row = (id: number, request: string) => ({
    task: { id, request }, title: null, project: "/projects/demo", no_folder: false,
    deleted_ms: 1, expires_ms: Date.now() + 86400000, purging: false,
  });
  host.auto.trash = ({ before }) => before == null
    ? { next_before: 2, tasks: [row(2, "Recent")] }
    : { next_before: null, tasks: [row(1, "Earlier")] };
  const model = await opened(host);
  model.openSettings("archive");
  const screen = await draw(<SettingsScreen model={model} />);
  const more = () => screen.querySelector(".settings-more");
  await waitFor(() => more() !== null);
  await type(screen.querySelector(".settings-search input"), "earlier");
  await click(more());
  await waitFor(() => all(screen, ".archive-row").length === 1);
  assert.match(text(screen), /Earlier/);
  assert.equal(more(), null);
  await type(screen.querySelector(".settings-search input"), "");
  assert.equal(all(screen, ".archive-row").length, 2);
  assert.match(text(screen), /Trash 2/);
});
