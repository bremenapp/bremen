// The first run's Subscriptions (E84–E86): a sign-in that ended without
// signing in says so on its line, with Try again as the line's only button.
import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, quiet, setup, taskView } from "./support/app";
import { home, waitFor, task } from "./support/shell";
import { FirstFolderScreen } from "../src/screens/FirstFolder";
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
  assert.match(text(screen), /uses that account.*browser opens/);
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

test("first launch connects once and starts a task without a folder", async () => {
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
  const connected = { connections: [codex], clients: [{provider:"openai",executable:"codex",account:"work"}] };
  host.auto.home = () => home(connected);
  await host.reply("begin_connection", home(connected));
  await waitFor(() => !!screen.querySelector(".first-ready-go"), "first working account");
  await click(screen.querySelector(".first-ready-go"));
  const folders = await draw(<FirstFolderScreen model={model} />);
  await click(all(folders, "button").find(b => text(b) === "Continue without a folder"));
  model.setNewRequest("Explain this design");
  model.createTask(() => {});
  assert.equal(host.request("new_task").project, undefined);
  const created = home({ ...connected, tasks: [task(1, { no_folder: true, project: "/data/chats/1" })] });
  host.auto.home = () => created;
  await host.reply("new_task", {
    operation_id: "first", state: "ready", progress: { phase: "ready", stage: "start_lead", task_id: 1, percent: null },
    result: { task_id: 1, view: taskView("first", { running: true }), home: created, run_error: null },
  });
  assert.equal(model.focused()?.id, 1);
  assert.equal(host.sentCount("new_task"), 1);
  assert.equal(host.sentCount("begin_connection"), 1);
});

// Only the mock host offers a third subscription. Its request key, usage ID,
// display name and executable deliberately differ.
test("a third subscription installs, cancels and reconnects by its host key", async () => {
  const host = quiet(setup());
  const claude = { ...codex, provider: "claude", usage_provider: "anthropic", display_name: "Claude", cli_name: "Claude Code", brand_key: "anthropic", model_menu_order: 0 };
  const third = { ...codex, provider: "fixture_google", usage_provider: "google", display_name: "Gemini", cli_name: "Fixture Tool",
    brand_key: "google", model_menu_order: 2, multiple_accounts: false, login_command: "fixture login" };
  const data = (patch: Record<string, unknown>) => home({ connections: [claude, codex,
    { ...third, cli: { ...third.cli, version: null, ready: null, ...patch } }] });
  host.auto.home = () => data({});
  const model = await opened(host, data({}));
  const screen = await draw(<SettingsScreen model={model} />);
  const row = () => all(screen, ".settings-line").find(line => text(line).includes("Gemini"))!;
  const press = (label: string) => click(all(row(), "button").find(b => text(b) === label)!);
  assert.doesNotMatch(text(screen), /Fixture Tool/);
  await press("Connect");
  assert.equal(host.request("retry_cli_download").provider, "fixture_google");
  const installing = { version: "1.0.0", received: 100, total: 200 };
  await host.reply("retry_cli_download", data({ installing }));
  await press("Cancel");
  assert.equal(host.request("cancel_cli_download").provider, "fixture_google");
  await host.reply("cancel_cli_download", data({ failure: { version: null, message: "Cancelled", retry_at_ms: null } }));
  assert.equal(host.sentCount("begin_connection"), 0);
  await press("Try again");
  assert.equal(host.request("retry_cli_download").provider, "fixture_google");
  await host.reply("retry_cli_download", data({ version: "1.0.0" }));
  assert.equal(host.request("begin_connection").provider, "fixture_google");
  assert.equal(host.sentCount("begin_connection"), 1);
});

