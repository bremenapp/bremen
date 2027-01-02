// Subscriptions' default account and Add account (E10), and ⌘K's Switch
// default account (E78).
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, quiet, setup, shell } from "./support/app";
import { home, pageClock } from "./support/shell";
import { SettingsScreen } from "../src/screens/Settings";
import { goToTask, Sidebar } from "../src/screens/Sidebar";
import { ModalHost } from "../src/ui/Modal";
import { ChooserHost } from "../src/ui/Chooser";

const codex = {
  provider: "codex", usage_provider: "openai", display_name: "Codex", cli_name: "Codex", login_command: "codex login",
  cli: { version: "0.9.0", installing: null, ready: null, unverified: null, failure: null, new_models: [], requested: false },
  brand_key: "openai", model_menu_order: 1, multiple_accounts: true, executable: null, inheritance: [],
};
const account = (id: string, label: string) =>
  ({ provider: "codex", executable: "/usr/local/bin/codex", account: id, label, ...(id === "work" ? { profile: "/accounts/added-1" } : {}) });
const data = (extra: Record<string, unknown> = {}) => home({
  connections: [codex], clients: [account("personal", "Personal"), account("work", "Work")],
  default_accounts: { openai: "personal" }, ...extra,
});

test("the default account is tagged Default, another has Make default, and the box has Add account", async () => {
  const host = quiet(setup());
  host.auto.home = () => data();
  const model = await opened(host, data());
  model.openSettings("subscriptions");
  const screen = await draw(<SettingsScreen model={model} />);
  const lines = all(screen, ".account-line");
  assert.match(text(lines[0]!), /Personal.*Default/);
  assert.equal(lines[0]!.querySelector(".account-default") !== null, true);
  const make = all(lines[1]!, "button").find((b) => text(b) === "Make default")!;
  await click(make);
  assert.deepEqual(host.request("set_default_account"), { op: "set_default_account", provider: "openai", account: "work" });
  await host.reply("set_default_account", data({ default_accounts: { openai: "work" } }));
  await update(() => {});
  assert.match(text(all(screen, ".account-line")[1]!), /Work.*Default/);
  const add = all(screen, ".settings-box-head button").find((b) => /Add account/.test(text(b)))!;
  await click(add);
  assert.equal(host.request("add_account").provider, "codex");
});

test("an Add account sign-in waits on the box's head, not on an account line", async () => {
  const host = quiet(setup());
  const waiting = data({ sign_in: { provider: "codex", running: true, adding: true } });
  host.auto.home = () => waiting;
  const model = await opened(host, waiting);
  model.openSettings("subscriptions");
  const screen = await draw(<SettingsScreen model={model} />);
  assert.match(text(screen.querySelector(".settings-box-head")!), /Continue in your browser/);
  for (const line of all(screen, ".account-line")) assert.doesNotMatch(text(line), /Continue in your browser/);
});

test("⌘K's Switch default account lists the accounts with the default selected", async () => {
  const host = quiet(setup());
  host.auto.home = () => data();
  const model = await opened(host, data());
  const screen = await draw(<ChooserHost />);
  await update(() => goToTask(model));
  const action = all(screen, "[role=option]").find((row) => text(row) === "Switch default account")!;
  await click(action);
  const rows = all(screen, "[role=option]");
  assert.deepEqual(rows.map(text), ["Personal", "Work"]);
  assert.equal(rows[0]!.getAttribute("aria-selected"), "true");
  await click(rows[1]!);
  assert.deepEqual(host.request("set_default_account"), { op: "set_default_account", provider: "openai", account: "work" });
});

