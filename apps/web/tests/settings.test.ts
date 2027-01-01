// Crews, roles, accounts, usage and Home pages.
import assert from "node:assert/strict";
import { test } from "node:test";
import { usageFor } from "../src/app/effort";
import { day } from "../src/app/format";
import { connectionCheck, connectionProblem, connectionRunning, signInFor } from "../src/app/model";
import { archiveNote } from "../src/app/text";
import type { ClientConfiguration, TaskRow, TaskUsageReport } from "../src/native/types";
import { providerColors } from "../src/ui/common";
import { AppModel, hidden, shutdownStatus, opened, providers, quiet, setup, shell, track, pane, taskView } from "./support/app";
import { leadMember } from "../src/app/teamRoles";
import { execution, savedTeam, field, home, sleep, task, waitFor } from "./support/shell";

const team = (id: number, revision: number) => {
  const snapshot = savedTeam(`T${id}`);
  return { kind: "team", value: { ...snapshot, reference: { id, revision } } };
};
const role = (id: number, name: string) => ({
  kind: "role",
  value: { reference: { id, revision: 1 }, definition: { name, instructions: "", speed: "standard", symbol: "sparkles", functions: [] } },
});
const crews = (ids: number[], revision: number, roles: unknown[] = []) =>
  ({ crews: [...ids.map((id) => team(id, revision)), ...roles], models: [] });
// The words a provider's first account shows under its row.
const failureText = (model: { store: { state: Parameters<typeof connectionProblem>[0] } }, provider: string) => {
  const state = model.store.state;
  return connectionProblem(state, provider, state.home?.clients.find((c: ClientConfiguration) => c.provider === provider) ?? null)?.text ?? null;
};
const definition = { name: "Review", instructions: "Keep these instructions", speed: "standard", symbol: "eye", functions: [] } as const;

test("deleting the last team names its revision, takes the host's list and falls back to Auto", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.loadCrews();
  await host.reply("crews", crews([1], 4));
  model.setNewChoice({ kind: "team", id: 1 });
  model.loadCrews();
  model.loadCrews();
  assert.equal(host.count("crews"), 1);
  model.deleteCrew(model.savedTeams()[0]!);
  const sent = host.request("delete_team");
  assert.deepEqual(sent, { op: "delete_team", expected: { id: 1, revision: 4 } });
  await host.reply("delete_team", crews([], 4));
  await host.reply("crews", crews([1], 4));
  assert.deepEqual(model.savedTeams(), []);
  assert.deepEqual(model.store.state.newChoice, { kind: "auto" });
});

test("with no saved team the Lead comes from the roles and a remembered team falls back to Auto", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ new_task_defaults: { who: { kind: "team", id: 7 }, project: null } }));
  assert.deepEqual(model.store.state.newChoice, { kind: "team", id: 7 });
  model.loadCrews();
  await host.reply("crews", crews([], 1, [role(3, "Coding"), role(1, "Lead")]));
  assert.deepEqual(model.leadRoleReference(), { id: 1, revision: 1 });
  assert.deepEqual(model.whoChoice(), { kind: "auto" });
  model.setNewRequest("Fix the cart total");
  model.createTask(() => {});
  assert.deepEqual(host.request("new_task").who, { kind: "auto" });
});

test("a chosen crew stays chosen when its revision changes; a saved crew is handed back", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.loadCrews();
  await host.reply("crews", crews([1], 1));
  model.setNewChoice({ kind: "team", id: 1 });
  model.loadCrews();
  await host.reply("crews", crews([1], 2));
  assert.deepEqual(model.store.state.newChoice, { kind: "team", id: 1 });
  let saved: number | undefined;
  model.createCrew("Docs", [], (created) => { saved = created.reference.id; });
  assert.equal(host.request("create_role_team").name, "Docs");
  await host.reply("create_role_team", { ...savedTeam("Docs"), reference: { id: 7, revision: 1 } });
  assert.equal(saved, 7);
});

test("a role form finishes only once saved, and its error stays with the form", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  let error: string | undefined;
  let completed = false;
  const role = { reference: { id: 3, revision: 1 }, definition };
  model.updateRole(role, definition, (message) => { error = message; }, () => { completed = true; });
  await host.fail("update_role", "A role named Lead already exists");
  assert.equal(completed, false);
  assert.equal(error, "A role named Lead already exists");
  assert.equal(model.store.state.error, null);
  model.updateRole(role, definition, (message) => { error = message; }, () => { completed = true; });
  await host.reply("update_role", { reference: { id: 3, revision: 2 }, definition });
  assert.equal(completed, true);
  completed = false;
  model.createRole(definition, [], (message) => { error = message; }, () => { completed = true; });
  await host.fail("create_role", "A role named Review already exists");
  assert.equal(completed, false);
  assert.equal(model.store.state.error, null);
});

test("removing an account previews first; confirming echoes the preview, even an empty one", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const connected: ClientConfiguration = { provider: "codex", executable: "/x/codex", account: "acct", profile: "/p/work", label: "Work" };
  let previewed: readonly unknown[] | undefined;
  model.removeAccount(connected, null, (uses) => { previewed = uses; });
  const preview = host.request("remove_account");
  assert.equal("confirmed_uses" in preview, false);
  assert.equal("profile" in preview, false);
  await host.reply("remove_account", { removed: false, uses: [], home: home() });
  assert.deepEqual(previewed, []);
  model.removeAccount(connected, []);
  assert.deepEqual(host.request("remove_account").confirmed_uses, []);
  await host.reply("remove_account", { removed: true, uses: [], home: home() });
  assert.equal(host.count("crews"), 1);
});

test("an attempt keeps the account name it ran under, and one account needs no name", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const identity = (account: string) => ({ provider: "openai", account, product: "codex", model: "m" });
  const attempt = (id: number, account: string, label: string | null) => ({
    submitted_turns: 1, usage: [],
    attempt: { id, account_label: label, assignment: { role: "implementation", model: identity(account), billing: "Subscription", selection: null, writes_workspace: false },
      started_ms: 0, ended_ms: 1, outcome: null, stop: null },
  });
  const report = (attempts: unknown[], labels: unknown[] = []) =>
    ({ account_labels: labels, attempts, tokens: [] }) as unknown as TaskUsageReport;
  model.openTask(1);
  pane(model).store.set({ report: report([attempt(1, "a", "Work"), attempt(2, "b", "Personal")]) });
  assert.equal(pane(model).taskAccountLabel(identity("a"), 1), "Work");
  assert.equal(pane(model).taskAccountLabel(identity("b"), 2), "Personal");
  // An unrecorded attempt falls back to the task's initial names, else nothing.
  pane(model).store.set({ report: report([attempt(1, "a", null), attempt(2, "b", null)],
    [{ provider: "openai", account: "a", product: "codex", label: "Work" }]) });
  assert.equal(pane(model).taskAccountLabel(identity("a"), 1), "Work");
  assert.equal(pane(model).taskAccountLabel(identity("b"), 2), null);
  pane(model).store.set({ report: report([attempt(1, "a", "Work")]) });
  assert.equal(pane(model).taskAccountLabel(identity("a"), 1), null);
});

