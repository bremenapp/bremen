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
  host.auto.trash = () => ({ tasks: [{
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