test("a missing model needs confirmation before switching the default", async () => {
  const host = quiet(setup());
  const model = await opened(host, data());
  model.openSettings("subscriptions");
  const screen = await draw(<><SettingsScreen model={model} /><ModalHost /></>);
  const button = (label: string) => all(screen, "button").find((b) => text(b) === label)!;
  await click(button("Make default"));
  const choice = { product: "codex", model: "model-a", model_offered: true, affected: ["Team · Lead"], alternatives: ["model-b"], replacement: null };
  await host.reply("set_default_account", { missing_models: [choice] });
  await update(() => {});
  assert.match(text(screen.querySelector(".dialog")), /model-a/);
  assert.equal(model.store.state.home?.default_accounts?.openai, "personal");
  assert.match(text(screen.querySelector(".dialog")), /Team · Lead/);
  assert.match(text(screen.querySelector(".dialog")), /Existing tasks keep their accounts and models/);
  assert.match(text(screen.querySelector(".dialog")), /saved effort or speed/);
  const select = () => screen.querySelector("select[aria-label='Replacement for model-a']") as HTMLSelectElement;
  assert.equal(select().value, "model-b");
  assert.ok(button("Change default"));
  assert.equal(host.count("set_default_account"), 0);
  await update(() => {
    select().value = "";
    select().dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  assert.ok(button("Change default").hasAttribute("disabled"));
  assert.equal(host.count("set_default_account"), 0);
  await click(button("Cancel"));
  await click(button("Make default"));
  await host.reply("set_default_account", { missing_models: [{ ...choice, model_offered: false, alternatives: [] }] });
  await update(() => {});
  assert.match(text(screen.querySelector(".dialog")), /doesn’t offer this model.*No compatible replacement/);
  assert.ok(button("Change default").hasAttribute("disabled"));
  await click(button("Cancel"));
  assert.equal(host.count("set_default_account"), 0);
  await click(button("Make default"));
  const multiple = { ...choice, alternatives: ["model-b", "model-c"] };
  await host.reply("set_default_account", { missing_models: [multiple] });
  await update(() => {});
  const field = select();
  assert.equal(field.value, "");
  assert.ok(button("Change default").hasAttribute("disabled"));
  await update(() => {
    field.value = "model-b";
    field.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  await click(button("Change default"));
  assert.deepEqual(host.request("set_default_account").confirmed_missing, [{ ...multiple, replacement: "model-b" }]);
  await host.reply("set_default_account", data({ default_accounts: { openai: "work" } }));
});

test("a failed first reading can be retried from either screen without a fake zero", async () => {
  const host = quiet(setup());
  const identity = { provider: "openai", account: "personal" };
  const snapshot = (extra: Record<string, unknown>) => data({
    clients: [account("personal", "Personal")],
    catalog: [{ model: { ...identity, product: "codex", model: "gpt" } }], ...extra,
  });
  const failed = snapshot({ usage_failures: [{ ...identity, reason: "Usage offline" }] });
  host.auto.home = () => failed;
  const model = await opened(host, failed);
  model.openSettings("subscriptions");
  await host.reply("refresh_usage", failed);
  const screen = await draw(<><Sidebar model={model} /><SettingsScreen model={model} /></>);
  await click(screen.querySelector(".usage-line"));
  assert.match(text(screen.querySelector(".usage-popover")), /Usage offline/);
  assert.match(text(screen.querySelector(".account-failure")), /Usage offline/);
  assert.equal(screen.querySelector(".account-percent"), null);
  await click(screen.querySelector(".account-line .usage-refresh"));
  assert.equal(host.count("refresh_usage"), 1);
  assert.equal(all(screen, ".usage-refresh:disabled").length, 2);
  const success = snapshot({ usage: [{ ...identity, windows: [
    { window: "short", duration_minutes: 60, product: "codex", observed_ms: Date.now() },
    { window: "weekly", duration_minutes: 10080, product: "codex", used_percent: 0, observed_ms: Date.now() },
  ] }] });
  host.auto.home = () => success;
  await update(async () => { await host.reply("refresh_usage", success); });
  assert.doesNotMatch(text(screen), /Usage offline/);
  assert.equal(text(screen.querySelector(".account-percent")), "0%");
  assert.equal(all(screen, ".usage-popover-window").length, 1);
});

test("usage resets and ages on all surfaces without another Home or CLI read", async t => {
  const host = quiet(setup());
  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  const advance = pageClock(t);
  const identity = { provider: "openai", account: "personal" };
  const saved = data({
    clients: [account("personal", "Personal")],
    catalog: [{ model: { ...identity, product: "codex", model: "gpt" } }],
    usage: [{ ...identity, windows: [{ window: "short", duration_minutes: 300, product: "codex",
      used_percent: 97, observed_ms: now, resets_ms: now + 1000 }] }],
  });
  const model = await opened(host, saved);
  await host.reply("refresh_usage", saved);
  model.openSettings("subscriptions");
  model.visibility(true, false);
  const screen = await draw(<><Sidebar model={model} /><SettingsScreen model={model} /></>);
  const menu = () => shell.calls.findLast(call => call.cmd === "set_status")?.args.usage;
  const percent = () => text(screen.querySelector(".account-percent"));
  assert.equal(percent(), "97%");
  await click(screen.querySelector(".usage-line"));
  const tick = async (ms: number) => {
    now += ms;
    await update(() => advance(ms));
  };
  await tick(1000);
  assert.equal(percent(), "0%");
  assert.equal(text(screen.querySelector(".usage-popover-percent")), "0%");
  assert.deepEqual(menu(), [{ name: "Codex", windows: [0], tone: "" }]);
  await tick(300_000);
  assert.equal(screen.querySelector<HTMLElement>(".account-usage")?.style.opacity, "0.45");
  assert.equal(screen.querySelector<HTMLElement>(".usage-line")?.style.opacity, "0.45");
  assert.deepEqual(menu(), [{ name: "Codex (last known)", windows: [0], tone: "" }]);
  assert.equal(host.sentCount("refresh_usage"), 1);
  assert.equal(host.sentCount("home"), 0);
  assert.equal(model.store.state.home?.usage[0]?.windows[0]?.used_percent, 97);
});

test("a rejected usage request shows its reason until retry starts a new reading", async () => {
  const host = quiet(setup());
  const saved = data({ clients: [account("personal", "Personal")] });
  host.auto.home = () => saved;
  const model = await opened(host, saved);
  model.openSettings("subscriptions");
  const screen = await draw(<SettingsScreen model={model} />);
  await update(async () => { await host.fail("refresh_usage", "Cannot start the CLI"); });
  assert.match(text(screen), /Cannot start the CLI/);
  await click(screen.querySelector(".account-line .usage-refresh"));
  await update(async () => { await host.reply("refresh_usage", saved); });
  assert.doesNotMatch(text(screen), /Cannot start the CLI/);
});