test("older Home pages join below the first, and survive refreshing the first page", async () => {
  const host = quiet(setup());
  const lead = { id: "role-1", name: "Lead", symbol: "compass" };
  const row = (id: number, alone = false) => task(id, alone ? { alone: lead, no_folder: true } : {});
  const page = (from: number, to: number, next: number | null, alone: number[] = []) => home({
    tasks: Array.from({ length: to - from + 1 }, (_, i) => row(to - i, alone.includes(to - i))), next_before: next,
    notification_tasks: Array.from({ length: to }, (_, i) => ({ id: to - i, request: "Task" })),
  });
  const first = page(51, 100, 51);
  host.auto.home = () => first;
  const model = await opened(host, first);
  assert.equal(model.hasOlderTasks(), true);
  assert.equal(model.hasOlderTasks({ ...model.store.state, home: { ...model.store.state.home!, next_before: null } }), false);
  assert.equal(model.taskRows().length, 50);
  delete host.auto.home;
  model.loadOlderTasks();
  assert.equal(host.request("older_tasks").before, 51);
  await host.reply("older_tasks", { tasks: page(42, 50, null, [42]).tasks, next_before: null });
  assert.equal(model.taskRows().length, 59);
  assert.equal(model.isAlone(42), true);
  assert.equal(model.hasOlderTasks(), false);
  model.refreshHome();
  await waitFor(() => host.count("home") > 0, "home");
  while (host.count("home") > 0) await host.reply("home", first);
  assert.equal(model.taskRows().length, 59);
  assert.equal(model.taskRows().at(-1)?.id, 42);
});

test("a model's usage is its own account and product; summaries show only connected accounts", async () => {
  const host = quiet(setup());
  const window = (product: string, name: string, minutes: number, used: number | null, observed: number) =>
    ({ product, window: name, duration_minutes: minutes, used_percent: used, resets_ms: used === null ? null : 10, observed_ms: observed });
  const data = (catalog: unknown[]) => home({
    catalog,
    usage: [
      { provider: "openai", account: "aaa-old", plan: "Old plan", windows: [window("codex", "300m", 300, 20, 1)] },
      { provider: "openai", account: "current", plan: "Current plan", windows: [
        window("other", "300m", 300, 10, 1), window("codex", "300m", 300, 95, 2), window("codex", "10080m", 10080, null, 1)] },
      { provider: "anthropic", account: "current", plan: null, windows: [] },
    ],
  });
  const catalog = [
    { model: { provider: "openai", account: "current", product: "codex", model: "gpt" } },
    { model: { provider: "openai", account: "current", product: "codex", model: "gpt-other" } },
  ];
  host.auto.home = () => data(catalog);
  const model = await opened(host, data(catalog));
  const usage = () => model.store.state.home?.usage ?? [];
  const identity = (account: string, product = "codex") => ({ provider: "openai", account, product, model: "gpt" });
  const selected = usageFor(usage(), identity("current"))!;
  assert.equal(selected.plan, "Current plan");
  assert.deepEqual(selected.windows.map((w) => w.used_percent ?? null), [95, null]);
  // Several models share one account row; other products stay in the summary
  // but never stand in for a model's own windows.
  assert.equal(model.activeUsage().length, 1);
  assert.equal(model.activeUsage()[0]?.account, "current");
  assert.equal(model.activeUsage()[0]?.windows.length, 3);
  const menu = () => shell.calls.findLast(call => call.cmd === "set_status")?.args.usage;
  assert.deepEqual(menu(), [{ name: "openai (last known)", tone: "", windows: [0, 0] }]);
  assert.equal(usageFor(usage(), identity("aaa-old"))?.windows[0]?.used_percent, 20);
  assert.equal(usageFor(usage(), identity("absent")), null);
  assert.deepEqual(usageFor(usage(), identity("current", "absent"))?.windows, []);
  host.auto.home = () => data([]);
  model.refreshHome();
  await waitFor(() => model.activeUsage().length === 0, "empty summary");
  assert.deepEqual(menu(), []);
  assert.equal(usageFor(usage(), identity("aaa-old"))?.windows[0]?.used_percent, 20);
});

test("a usage cap belongs to its account; a window without a duration keeps its observed meter", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({
    catalog: [{ model: { provider: "anthropic", account: "a", product: "claude-code", model: "claude" } }],
    usage: [{ provider: "anthropic", account: "a", windows: [
      { product: "claude-code", window: "missing", duration_minutes: 60, used_percent: null, observed_ms: 1 },
      { product: "claude-code", window: "zero", duration_minutes: 120, used_percent: 0, observed_ms: 1 },
      { product: "claude-code", window: "provider_new", duration_minutes: null, used_percent: 15, resets_ms: Date.now() + 3_600_000, observed_ms: 1 },
      { product: "claude-code", window: "short", duration_minutes: 300, used_percent: 10, resets_ms: Date.now() + 3_600_000, observed_ms: 1 },
      { product: "claude-code", window: "extra_usage", duration_minutes: null, used_percent: 25, resets_ms: Date.now() + 3_600_000, observed_ms: 1 },
      { product: "claude-code", window: "other_account_window", duration_minutes: null, used_percent: 30, resets_ms: Date.now() + 3_600_000, observed_ms: 1 },
    ] }],
    policy: { revision: "fixture", models: [], windows: [
      { provider: "anthropic", account: "a", product: "claude-code", window: "provider_new", duration_minutes: null, percent: 90 },
      { provider: "anthropic", account: "b", product: "claude-code", window: "other_account_window", duration_minutes: null, percent: 90 },
    ] },
  }));
  assert.equal(model.cap("anthropic", "a", "provider_new"), 90);
  assert.equal(model.cap("anthropic", "a", "other_account_window"), null);
  assert.equal(model.activeUsage()[0]?.windows.length, 6);
  // The sidebar gauge shows known spans first, then a capped window without a duration.
  assert.deepEqual(model.sharedWindows(model.activeUsage()[0]!).map((w) => w.window), ["zero", "short", "provider_new"]);
});



