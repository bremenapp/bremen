// Subscriptions' default account and Add account (E10), and ⌘K's Switch
// default account (E78).
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, quiet, setup } from "./support/app";
import { home } from "./support/shell";
import { SettingsScreen } from "../src/screens/Settings";
import { goToTask } from "../src/screens/Sidebar";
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
  assert.match(text(screen.querySelector(".settings-box-head")!), /Finish signing in in your browser/);
  for (const line of all(screen, ".account-line")) assert.doesNotMatch(text(line), /Finish signing in/);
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
  const choice = { product: "codex", model: "model-a", model_offered: true, affected: ["Task #42 · Lead"], alternatives: ["model-b"], replacement: null };
  await host.reply("set_default_account", { missing_models: [choice] });
  await update(() => {});
  assert.match(text(screen.querySelector(".dialog")), /model-a/);
  assert.equal(model.store.state.home?.default_accounts?.openai, "personal");
  assert.match(text(screen.querySelector(".dialog")), /Task #42 · Lead/);
  assert.match(text(screen.querySelector(".dialog")), /current settings/);
  assert.match(text(screen.querySelector(".dialog")), /saved effort or speed/);
  const select = () => screen.querySelector("select[aria-label='Replacement for model-a']") as HTMLSelectElement;
  assert.equal(select().value, "model-b");
  assert.ok(button("Change default"));
  assert.equal(host.count("set_default_account"), 0);
  await update(() => {
    select().value = "";
    select().dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  assert.ok(button("Change anyway"));
  assert.match(text(screen.querySelector(".dialog")), /Calls may fail for model-a/);
  await click(button("Cancel"));
  await click(button("Make default"));
  await host.reply("set_default_account", { missing_models: [{ ...choice, model_offered: false, alternatives: [] }] });
  await update(() => {});
  assert.match(text(screen.querySelector(".dialog")), /doesn’t offer this model.*No compatible replacement/);
  await click(button("Cancel"));
  assert.equal(host.count("set_default_account"), 0);
  await click(button("Make default"));
  const multiple = { ...choice, alternatives: ["model-b", "model-c"] };
  await host.reply("set_default_account", { missing_models: [multiple] });
  await update(() => {});
  const field = select();
  assert.equal(field.value, "");
  assert.ok(button("Change anyway"));
  await update(() => {
    field.value = "model-b";
    field.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  await click(button("Change default"));
  assert.deepEqual(host.request("set_default_account").confirmed_missing, [{ ...multiple, replacement: "model-b" }]);
  await host.reply("set_default_account", data({ default_accounts: { openai: "work" } }));
});
