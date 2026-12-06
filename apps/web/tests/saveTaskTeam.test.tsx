// Save team (E57): the result card saves a task's team as it ran. An Auto
// team offers it until saved; a saved team offers it once this task changed a
// role's model or effort, and the new team keeps those changes. The dialog
// lists the roles with the models and effort the new team keeps, marked as the
// Team tab marks them. Once saved, the card says "Saved as <team>", which opens
// that team in Teams, until this task's team changes again.
import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, setup, changes } from "./support/app";
import { execution, field, home, storage, task, view, waitFor } from "./support/shell";
import { Result } from "../src/screens/thread/Result";
import { ModalHost } from "../src/ui/Modal";

const done = { kind: "done", reason: "completed", label: null, detail: null, resets_ms: null };
const sonnet = { provider: "anthropic", account: "a", product: "claude", model: "claude-sonnet-5-5" };
const haiku = { provider: "anthropic", account: "a", product: "claude", model: "claude-haiku-5-5" };

function team(composition: string, runtime: Record<string, unknown> | null, savedAs: Record<string, unknown> | null = null) {
  const snapshot = execution("Payments", [{ id: "lead", name: "Lead" }, { id: "coding", name: "Coding" }]);
  const config = snapshot.config as Record<string, unknown>;
  config.composition = composition;
  config.roles = (config.roles as Record<string, unknown>[]).map((role) => ({
    ...role, execution: { model: { mode: "fixed", value: sonnet }, effort: { mode: "fixed", value: "high" } },
  }));
  config.runtime_models = runtime;
  return { ...snapshot, saved_as: savedAs };
}

async function card(snapshot: Record<string, unknown>) {
  const host = setup();
  const shown = view();
  Object.assign(host.auto, {
    home: () => home({ tasks: [task(1, { status: done, title: "Fix the refund rounding" })] }),
    storage: () => storage(), task_execution: () => snapshot, diff: () => changes("README.md"),
    merge_plan: () => null, pull_request_plan: () => null, poll: () => shown,
  });
  const model = await opened(host, home({ tasks: [task(1, { status: done, title: "Fix the refund rounding" })] }));
  model.openTask(1);
  await host.reply("open_task", shown);
  await waitFor(() => pane(model).store.state.taskCrew !== null, "task team");
  const screen = await draw(<><Result task={pane(model)} openFile={() => {}} /><ModalHost /></>);
  return { host, screen, model };
}

const saveButton = (screen: Element) => [...all(screen, "button")].find((b) => text(b) === "Save team");

test("a saved team whose model changed in this task saves as a new team with the change", async () => {
  const changed = { coding: { speed: "standard", model: { mode: "fixed", value: haiku }, effort: { mode: "fixed", value: "low" } } };
  const { host, screen } = await card(team("saved_team", changed));
  await click(saveButton(screen));
  const dialog = screen.querySelector(".dialog");
  assert.match(text(dialog), /Save this team/);
  assert.match(text(dialog?.querySelector(".save-team-roles")), /LeadSonnet 5\.5highCodingHaiku 5\.5low/);
  // The same marks as the Team tab.
  assert.equal(all(dialog!, ".save-team-role .role-tile.bare").length, 2);
  await click([...all(screen, ".dialog button")].find((b) => text(b) === "Save"));
  const sent = host.request("save_task_team");
  assert.deepEqual([field(sent, "task_id"), field(sent, "name")], [1, "Fix the refund rounding"]);
});

test("a saved team used as it is offers no Save team", async () => {
  const { screen } = await card(team("saved_team", null));
  assert.equal(saveButton(screen), undefined);
});

test("an Auto team offers Save team, saves the task's team, and then says Saved as", async () => {
  globalThis.localStorage.removeItem("teamSaved");
  const { host, screen, model } = await card(team("auto", null));
  await click(saveButton(screen));
  // The first save says where team instructions go (E57).
  assert.equal(text(screen.querySelector(".dialog .save-team-later")), "Add team instructions later in Teams.");
  await click([...all(screen, ".dialog button")].find((b) => text(b) === "Save"));
  assert.equal(field(host.request("save_task_team"), "task_id"), 1);
  // The task's team reads again after saving.
  host.auto.task_execution = () => team("auto", null, { team_id: 7, name: "Fix the refund rounding" });
  await host.reply("save_task_team", home({ tasks: [task(1, { status: done, title: "Fix the refund rounding" })] }));
  await waitFor(() => [...all(screen, "button")].some((b) => text(b) === "Saved as Fix the refund rounding"), "Saved as");
  assert.equal(model.firstTeamSave(), false);
});

test("a saved task team says Saved as the team and opens it in Teams", async () => {
  const changed = { coding: { speed: "standard", model: { mode: "fixed", value: haiku }, effort: { mode: "fixed", value: "low" } } };
  const { screen, model } = await card(team("saved_team", changed, { team_id: 42, name: "Refunds" }));
  assert.equal(saveButton(screen), undefined);
  const saved = [...all(screen, "button")].find((b) => text(b) === "Saved as Refunds");
  assert.ok(saved, "Saved as link");
  await click(saved);
  assert.equal(model.store.state.screen, "teams");
  assert.equal(model.store.state.teamsOpen, 42);
});

test("where each role's model comes from is the core's word, a model the Lead set at approval being this task's", async () => {
  // The core says the Lead's model was given when the team was approved, which
  // the snapshot alone cannot tell; it says nothing about Coding.
  const { model } = await card({ ...team("auto", null), model_sources: { lead: "task" } });
  const scopes = pane(model).store.state.taskCrew?.members.map((m) => [m.id, m.scope]);
  assert.deepEqual(scopes, [["lead", "this task"], ["coding", null]]);
});