test("usage reads ask only for old accounts, once per account at a time, and never mark the model busy", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const now = Date.now();
  const usage = (account: string, observed: number) => ({
    provider: "openai", account,
    windows: [{ product: "codex", window: "primary", duration_minutes: 300, used_percent: 10, resets_ms: now + 3_600_000, observed_ms: observed }],
  });
  const fresh = usage("fresh", now);
  const old = usage("old", now - 10 * 60 * 1000);
  model.refreshUsage([fresh, old]);
  assert.equal(host.count("refresh_usage"), 1);
  assert.equal(model.store.state.busy, false);
  assert.equal(host.request("refresh_usage").account, "old");
  // Asked once, an account is not asked again while its read is pending.
  model.refreshUsage([old], true);
  assert.equal(host.count("refresh_usage"), 1);
  model.refreshUsage([fresh], true);
  assert.equal(host.count("refresh_usage"), 2);
  await host.fail("refresh_usage", "The CLI did not respond.");
  model.refreshUsage([old]);
  assert.equal(host.count("refresh_usage"), 1);
  model.refreshUsage([old], true);
  assert.equal(host.count("refresh_usage"), 2);
});

test("a second cap save while one runs is refused with a message, and saves after it ends", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const first = [{ provider: "openai", account: "first", limits: { "300m": 80 } }];
  const second = [{ provider: "openai", account: "second", limits: { "300m": 70 } }];
  model.setLimits(first);
  model.setLimits(second);
  assert.equal(host.sentCount("set_limits"), 1);
  assert.equal(model.store.state.busy, true);
  assert.equal(model.store.state.error, "Usage cap not saved: another change was in progress");
  await host.fail("set_limits", "Fixture write failure");
  assert.equal(model.store.state.busy, false);
  assert.equal(model.store.state.error, "Fixture write failure");
  model.setLimits(second);
  assert.equal(model.store.state.error, null);
  assert.equal(host.request("set_limits").account, "second");
  await host.reply("set_limits", home());
  assert.equal(model.store.state.busy, false);
  assert.equal(host.sentCount("set_limits"), 2);
});

test("caps for several accounts save one after another, even with the window hidden", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  hidden(model);
  model.setLimits([
    { provider: "openai", account: "first", limits: { "300m": 80 } },
    { provider: "openai", account: "second", limits: { "300m": 70 } },
  ]);
  assert.equal(host.request("set_limits").account, "first");
  await host.reply("set_limits", home());
  assert.equal(host.request("set_limits").account, "second");
  await host.reply("set_limits", home());
  assert.equal(model.store.state.busy, false);
  assert.equal(host.sentCount("set_limits"), 2);
});

test("provider names, usage IDs, order and colors come from the host, and leave with it", async () => {
  const host = quiet(setup());
  const connection = (provider: string, usage: string, name: string, brand: string, order: number) => ({
    provider, usage_provider: usage, display_name: name, cli_name: name, login_command: "new login", brand_key: brand, model_menu_order: order,
    multiple_accounts: true, executable: null, inheritance: [],
  });
  const data = home({ connections: [connection("new-cli", "new-vendor", "New provider", "new-brand", 0)] });
  const model = await opened(host, data);
  assert.deepEqual(model.store.state.home?.connections?.map((c) => c.provider), ["new-cli"]);
  assert.equal(providers.name("new-cli"), "New provider");
  assert.equal(providers.name("new-vendor"), "New provider");
  assert.equal(providers.usage("new-cli"), "new-vendor");
  assert.equal(providers.info("new-cli")?.multiple_accounts, true);
  assert.deepEqual(providerColors("new-cli"), ["var(--fog)"]);
  assert.deepEqual(providerColors("unrecognized"), ["var(--fog)"]);
  assert.equal(providers.name("unrecognized"), "unrecognized");
  // Caps are saved under the CLI's provider ID.
  model.setLimits([{ provider: "new-vendor", account: "a", limits: { "300m": 75 } }]);
  const request = await host.reply("set_limits", data);
  assert.deepEqual([request.provider, request.account], ["new-cli", "a"]);
  // Replaced metadata must not leave removed provider IDs behind.
  host.auto.home = () => home({ connections: [
    connection("claude", "anthropic", "Claude", "anthropic", 0), connection("codex", "openai", "Codex", "openai", 1),
    connection("antigravity", "google", "Antigravity", "google", 2),
  ] });
  model.refreshHome();
  await waitFor(() => providers.info("new-cli") === undefined, "metadata replaced");
  assert.deepEqual(["claude", "codex", "antigravity"].map((id) => providers.order(id)), [0, 1, 2]);
  assert.equal(providerColors("claude").length, 1);
  assert.equal(providerColors("codex").length, 1);
  assert.equal(providerColors("antigravity").length, 4);
});

test("a failed start keeps recovery on screen, and a retry opens", async () => {
  const host = setup();
  const model = track(new AppModel());
  const opening = model.open();
  await waitFor(() => host.count("open") === 1, "open");
  assert.equal(field(host.request("open"), "directory"), "/data");
  await host.fail("open", "Could not open tasks.sqlite: file is not a database");
  await opening;
  assert.equal(model.store.state.opened, false);
  assert.equal(model.store.state.busy, false);
  assert.equal(model.store.state.error, null);
  assert.match(model.store.state.startupFailure?.text ?? "", /tasks\.sqlite/);
  const retry = model.open();
  await waitFor(() => host.count("open") === 1, "open");
  assert.equal(model.store.state.busy, true);
  assert.notEqual(model.store.state.startupFailure, null);
  quiet(host);
  await host.reply("open", home());
  await retry;
  assert.equal(model.store.state.opened, true);
  assert.equal(model.store.state.startupFailure, null);
  await model.shutdown();
});

test("a repeated open while one is starting sends one open", async () => {
  const host = quiet(setup());
  const model = track(new AppModel());
  const first = model.open();
  const second = model.open();
  await waitFor(() => host.count("open") >= 1, "open");
  await sleep(20);
  assert.equal(host.sentCount("open"), 1);
  while (host.count("open") > 0) await host.reply("open", home());
  await Promise.all([first, second]);
  await model.shutdown();
});

