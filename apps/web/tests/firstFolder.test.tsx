// The first run's folder step (E08): a Git folder's row says Git and the
// branch its checkout is on, read without running Git; other folders say
// nothing, and a picked folder is read too.
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, setup } from "./support/app";
import { field, home, waitFor } from "./support/shell";
import { FirstFolderScreen } from "../src/screens/FirstFolder";

test("folder rows show Git and the branch for Git folders only", async () => {
  const host = setup();
  const model = await opened(host, home({ projects: ["/Users/me/code/bremen", "/Users/me/notes"] }));
  const screen = await draw(<FirstFolderScreen model={model} />);
  assert.deepEqual(field(host.request("folder_heads"), "paths"), ["/Users/me/code/bremen", "/Users/me/notes"]);
  await host.reply("folder_heads", [{ path: "/Users/me/code/bremen", branch: "main" }]);
  await waitFor(() => all(screen, ".first-folder-git").length === 1, "Git row");
  const rows = all(screen, ".first-folder-row").map(text);
  assert.match(rows[0]!, /~\/code\/bremen\s*Git\s*main/);
  assert.equal(rows[1], "~/notes");
  await update(() => {});
});

test("the first task can start without picking a local folder", async () => {
  const host = setup();
  const model = await opened(host, home());
  model.chooseFirstFolder();
  const screen = await draw(<FirstFolderScreen model={model} />);
  assert.match(text(screen), /Open a folder/);
  await click(all(screen, "button").find((button) => text(button) === "Continue without a folder"));
  assert.equal(model.store.state.firstRun, null);
  assert.equal(model.store.state.project, "");
  assert.equal(model.store.state.screen, "newTask");
  assert.equal(host.sentCount("project_info"), 0);
});
