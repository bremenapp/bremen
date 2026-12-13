// Auto's team proposal card (E08, E80): the Lead's own row first, then each
// proposed role as a bare mark, name, reason and model chip; no question title,
// fold or ⋯ menu. Return starts with the team, or sends the field's words to
// the Lead. With one subscription the head says every role runs on it.
import { all, draw, text, type, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { execution, field, home, waitFor } from "./support/shell";
import { WaitSheet } from "../src/screens/WaitSheet";

const opus = { provider: "anthropic", account: "a", product: "claude", model: "claude-opus-5-5" };
const sol = { provider: "openai", account: "o", product: "codex", model: "gpt-6.1-sol" };
const capability = (model: typeof opus) => ({ model, effort: { kind: "levels", values: ["low", "high"] }, speeds: ["standard"] });
const lead = {
  kind: "role",
  value: { reference: { id: 1, revision: 1 }, definition: {
    name: "Lead", description: "Plans the work, assigns roles and checks the result", instructions: "", speed: "standard",
    symbol: "compass", functions: [],
  } },
};
const proposal = {
  awaiting_team: true,
  question: "Team for this task",
  team_proposal: { roles: [
    { role: null, name: "Coding", instructions: "Build", symbol: "code", model: opus, effort: "high", reason: "Builds the screens" },
  ] },
};

async function sheet(models: (typeof opus)[], offer: Record<string, unknown> = proposal) {
  const host = quiet(setup());
  const snapshot = execution("Auto", [{ id: "lead", name: "Lead" }]);
  const config = snapshot.config as Record<string, unknown>;
  config.composition = "auto";
  config.roles = (config.roles as Record<string, unknown>[]).map((role) => ({
    ...role, execution: { model: { mode: "fixed", value: opus }, effort: { mode: "fixed", value: "high" } },
  }));
  Object.assign(host.auto, { task_execution: () => snapshot, crews: () => ({ crews: [lead], models: models.map(capability) }) });
  // The host names each subscription.
  const claude = {
    provider: "anthropic", usage_provider: "anthropic", display_name: "Claude", cli_name: "claude", login_command: "claude login",
    brand_key: "claude", model_menu_order: 0, multiple_accounts: false, executable: null, inheritance: [],
  };
  const model = await opened(host, home({ connections: [claude] }));
  model.openTask(1);
  await host.reply("open_task", taskView("auto", offer));
  await waitFor(() => pane(model).store.state.taskCrew !== null, "task team");
  // The card asks for the roles and models it shows.
  const card = await draw(<WaitSheet task={pane(model)} />);
  await waitFor(() => model.store.state.crews !== null, "roles and models");
  await update(() => {});
  return { host, card };
}

const press = (target: EventTarget) =>
  update(() => { target.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); });
const sent = (host: Awaited<ReturnType<typeof sheet>>["host"]) => field(host.request("action"), "action") as Record<string, unknown>;

test("the Lead's row comes first, and each role is a bare mark with no title, fold or menu around it", async () => {
  const { card } = await sheet([opus]);
  const rows = all(card, ".proposal-row");
  assert.deepEqual(rows.map((r) => text(r.querySelector(".proposal-name"))), ["Lead", "CodingNew"]);
  assert.equal(text(rows[0]?.querySelector(".proposal-reason")), "Plans the work, assigns roles and checks the result");
  assert.equal(text(rows[0]?.querySelector(".model-chip")), "Opus 5.5high");
  assert.equal(all(card, ".proposal-row .role-tile:not(.bare)").length, 0);
  assert.equal(card.querySelector(".sheet-title"), null);
  assert.equal(card.querySelector(".wait-chevron"), null);
  assert.equal(card.querySelector(".wait-head")?.tagName, "DIV");
  assert.equal(all(card, "button").find((b) => b.getAttribute("aria-label") === "Add or remove roles"), undefined);
  const start = all(card, ".card-primary")[0];
  assert.equal(text(start), "Start with this team");
  assert.ok(start?.querySelector(".icon, svg"), "Start shows its ↩");
});

test("Return starts with the team", async () => {
  const { host, card } = await sheet([opus]);
  await press(card);
  assert.equal(sent(host).action, "approve_team");
});

test("with words in the field, Return sends them to the Lead instead", async () => {
  const { host, card } = await sheet([opus]);
  const words = card.querySelector(".own-field")!;
  await type(words, "Drop Coding");
  await press(words);
  const message = sent(host);
  assert.deepEqual([message.action, message.text], ["message", "Drop Coding"]);
});

test("with one subscription the head says every role runs on it; with two it says nothing", async () => {
  const one = await sheet([opus]);
  assert.equal(text(one.card.querySelector(".wait-head .card-meta")), "All on Claude");
  const two = await sheet([opus, sol]);
  assert.equal(two.card.querySelector(".wait-head .card-meta"), null);
});

test("Review on Coding's model says so beside its chip, and the team can still start", async () => {
  const role = (name: string, symbol: string, model: typeof opus) => ({ role: null, name, instructions: "", symbol, model, effort: "high", reason: "" });
  const offer = (review: typeof opus) => ({ ...proposal, team_proposal: { roles: [role("Coding", "code", opus), role("Review", "shield_check", review)] } });
  const same = await sheet([opus, sol], offer(opus));
  const rows = all(same.card, ".proposal-row");
  assert.deepEqual(rows.map((r) => text(r.querySelector(".proposal-same"))), ["", "", "same as Coding"]);
  await press(same.card);
  assert.equal(sent(same.host).action, "approve_team");
  const other = await sheet([opus, sol], offer(sol));
  assert.equal(other.card.querySelector(".proposal-same"), null);
});