const progress = (provider: string, stage: string, error?: string) =>
  ({ provider, stage, stages: ["finding_executable", stage], error, inheritance: [] });

test("a failed connection shows its reason on its own row until the user asks again", async () => {
  const verified = "Claude Code 9.0.0 cannot connect because CLI version metadata could not be verified; tested versions: 2.1.0.";
  const failed = home({ connection_checks: [progress("claude", "failed", verified)] });
  const host = quiet(setup());
  const model = await opened(host, failed);
  const reason = (provider: string) => failureText(model, provider);
  assert.equal(reason("claude"), verified);
  assert.equal(reason("codex"), null);
  // Asking again hides the old reason before the host answers.
  model.beginConnection("claude");
  assert.equal(host.request("begin_connection").provider, "claude");
  assert.equal(reason("claude"), null);
  await host.reply("begin_connection", home({ connection_checks: [progress("claude", "checking_login")] }));
  assert.equal(reason("claude"), null);
  host.auto.home = () => home({ connection_checks: [progress("claude", "failed", "Could not find the Claude CLI.")] });
  model.refreshHome();
  await waitFor(() => reason("claude") === "Could not find the Claude CLI.", "the new reason");
  host.auto.home = () => home({ connection_checks: [progress("claude", "cancelled")] });
  model.refreshHome();
  await waitFor(() => connectionCheck(model.store.state.home, "claude")?.stage === "cancelled", "cancelled");
  assert.equal(reason("claude"), null);
  // A refused request leaves the last check's reason, beside the request's own error.
  host.auto.home = () => failed;
  model.refreshHome();
  await waitFor(() => reason("claude") === verified, "the first reason");
  delete host.auto.home;
  model.beginConnection("claude");
  await host.fail("begin_connection", "Another connection check is running.");
  assert.equal(reason("claude"), verified);
  assert.equal(model.store.state.error, "Another connection check is running.");
});

test("Connect signs a signed-out CLI in through its own sign-in, once", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({}));
  const signedOut = { ...progress("codex", "failed", "Codex is signed out."), failure: { kind: "signed_out", command: "codex login" } };
  model.connect("codex");
  await host.reply("begin_connection", home({ connection_checks: [progress("codex", "checking_login")] }));
  host.auto.home = () => home({ connection_checks: [signedOut] });
  model.refreshHome();
  await waitFor(() => host.sentCount("sign_in") === 1, "the sign-in");
  assert.equal(host.request("sign_in").provider, "codex");
  assert.equal(host.request("sign_in").account, undefined);
  await host.reply("sign_in", home({ connection_checks: [signedOut], sign_in: { provider: "codex", running: true } }));
  assert.equal(signInFor(model.store.state.home, "codex", null)?.running, true);
  // The failed check that started it does not start another.
  model.refreshHome();
  await sleep(20);
  assert.equal(host.sentCount("sign_in"), 1);
  // Check Again on its own never signs in.
  model.beginConnection("codex");
  await host.reply("begin_connection", home({ connection_checks: [signedOut] }));
  assert.equal(host.sentCount("sign_in"), 1);
});

test("a check the app ran on its own shows its failure until a check of this session answers", async () => {
  const saved = "Claude Code signed out. Run \"claude auth login\" in Terminal, then connect again.";
  const client = (connection_error?: string) =>
    ({ provider: "claude", executable: "/usr/local/bin/claude", account: "account", connection_error });
  const host = quiet(setup());
  const model = await opened(host, home({ clients: [client(saved)] }));
  const reason = (provider: string) => failureText(model, provider);
  assert.equal(reason("claude"), saved);
  // Asking again hides it; a passing check of this session replaces it.
  model.beginConnection("claude");
  assert.equal(reason("claude"), null);
  await host.reply("begin_connection", home({ clients: [client(saved)], connection_checks: [progress("claude", "checking_login")] }));
  assert.equal(reason("claude"), null);
  host.auto.home = () => home({ clients: [client()], connection_checks: [progress("claude", "connected")] });
  model.refreshHome();
  await waitFor(() => connectionCheck(model.store.state.home, "claude")?.stage === "connected", "connected");
  assert.equal(reason("claude"), null);
});

test("both providers' failures stay on their own rows, and a success clears only its own", async () => {
  const claude = "Could not find the Claude CLI. Install it, then try again.";
  const codex = "Could not find the Codex CLI. Install it, then try again.";
  const host = quiet(setup());
  const model = await opened(host, home({ connection_checks: [progress("codex", "failed", codex), progress("claude", "failed", claude)] }));
  const reason = (provider: string) => failureText(model, provider);
  assert.equal(reason("claude"), claude);
  assert.equal(reason("codex"), codex);
  // Asking Codex again hides only Codex's reason.
  model.beginConnection("codex");
  assert.equal(reason("codex"), null);
  assert.equal(reason("claude"), claude);
  await host.reply("begin_connection", home({ connection_checks: [progress("codex", "checking_login"), progress("claude", "failed", claude)] }));
  assert.ok(connectionRunning(connectionCheck(model.store.state.home, "codex")));
  assert.ok(!connectionRunning(connectionCheck(model.store.state.home, "claude")));
  assert.equal(reason("claude"), claude);
  host.auto.home = () => home({ connection_checks: [progress("codex", "connected"), progress("claude", "failed", claude)] });
  model.refreshHome();
  await waitFor(() => connectionCheck(model.store.state.home, "codex")?.stage === "connected", "codex connected");
  assert.equal(reason("codex"), null);
  assert.equal(reason("claude"), claude);
});

test("a profile awaiting login reads as signed out, and a cancelled check gives back the saved error", async () => {
  const saved = "Codex 0.41 is older than Bremen supports.";
  const failure = { kind: "version_unsupported", found: "0.41.0", required: "0.48.0" } as const;
  const clients = [
    { provider: "codex", executable: "/x/codex", account: "acct", connection_error: saved, connection_failure: failure },
    { provider: "codex", executable: "/x/codex", profile: "/p/work", label: "Work" },
  ];
  const host = quiet(setup());
  const model = await opened(host, home({ clients, connection_checks: [progress("codex", "cancelled")] }));
  const state = model.store.state;
  const [working, awaiting] = state.home!.clients;
  assert.deepEqual(connectionProblem(state, "codex", working!), { failure, text: saved });
  assert.equal(connectionProblem(state, "codex", awaiting!)?.failure?.kind, "signed_out");
});

