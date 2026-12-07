// The sign-out card (E41, E51): Sign in again, and for each role on the
// signed-out account another connected model, the first one preselected;
// Continue with these models sends them and goes on.
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { execution, field, home, waitFor } from "./support/shell";
import { LeadStopRow } from "../src/screens/Composer";

const opus = { provider: "anthropic", account: "a", product: "claude", model: "claude-opus-5-5" };
const fable = { provider: "anthropic", account: "a", product: "claude", model: "claude-fable-5-2" };
const sol = { provider: "openai", account: "o", product: "codex", model: "gpt-6.1-sol" };
const astra = { provider: "openai", account: "o", product: "codex", model: "gpt-6-astra" };
const capability = (model: typeof opus) => ({ model, effort: { kind: "levels", values: ["low", "high"] }, speeds: ["standard"] });

async function card(models: (typeof opus)[], extra: Record<string, unknown> = {}) {
  const host = quiet(setup());
  const snapshot = execution("T", [{ id: "lead", name: "Lead" }, { id: "coding", name: "Coding" }, { id: "review", name: "Review" }]);
  const config = snapshot.config as Record<string, unknown>;
  const runs: Record<string, typeof opus> = { lead: opus, coding: opus, review: astra };
  config.roles = (config.roles as Record<string, unknown>[]).map((role) => ({
    ...role, execution: { model: { mode: "fixed", value: runs[role.id as string] }, effort: { mode: "fixed", value: "high" } },
  }));
  Object.assign(host.auto, { task_execution: () => snapshot, crews: () => ({ crews: [], models: models.map(capability) }) });
  const model = await opened(host, home());
  model.openTask(1);
  await host.reply("open_task", taskView("s1", { lead_stop_reason: "signed_out", lead_account: "a", ...extra }));
  await waitFor(() => pane(model).store.state.taskCrew !== null, "task team");
  const screen = await draw(<LeadStopRow task={pane(model)} />);
  await waitFor(() => model.store.state.crews !== null, "models");
  await update(() => {});
  return { host, screen };
}

test("each role on the signed-out account gets another model, and Continue sends them", async () => {
  const { host, screen } = await card([opus, fable, sol, astra]);
  assert.match(text(screen), /needs you to sign in again/);
  // Review runs on another account and keeps its model.
  const rows = all(screen, ".limit-swap");
  assert.deepEqual(rows.map((row) => text(row.querySelector(".limit-swap-role"))), ["Lead", "Coding"]);
  assert.deepEqual(rows.map((row) => text(row.querySelector(".limit-swap-from"))), ["Opus 5.5", "Opus 5.5"]);
  // The other account's first model is preselected; the signed-out account's models are not offered.
  assert.deepEqual(rows.map((row) => text(row.querySelector(".limit-swap-to"))), ["GPT-6.1 Sol", "GPT-6.1 Sol"]);
  const go = [...all(screen, "button")].find((b) => text(b) === "Continue with these models");
  assert.ok(go);
  await click(go);
  const sent = field(host.request("action"), "action") as Record<string, unknown>;
  assert.equal(sent.action, "continue_on_models");
  assert.deepEqual(sent.models, [
    { role: "lead", model: sol, effort: "high" },
    { role: "coding", model: sol, effort: "high" },
  ]);
});

test("with no other connected model the card offers only Sign in again", async () => {
  const { screen } = await card([opus, fable]);
  assert.equal(all(screen, ".limit-swap").length, 0);
  assert.match(text(screen), /Lead waits until you sign in; nothing is lost\./);
  assert.equal([...all(screen, "button")].some((b) => text(b) === "Continue with these models"), false);
});
