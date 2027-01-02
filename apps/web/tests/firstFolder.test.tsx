// The first run's folder step (E08): a Git folder's row says Git and the
// branch its checkout is on, read without running Git; other folders say
// nothing, and a picked folder is read too.
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, setup } from "./support/app";
import { field, home, waitFor } from "./support/shell";
import { ChooserHost } from "../src/ui/Chooser";
import { NewTaskScreen } from "../src/screens/NewTask";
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

test("retrying a folder read reveals a missing branch and keeps Send disabled until a choice", async () => {
  const host = setup();
  const model = await opened(host, home({ clients: [{ provider: "claude", executable: "claude", account: "account" }] }));
  model.selectProject("/work");
  model.setBase("refs/heads/topic");
  model.setNewRequest("Continue");
  await host.fail("project_info", "Unavailable");
  const screen = await draw(<><NewTaskScreen model={model} floating /><ChooserHost /></>);
  await click(all(screen, "button").find(b => b.textContent === "Retry"));
  await update(async () => {
    await host.reply("project_info", { git: { uncommitted: 0, branches: [
      { name: "main", reference: "refs/heads/main", commit: "abc", current: true, default: true },
    ] }, setup: null });
  });
  assert.ok(!text(screen).includes("Unavailable"));
  assert.ok(text(screen).includes("refs/heads/topic"));
  const send = screen.querySelector<HTMLButtonElement>("[aria-label='Send']")!;
  assert.ok(send.disabled);
  await click(screen.querySelector("[aria-label^='Starting branch']"));
  await click(all(document.body, "[role='option']").find(b => b.textContent?.includes("main")));
  assert.equal(send.disabled, false);
  await click(send);
  assert.equal(host.request("new_task").base, "refs/heads/main");
});

test("arrow keys choose one folder and Enter confirms the focused choice", async () => {
  const host = setup();
  const model = await opened(host, home({ projects: ["/a", "/b"] }));
  model.chooseFirstFolder();
  const screen = await draw(<FirstFolderScreen model={model} />);
  const rows = all(screen, "[role=radio]");
  rows[0]!.focus();
  await update(() => { rows[0]!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })); });
  assert.equal(rows[1]!.getAttribute("aria-checked"), "true");
  assert.ok(rows[1] === document.activeElement);
  await update(() => { rows[1]!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
  assert.equal(model.store.state.project, "/b");
});