test("locating or removing the folder New task has chosen moves the choice with it", async () => {
  const host = quiet(setup());
  host.auto.project_info = () => ({ git: null, setup: null });
  const model = await opened(host, home({ projects: ["/old"], folder_missing: ["/old"] }));
  model.selectProject("/old");
  model.setBase("refs/heads/feature");
  model.setNewChoice({ kind: "team", id: 4 });
  shell.commands.pick_folder = () => "/new";
  void model.locateProject("/old");
  await waitFor(() => host.count("relocate_project") === 1, "the relocate request");
  assert.deepEqual([field(host.request("relocate_project"), "project"), field(host.request("relocate_project"), "to")], ["/old", "/new"]);
  await host.reply("relocate_project", home({ projects: ["/new"] }));
  await waitFor(() => model.store.state.project === "/new", "the choice following the folder");
  assert.equal(model.store.state.base, "refs/heads/feature");
  assert.deepEqual(model.store.state.newChoice, { kind: "team", id: 4 });
  model.removeProject("/new");
  await host.reply("remove_project", home({ projects: [] }));
  assert.equal(model.store.state.project, "");
});

test("each folder brings back the team picked there, else the one its last task used", async () => {
  const host = quiet(setup());
  host.auto.project_info = () => ({ git: null, setup: null });
  const research = { kind: "team", id: 4 } as const;
  const model = await opened(host, home({ projects: ["/a", "/b"], project_preferences: { "/b": { hidden: false, who: research } } }));
  model.selectProject("/a");
  model.setNewChoice({ kind: "team", id: 7 });
  model.selectProject("/b");
  assert.deepEqual(model.store.state.newChoice, research);
  model.selectProject("/a");
  assert.deepEqual(model.store.state.newChoice, { kind: "team", id: 7 });
});

test("a folder New task only took from the default follows Locate without becoming a choice", async () => {
  const host = quiet(setup());
  host.auto.project_info = () => ({ git: null, setup: null });
  const defaults = (project: string) => ({ who: { kind: "auto" }, project });
  const model = await opened(host, home({ projects: ["/old"], folder_missing: ["/old"], new_task_defaults: defaults("/old") }));
  await waitFor(() => model.store.state.project === "/old", "the default folder");
  shell.commands.pick_folder = () => "/new";
  void model.locateProject("/old");
  await waitFor(() => host.count("relocate_project") === 1, "the relocate request");
  await host.reply("relocate_project", home({ projects: ["/new"], new_task_defaults: defaults("/new") }));
  await waitFor(() => model.store.state.project === "/new", "the default following the folder");
  // Still not a choice: a later default applies.
  host.auto.home = () => home({ projects: ["/new", "/other"], new_task_defaults: defaults("/other") });
  model.refreshHome();
  await waitFor(() => model.store.state.project === "/other", "a later default");
});


test("a default folder that is gone is not read, and a read that failed before Home knew it leaves no error", async () => {
  const defaults = { who: { kind: "auto" }, project: "/gone" };
  // Known gone: nothing to read.
  const known = quiet(setup());
  const first = await opened(known, home({ projects: ["/gone"], folder_missing: ["/gone"], new_task_defaults: defaults }));
  await waitFor(() => first.store.state.project === "/gone", "the default folder");
  assert.equal(known.count("project_info"), 0);
  await first.shutdown();
  // Found gone only after its read failed: the next Home takes the error back.
  const late = quiet(setup());
  const model = await opened(late, home({ projects: ["/gone"], new_task_defaults: defaults }));
  await waitFor(() => late.count("project_info") === 1, "the folder read");
  await late.fail("project_info", "No such file or directory (os error 2)");
  await waitFor(() => model.store.state.error !== null, "the read's error");
  late.auto.home = () => home({ projects: ["/gone"], folder_missing: ["/gone"], new_task_defaults: defaults });
  model.refreshHome();
  await waitFor(() => model.store.state.error === null, "the error taken back");
});

test("a notification switch sends all three kinds and takes the saved choice from Home", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const before = model.store.state.home!.notifications;
  model.setNotifications({ ...before, completed: "off" });
  const notifications = { response_needed: "sound", completed: "off", failed: "silent" } as const;
  assert.deepEqual(host.request("set_notifications"), { op: "set_notifications", notifications });
  await host.reply("set_notifications", home({ notifications }));
  assert.deepEqual(model.store.state.home!.notifications, notifications);
});

test("an Archive row reads folder, Merged or the status, and the day it was archived", async () => {
  const at = Date.UTC(2026, 10, 20, 12);
  const archived = Date.UTC(2026, 10, 27, 12);
  const merged = task(1, { last_activity_ms: at, status: { kind: "done", reason: "completed", label: null, detail: null, resets_ms: null },
    pull_requests: [{ number: 631, url: "https://example.test/pr/631", state: "merged" }] }) as TaskRow;
  assert.equal(archiveNote(merged, "graphic-ml", archived), `graphic-ml · Merged · Archived ${day(archived)}`);
  const stopped = task(2, { last_activity_ms: at, status: { kind: "stopped", attention: "error", reason: "error", label: null, detail: null, resets_ms: null } }) as TaskRow;
  // Archived before Bremen recorded the time: the day it was last active.
  assert.equal(archiveNote(stopped, "No folder", undefined), `No folder · Stopped with an error · ${day(at)}`);
  assert.equal(archiveNote(task(3, { last_activity_ms: null }) as TaskRow, "demo", undefined), "demo");
  const host = quiet(setup());
  const model = await opened(host);
  model.openSettings("archive");
  model.refreshArchive();
  await host.reply("archive", { tasks: [merged], archived_ms: { "1": archived } });
  assert.equal(model.store.state.archive?.tasks[0]?.project, "/projects/demo");
  assert.equal(model.store.state.archive?.archived_ms["1"], archived);
});

test("the first run opens Subscriptions, then the folder step, then New task in that folder", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ projects: ["/projects/demo"] }));
  const state = () => model.store.state;
  assert.equal(state().firstRun, "subscriptions");
  assert.equal(state().screen, "settings");
  assert.equal(state().settingsSection, "subscriptions");
  model.chooseFirstFolder();
  assert.equal(state().firstRun, "folder");
  assert.equal(state().screen, "newTask");
  model.useFirstFolder("/projects/demo");
  assert.equal(state().firstRun, null);
  assert.equal(state().project, "/projects/demo");
});

