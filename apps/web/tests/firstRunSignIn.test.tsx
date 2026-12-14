// The first run's Subscriptions (E84–E86): a sign-in that ended without
// signing in says so on its line, with Try again as the line's only button.
import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, quiet, setup } from "./support/app";
import { home, waitFor } from "./support/shell";
import { SettingsScreen } from "../src/screens/Settings";

const codex = {
  provider: "openai", usage_provider: "openai", display_name: "ChatGPT", cli_name: "Codex", login_command: "codex login",
  cli: { version: "0.9.0", installing: null, ready: "0.9.0", unverified: null, failure: null, new_models: [], requested: false },
  brand_key: "openai", model_menu_order: 1, multiple_accounts: true, executable: null, inheritance: [],
};

test("on the first run, a sign-in that didn't finish shows Try again alone, and Try again signs in again", async () => {
  const host = quiet(setup());
  const data = home({ connections: [codex], sign_in: { provider: "openai", running: false, error: "The browser was closed" } });
  host.auto.home = () => data;
  const model = await opened(host, data);
  assert.equal(model.store.state.firstRun, "subscriptions");
  const screen = await draw(<SettingsScreen model={model} />);
  const line = screen.querySelector(".settings-box .settings-line")!;
  assert.match(text(line), /Sign-in didn't finish/);
  assert.deepEqual(all(line, "button").map(text), ["Try again"]);
  // No second failure line under it.
  assert.equal(screen.querySelector(".account-failure"), null);
  await click(all(line, "button")[0]);
  assert.equal(host.request("sign_in").provider, "openai");
});

test("⌘N returns to Subscriptions until the first account works", async () => {
  const host = quiet(setup());
  const data = home({ connections: [codex] });
  host.auto.home = () => data;
  const model = await opened(host, data);
  model.openSettings("general");
  model.startNewTask();
  assert.equal(model.store.state.settingsSection, "subscriptions");
  assert.equal(model.canStartNewTask(), false);
  const screen = await draw(<SettingsScreen model={model} />);
  assert.match(text(screen), /Connect one to start/);
  assert.match(text(screen), /ChatGPT/);
  assert.doesNotMatch(text(screen), /Codex|0\.9\.0/);
  host.auto.home = () => home({ connections: [codex], clients: [{ provider: "openai", executable: "codex", account: "account" }] });
  model.refreshHome();
  await waitFor(() => !!screen.querySelector(".first-ready-go"), "first account ready");
  assert.doesNotMatch(text(screen), /Connect one to start/);
  assert.equal(model.canStartNewTask(), true);
  await click(screen.querySelector(".first-ready-go"));
  assert.equal(model.store.state.firstRun, "folder");
});

test("Connect prepares one subscription and continues without a second click", async () => {
  const host = quiet(setup());
  const missing = { ...codex, cli: { ...codex.cli, version: null, ready: null } };
  const data = home({ connections: [missing] });
  host.auto.home = () => data;
  const model = await opened(host, data);
  const screen = await draw(<SettingsScreen model={model} />);
  assert.equal(host.sentCount("retry_cli_download"), 0);
  await click(all(screen, "button").find(b => text(b) === "Connect")!);
  assert.equal(host.request("retry_cli_download").provider, "openai");
  const installing = { version: "0.9.0", received: 0, total: null };
  await host.reply("retry_cli_download", home({ connections: [{ ...missing, cli: { ...missing.cli, installing } }] }));
  assert.equal(host.sentCount("begin_connection"), 0);
  host.auto.home = () => home({ connections: [codex] });
  model.refreshHome();
  await waitFor(() => host.count("begin_connection") === 1, "connect after download");
  assert.equal(host.request("begin_connection").provider, "openai");
});
