// The selected settings row and the page it opens share a title.
import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, quiet, setup } from "./support/app";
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