test("a launch with a saved account skips the first run, and leaving a step ends it", async () => {
  const saved = { provider: "claude", executable: "/usr/local/bin/claude", account: "account" };
  const returning = await opened(quiet(setup()), home({ clients: [saved] }));
  assert.equal(returning.store.state.firstRun, null);
  assert.notEqual(returning.store.state.screen, "settings");
  const model = await opened(quiet(setup()), home());
  model.chooseFirstFolder();
  model.setScreen("teams");
  assert.equal(model.store.state.firstRun, null);
});

test("folder reads coalesce and a late failure cannot overwrite a newer choice of the same path", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.selectProject("/a");
  const first = host.request("project_info");
  model.selectProject("/a");
  assert.equal(host.count("project_info"), 1);
  model.selectProject("/b");
  model.selectProject("/a");
  await host.reply("project_info", { git: null, setup: null }, r => r !== first && r.project === "/a");
  await host.fail("project_info", "stale");
  await host.fail("project_info", "also stale");
  assert.equal(model.store.state.error, null);
  assert.equal(model.store.state.project, "/a");
  assert.ok(model.store.state.projectInfo);
});

test("switching the default reloads the open team's account even at the same revision", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ default_accounts: {openai:"personal"} }));
  model.openTask(1);
  await host.reply("open_task", taskView("first"));
  const before = host.sentCount("task_execution");
  host.auto.home = () => home({ default_accounts: {openai:"work"} });
  model.refreshHome();
  await waitFor(() => host.sentCount("task_execution") > before, "refresh the team");
});

test("a chosen folder loses stale Git details when missing and is read again on return", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.selectProject("/moving");
  await host.reply("project_info", { git: null, setup: null });
  assert.ok(model.store.state.projectInfo);
  host.auto.home = () => home({ projects: ["/moving"], folder_missing: ["/moving"] });
  model.refreshHome();
  await waitFor(() => model.folderMissing("/moving"), "the folder disappearing");
  assert.equal(model.store.state.projectInfo, null);
  assert.equal(host.sentCount("project_info"), 1);
  host.auto.home = () => home({ projects: ["/moving"] });
  model.refreshHome();
  await waitFor(() => host.count("project_info") === 1, "the folder returning");
  await host.reply("project_info", { git: null, setup: null });
  assert.ok(model.store.state.projectInfo);
});

test("a failed crew read releases the next picker and an edit supersedes a pending read", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.loadCrews();
  await host.fail("crews", "offline");
  model.loadCrews();
  await host.reply("crews", crews([1], 1));
  model.loadCrews();
  model.saveTeam(model.savedTeams()[0]!.reference, "copy");
  await host.reply("copy_team", home());
  assert.equal(host.count("crews"), 2);
  await host.reply("crews", crews([], 1));
  assert.equal(model.savedTeams().length, 1);
  await host.reply("crews", crews([1, 2], 1));
  assert.equal(model.savedTeams().length, 2);
});

test("concurrent team screens share a record read and a later open retries after failure", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.loadRecords();
  model.loadRecords();
  assert.equal(host.count("record_book"), 1);
  await host.fail("record_book", "offline");
  model.loadRecords();
  await host.reply("record_book", { teams: [], roles: [] });
  assert.deepEqual(model.store.state.records, { teams: [], roles: [] });
});

test("a new task cannot push a row into the gap between Home and an older page", async () => {
  const ids = (n: number) => Array.from({ length: n }, (_, i) => n - i);
  const first = (n: number) => home({
    tasks: ids(n).slice(0, 50).map(id => task(id)), next_before: n - 49,
    notification_tasks: ids(n).map(id => ({ id, request: "Task " + id })),
  });
  const host = quiet(setup());
  host.auto.home = () => first(101);
  const model = await opened(host, first(101));
  model.loadOlderTasks();
  await host.reply("older_tasks", { tasks: ids(51).slice(0, 50).map(id => task(id)), next_before: 2 });
  delete host.auto.home;
  model.refreshHome();
  await host.reply("home", first(102));
  model.loadOlderTasks();
  assert.equal(host.request("older_tasks").before, 2);
  await host.reply("older_tasks", { tasks: [task(1)], next_before: null });
  assert.deepEqual(model.taskRows().map(row => row.id), ids(102));
  assert.equal(model.hasOlderTasks(), false);
  assert.equal(host.sentCount("older_tasks"), 2);
});

test("a chat model change supersedes the initial execution read", async () => {
  const host = quiet(setup());
  delete host.auto.task_execution;
  const alone = { id: "role-1", name: "Coding", symbol: "code" };
  const data = home({ tasks: [task(1, { alone, no_folder: true })] });
  host.auto.home = () => data;
  const model = await opened(host, data);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const reply = (model: string, revision: number) => ({
    task_id: 1, revision, model: { provider: "openai", account: "a", product: "p", model }, effort: "medium",
  });
  const saved = reply("new", 2);
  pane(model).poll();
  pane(model).setChatModel(saved.model, "medium");
  await host.reply("set_chat_model", saved);
  await host.reply("poll", taskView("one"));
  await waitFor(() => host.count("poll") === 1, "poll again after the pre-save read");
  await host.reply("poll", taskView("one", { model_change: 1, workflow_revision: 4 }));
  const snapshot = (model: unknown) => execution(null, [{ id: "lead", name: "Coding", model, effort: "medium" }]);
  await host.reply("task_execution", snapshot(reply("old", 1).model));
  assert.equal(pane(model).store.state.taskCrew, null);
  await waitFor(() => host.count("task_execution") > 0, "refresh chat model");
  await host.reply("task_execution", snapshot(saved.model));
  assert.deepEqual(leadMember(pane(model).store.state.taskCrew)?.model, saved.model);
});

test("Home updates titles and statuses even when an older page arrives late", async () => {
  const host = quiet(setup());
  const first = home({ tasks: [task(2)], next_before: 2 });
  host.auto.home = () => first;
  const model = await opened(host, first);
  model.loadOlderTasks();
  delete host.auto.home;
  const status = { kind: "waiting" as const, reason: "reset" as const, detail: null, resets_ms: 900 };
  model.refreshHome();
  await host.reply("home", { ...first, notification_tasks: [{ id: 1, request: "Task", title: "Renamed", status }] });
  await host.reply("older_tasks", { tasks: [task(1)], next_before: null });
  assert.equal(model.taskRow(1)?.title, "Renamed");
  assert.deepEqual(model.taskRows()[1]?.status, status);
  model.refreshHome();
  await host.reply("home", { ...first, notification_tasks: [{ id: 1, request: "Task" }] });
  assert.equal(model.taskRow(1)?.title, null);
  assert.equal(model.taskRow(1)?.status, null);
  assert.equal(host.sentCount("older_tasks"), 1);
});