test("an interrupted installation resumes once and a temporary failure preserves Connect", async () => {
  const data = new Map<string, string>();
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
    get length() { return data.size; }, key: (i: number) => [...data.keys()][i],
    getItem: (k: string) => data.get(k), setItem: (k: string, v: string) => data.set(k, v),
    removeItem: (k: string) => data.delete(k),
  } });
  try {
    const missing = { ...codex, cli: { ...codex.cli, version: null, ready: null } };
    const initial = home({ connections: [missing] });
    const first = quiet(setup());
    const before = await opened(first, initial);
    before.connect(codex.provider);
    assert.equal(first.sentCount("retry_cli_download"), 1);
    const host = quiet(setup());
    const after = await opened(host, initial);
    assert.equal(host.sentCount("retry_cli_download"), 1);
    const failure = { version: null, message: "offline", retry_at_ms: Date.now() + 60000 };
    await host.reply("retry_cli_download", home({ connections: [{ ...missing, cli: { ...missing.cli, failure } }] }));
    assert.equal(host.sentCount("begin_connection"), 0);
    host.auto.home = () => home({ connections: [codex] });
    after.refreshHome();
    await waitFor(() => host.sentCount("begin_connection") === 1, "connection after automatic retry");
    assert.equal([...data.keys()].some(key => key.endsWith(":connecting")), false);
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else Reflect.deleteProperty(globalThis, "localStorage");
  }
});

test("a completed installation resumes once after a concurrent request fails", async () => {
  const host = quiet(setup());
  const missing = { ...codex, cli: { ...codex.cli, version: null, ready: null } };
  const model = await opened(host, home({ connections: [missing] }));
  model.connect(codex.provider);
  const installing = { version: "0.9.0", received: 0, total: null };
  await host.reply("retry_cli_download", home({ connections: [{ ...missing, cli: { ...missing.cli, installing } }] }));
  model.setCliAutoUpdate(false);
  host.auto.home = () => home({ connections: [codex] });
  model.refreshHome();
  await waitFor(() => !!model.store.state.home?.connections?.[0]?.cli?.version);
  assert.equal(host.sentCount("begin_connection"), 0);
  await host.fail("set_cli_auto_update", "offline");
  await waitFor(() => host.sentCount("begin_connection") === 1);
  assert.equal(host.request("begin_connection").provider, codex.provider);
  await host.reply("begin_connection", home({ connections: [codex] }));
  assert.equal(host.sentCount("begin_connection"), 1);
});

test("a previous sign-in error does not offer another retry during installation", async () => {
  const host = quiet(setup());
  const installing = { version: "0.9.0", received: 0, total: null };
  const copy = { ...codex, cli: { ...codex.cli, version: null, ready: null, installing } };
  const model = await opened(host, home({ connections: [copy], sign_in: { provider: codex.provider, running: false, error: "Closed" } }));
  const screen = await draw(<SettingsScreen model={model} />);
  assert.deepEqual(all(screen.querySelector(".settings-box .settings-line")!, "button").map(text), ["Cancel"]);
});

test("cancelling a new browser sign-in leaves only Connect and can start again", async () => {
  const host = quiet(setup());
  const check = { provider: "openai", stage: "failed", stages: ["checking_login", "failed"],
    failure: { kind: "signed_out", command: "codex login" }, inheritance: [] };
  const data = { connections: [codex], connection_checks: [check] };
  const waiting = home({ ...data, sign_in: { provider: "openai", running: true } });
  host.auto.home = () => waiting;
  const model = await opened(host, waiting);
  const screen = await draw(<SettingsScreen model={model} />);
  await click(all(screen, "button").find(b => text(b) === "Cancel")!);
  host.auto.home = () => home(data);
  await host.reply("cancel_sign_in", home(data));
  assert.equal(screen.querySelector(".account-failure"), null);
  assert.deepEqual(all(screen.querySelector(".settings-box")!, "button").map(text), ["Connect"]);
  await click(all(screen, "button").find(b => text(b) === "Connect")!);
  await host.reply("begin_connection", home(data));
  await waitFor(() => host.sentCount("sign_in") === 1, "one new browser sign-in");
});