test("when every first-page row moves, load the gap before continuing the old cursor", async () => {
  const host = quiet(setup());
  const first = home({ tasks: [task(4), task(3)], next_before: 3 });
  host.auto.home = () => first;
  const model = await opened(host, first);
  model.loadOlderTasks();
  await host.reply("older_tasks", { tasks: [task(2), task(1)], next_before: null });
  delete host.auto.home;
  model.refreshHome();
  await host.reply("home", home({ tasks: [task(7), task(6)], next_before: 6,
    notification_tasks: [7, 6, 5, 4, 3, 2, 1].map(id => ({ id, request: "Task " + id })) }));
  model.loadOlderTasks();
  assert.equal(host.request("older_tasks").before, 6);
  await host.reply("older_tasks", { tasks: [task(5), task(4)], next_before: 4 });
  assert.deepEqual(model.taskRows().map(row => row.id), [7, 6, 5, 4, 3, 2, 1]);
});

test("a Home read started before a rename cannot undo the saved title", async () => {
  const host = quiet(setup());
  const first = home({ tasks: [task(1)] });
  host.auto.home = () => first;
  const model = await opened(host, first);
  delete host.auto.home;
  model.refreshHome();
  model.renameTask(1, "Saved");
  await host.reply("rename_task", home({ tasks: [task(1, { title: "Saved" })] }));
  await host.reply("home", first);
  assert.equal(model.taskRow(1)?.title, "Saved");
});

test("older pages drop removed tasks even when an earlier page request returns late", async () => {
  const host = quiet(setup());
  const first = home({ tasks: [task(4)], next_before: 4 });
  host.auto.home = () => first;
  const model = await opened(host, first);
  model.loadOlderTasks();
  await host.reply("older_tasks", { tasks: [task(3)], next_before: 3 });
  model.loadOlderTasks();
  delete host.auto.home;
  model.refreshHome();
  await host.reply("home", { ...first, notification_tasks: [4, 1].map(id => ({ id, request: "Task " + id })) });
  assert.equal(model.taskRow(3), undefined);
  await host.reply("older_tasks", { tasks: [task(2), task(1)], next_before: null });
  assert.deepEqual(model.taskRows().map(row => row.id), [4, 1]);
});

test("role edits survive busy requests, use the acknowledged revision and retry the latest draft", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const role = { reference: { id: 3, revision: 1 }, definition };
  const edits = model.crewDrafts;
  const key = "role:3";
  const change = (instructions: string) => {
    edits.change({ role, definition: { ...definition, instructions } });
    edits.flush(key);
  };
  change("first");
  change("second");
  change("last");
  assert.equal(field(host.request("update_role").definition, "instructions"), "first");
  await host.reply("update_role", { reference: { id: 3, revision: 2 }, definition });
  assert.equal(field(host.request("update_role").expected, "revision"), 2);
  assert.equal(field(host.request("update_role").definition, "instructions"), "last");
  await host.fail("update_role", "Disk full");
  const pending = edits.store.state.drafts.get(key)!;
  assert.equal(pending.error, "Disk full");
  edits.retry(key);
  await host.reply("update_role", { reference: { id: 3, revision: 3 }, definition });
  assert.equal(edits.store.state.drafts.size, 0);
});

test("queued edits to two members advance the same team revision without mixing instructions", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.loadCrews();
  await host.reply("crews", crews([1], 4));
  const team = model.savedTeams()[0]!;
  for (const member of [5, 7]) {
    model.crewDrafts.change({ team, member, custom: { added: "For " + member } });
    model.crewDrafts.flush("team:1:" + member);
  }
  assert.equal(host.request("set_team_role").role, 5);
  await host.reply("set_team_role", { ...team, reference: { id: 1, revision: 5 } });
  assert.equal(host.request("set_team_role").role, 7);
  assert.equal(field(host.request("set_team_role").expected, "revision"), 5);
  assert.equal(field(host.request("set_team_role").custom, "added"), "For 7");
  await host.reply("set_team_role", { ...team, reference: { id: 1, revision: 6 } });
  assert.equal(model.crewDrafts.store.state.drafts.size, 0);
});

test("quit waits for the newest edit and a failed save survives cancellation and retry", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const role = { reference: { id: 3, revision: 1 }, definition };
  const drafts = model.crewDrafts;
  drafts.change({ role, definition });
  const check = model.checkShutdown();
  assert.equal(host.count("shutdown_status"), 0);
  await host.fail("update_role", "Disk full");
  await waitFor(() => host.count("shutdown_status") === 1);
  await host.reply("shutdown_status", shutdownStatus());
  await check;
  assert.equal(drafts.store.state.drafts.get("role:3")?.error, "Disk full");
  model.cancelShutdownCheck();
  drafts.retry("role:3");
  const again = model.checkShutdown();
  await host.reply("update_role", { reference: { id: 3, revision: 2 }, definition });
  await waitFor(() => host.count("shutdown_status") === 1);
  await host.reply("shutdown_status", shutdownStatus());
  await again;
  assert.equal(drafts.store.state.drafts.size, 0);
});

test("model choices and instructions share the latest role and team edits", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.loadCrews();
  await host.reply("crews", crews([1], 4));
  const team = model.savedTeams()[0]!;
  const role = { reference: { id: 3, revision: 1 }, definition };
  const drafts = model.crewDrafts;
  const run = { model: { provider: "openai", account: "a", product: "codex", model: "gpt" }, effort: "high" } as const;
  drafts.editMember(team, 3, { added: "Keep this" });
  drafts.flush("team:1:3");
  drafts.editMember(team, 3, { run });
  drafts.flush("team:1:3");
  await host.reply("set_team_role", { ...team, reference: { id: 1, revision: 5 } });
  const next = host.request("set_team_role");
  assert.equal(field(next.expected, "revision"), 5);
  assert.deepEqual(next.custom, { added: "Keep this", run });
  drafts.editRole(role, run);
  drafts.editRole(role, { instructions: "Also keep this" });
  drafts.flush("role:3");
  await host.reply("set_team_role", { ...team, reference: { id: 1, revision: 6 } });
  const saved = { ...definition, ...run, instructions: "Also keep this" };
  assert.deepEqual(host.request("update_role").definition, saved);
  await host.reply("update_role", { ...role, definition: saved });
  assert.equal(drafts.store.state.drafts.size, 0);
});

test("an unnamed role survives a cancelled quit without sending an invalid save", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const role = { reference: { id: 3, revision: 1 }, definition };
  model.crewDrafts.editRole(role, { name: " ", instructions: "Not finished" });
  const check = model.checkShutdown();
  await host.reply("shutdown_status", shutdownStatus());
  await check;
  assert.equal(host.sentCount("update_role"), 0);
  assert.equal(model.crewDrafts.store.state.drafts.size, 1);
  model.cancelShutdownCheck();
  model.crewDrafts.editRole(role, { name: "Writer" });
  model.crewDrafts.flush("role:3");
  assert.equal(field(host.request("update_role").definition, "instructions"), "Not finished");
  await host.reply("update_role", { ...role, definition: { ...definition, name: "Writer", instructions: "Not finished" } });
});

test("a new default refreshes an open chat and supersedes an older read", async () => {
  const host = quiet(setup());
  const data = (account: string) => home({
    default_accounts: { openai: account },
    tasks: [task(1, { alone: { id: "lead", name: "Lead", symbol: "compass" }, no_folder: true })],
  });
  delete host.auto.task_execution;
  const model = await opened(host, data("a"));
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  delete host.auto.home;
  model.refreshHome();
  await host.reply("home", data("b"));
  const reply = (account: string) => execution(null, [{
    id: "lead", name: "Lead", model: { provider: "openai", account, product: "p", model: account }, effort: "medium",
  }]);
  await host.reply("task_execution", reply("a"));
  assert.equal(pane(model).store.state.taskCrew, null);
  await waitFor(() => host.count("task_execution") > 0, "refresh default account");
  await host.reply("task_execution", reply("b"));
  assert.deepEqual(leadMember(pane(model).store.state.taskCrew)?.model, reply("b").members[0]?.model);
  model.refreshHome();
  await host.reply("home", data("b"));
  assert.equal(host.sentCount("task_execution"), 2);
  assert.equal(host.sentCount("chat_settings"), 0);
});

test("a refresh keeps the folder team and a manual choice wins on return", async () => {
  const host = quiet(setup());
  const data = home({
    new_task_defaults: { project: "/a", who: { kind: "auto" } },
    project_preferences: { "/b": { hidden: false, who: { kind: "team", id: 4 } } },
  });
  host.auto.project_info = () => ({ git: null, setup: null });
  const model = await opened(host, data);
  model.loadCrews();
  await host.reply("crews", crews([4, 7], 1));
  model.selectProject("/b");
  delete host.auto.home;
  model.refreshHome();
  await host.reply("home", data);
  assert.deepEqual(model.whoChoice(), { kind: "team", id: 4 });
  model.setNewChoice({ kind: "team", id: 7 });
  model.selectProject("/a");
  assert.deepEqual(model.whoChoice(), { kind: "auto" });
  model.selectProject("/b");
  assert.deepEqual(model.whoChoice(), { kind: "team", id: 7 });
});

test("a successful folder retry clears only its own error, even when the text matches", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  for (const replaced of [false, true]) {
    model.selectProject("/work");
    await host.fail("project_info", "Unavailable");
    assert.equal(model.store.state.projectError, true);
    model.selectProject("/work", false);
    if (replaced) model.failed(new Error("Unavailable"));
    await host.reply("project_info", { git: null, setup: null });
    assert.equal(model.store.state.projectError, false);
    assert.equal(model.store.state.error, replaced ? "Unavailable" : null);
  }
});

const setupPreview = (token: string) => ({ git: null, setup: { kind: "new", files: 1, bytes: 5, token } });
const initialized = { git: { branches: [], uncommitted: 0 }, setup: null };

test("a changed first commit needs the new preview and another click", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.selectProject("/a");
  await host.reply("project_info", setupPreview("first"));
  model.setUpGit("/a", "first");
  assert.equal(host.request("set_up_git").token, "first");
  await host.fail("set_up_git", "The folder changed");
  await host.reply("project_info", setupPreview("second"));
  assert.match(model.store.state.error!, /folder changed/);
  model.setUpGit("/a", "first");
  assert.equal(host.sentCount("set_up_git"), 1);
  model.setUpGit("/a", "second");
  assert.equal(host.request("set_up_git").token, "second");
});

test("a failed branch read after setup retries only the read", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.selectProject("/a");
  await host.reply("project_info", setupPreview("first"));
  model.setUpGit("/a", "first");
  await host.reply("set_up_git", { created: true });
  assert.equal(model.store.state.projectInfo, null);
  await host.fail("project_info", "Busy");
  assert.match(model.store.state.error!, /Git is ready.*Busy/);
  assert.ok(model.store.state.projectError);
  model.selectProject("/a", false);
  await host.reply("project_info", initialized);
  assert.equal(model.store.state.error, null);
  assert.equal(host.sentCount("set_up_git"), 1);
});

test("a late setup failure cannot replace a different folder’s preview", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.selectProject("/a");
  await host.reply("project_info", setupPreview("first"));
  model.setUpGit("/a", "first");
  model.selectProject("/b");
  await host.reply("project_info", setupPreview("other"));
  await host.fail("set_up_git", "Old failure");
  assert.deepEqual(model.store.state.projectInfo, setupPreview("other"));
  assert.equal(model.store.state.error, null);
});

test("startup checks unread accounts but a manual retry only checks the selected account", async () => {
  const host = quiet(setup());
  const reading = { provider: "openai", account: "A", windows: [] };
  const snapshot = home({
    clients: ["A", "B"].map(account => ({ provider: "openai", executable: "/cli", account })),
    usage: [reading],
  });
  host.auto.home = () => snapshot;
  const model = await opened(host, snapshot);
  assert.equal(host.sentCount("refresh_usage"), 2);
  await host.fail("refresh_usage", "offline");
  await host.fail("refresh_usage", "offline");
  model.refreshUsage([reading], true);
  model.refreshUsage([reading], true);
  assert.equal(host.count("refresh_usage"), 1);
  assert.equal(host.request("refresh_usage").account, "A");
});
