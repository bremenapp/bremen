// New task never starts a checkout before showing what the retry will preserve.
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { every, opened, quiet, Scope, setup } from "./support/app";
import { home, waitFor } from "./support/shell";
import { NewTaskScreen } from "../src/screens/NewTask";

async function form() {
  const host = quiet(setup());
  const model = await opened(host, home({ clients: [{ provider: "claude", executable: "claude", account: "account" }] }));
  model.setNewRequest("Fix it");
  const screen = await draw(<NewTaskScreen model={model} />);
  const submit = () => click(screen.querySelector(".send"));
  const retry = () => screen.querySelector('[aria-label="Try again"]');
  const button = (label: string) => all(screen, "button").find(b => text(b) === label);
  return { host, model, screen, submit, retry, button };
}

const failed = { operation_id: "c", state: "failed", error: "Checkout stopped", retained_task_id: 9 };
const offer = { token: "initial", preserved_path: "/data/old", checkout_commit: "abc1234" };

test("reading checkout details never submits a retry", async () => {
  const { host, screen, submit, retry, button } = await form();
  await submit();
  await host.reply("new_task", failed);
  await waitFor(() => host.count("workspace_retry_info") === 1);
  assert.equal(retry(), null);
  await host.fail("workspace_retry_info", "Unavailable");
  assert.equal(retry(), null);
  await click(button("Reload details"));
  await host.reply("workspace_retry_info", { retry: offer });
  await waitFor(() => !!retry());
  assert.match(text(screen), /Keeps old.*abc1234/);
  assert.equal(host.sentCount("retry_workspace"), 0);
  await click(retry());
  assert.equal(host.request("retry_workspace").token, "initial");
  assert.equal(host.sentCount("new_task"), 1);
});

test("a refused checkout discards its token and waits for approval of the new details", async () => {
  const { host, screen, submit, retry, model } = await form();
  await submit();
  await host.reply("new_task", failed);
  await waitFor(() => host.count("workspace_retry_info") === 1);
  await host.reply("workspace_retry_info", { retry: offer });
  await click(retry());
  await host.fail("retry_workspace", "The worktree retry changed. Review it again.");
  assert.equal(retry(), null);
  assert.equal(host.sentCount("workspace_retry_info"), 2);
  await host.reply("workspace_retry_info", { retry: { ...offer, token: "fresh", checkout_commit: "def4567" } });
  assert.match(text(screen), /def4567/);
  model.retryWorkspace(9, offer.token);
  assert.equal(host.sentCount("retry_workspace"), 1);
  await click(retry());
  assert.equal(host.request("retry_workspace").token, "fresh");
});

for (const shortcut of [false, true]) test(`edit a failed request via ${shortcut ? "New task" : "Edit draft"} without sending`, async () => {
  const { host, model, screen, submit, button } = await form();
  model.setBase("refs/heads/topic");
  await submit();
  await host.reply("new_task", { ...failed, retained_task_id: null });
  if (shortcut) await update(() => model.startNewTask());
  else await click(button("Edit draft"));
  assert.equal(screen.querySelector("textarea")?.value, "Fix it");
  assert.equal(model.store.state.base, "refs/heads/topic");
  assert.equal(host.sentCount("new_task"), 1);
});

test("open the saved task without copying its request or submitting another task", async () => {
  const { host, model, submit, button } = await form();
  await submit();
  await host.reply("new_task", failed);
  await waitFor(() => host.count("workspace_retry_info") === 1);
  await host.reply("workspace_retry_info", { retry: null });
  assert.equal(button("Edit draft"), undefined);
  model.createTask(() => {});
  assert.equal(host.sentCount("new_task"), 1);
  await click(button("Open saved task"));
  assert.equal(host.request("open_task").task_id, 9);
  assert.equal(model.store.state.newRequest, "");
  assert.equal(host.sentCount("new_task"), 1);
  assert.equal(host.sentCount("retry_workspace"), 0);
});

test("the new request uses the host byte limit, including multi-byte characters", async () => {
  const { host, screen, model, submit } = await form();
  const limit = model.store.state.home!.message_limit_bytes;
  const full = "a".repeat(limit - 3) + "한";
  await update(() => model.setNewRequest(full + "글"));
  assert.match(text(screen), /3 bytes over the limit/);
  assert.ok(screen.querySelector<HTMLButtonElement>(".send")?.disabled);
  model.createTask(() => {});
  assert.equal(host.sentCount("new_task"), 0);
  await update(() => model.setNewRequest(full));
  await submit();
  assert.equal(host.request("new_task").request, full);
});

test("Stop waits for cancellation and returns focus to the preserved draft", async () => {
  const { host, model, screen, submit } = await form();
  const stop = () => screen.querySelector<HTMLButtonElement>('[aria-label="Stop"]')!;
  await submit();
  await host.reply("new_task", { operation_id: "c", state: "creating" });
  await click(stop());
  assert.ok(stop().disabled);
  await host.reply("cancel_task_creation", { operation_id: "c", state: "stopping" });
  assert.ok(stop().disabled);
  model.cancelCreation("c");
  assert.equal(host.sentCount("cancel_task_creation"), 1);
  model.changed(every(Scope.task));
  await host.reply("poll_task_creation", { operation_id: "c", state: "cancelled" });
  const field = screen.querySelector("textarea")!;
  assert.equal(field.value, "Fix it");
  assert.equal(document.activeElement, field);
});

test("open the saved task keeps input added after submission", async () => {
  const { host, model, submit, button } = await form();
  await submit();
  model.setNewRequest("Next request");
  await host.reply("new_task", failed);
  await click(button("Open saved task"));
  assert.equal(model.store.state.newRequest, "Next request");
  assert.equal(host.request("open_task").task_id, 9);
  assert.equal(host.sentCount("new_task"), 1);
});

test("an explicit retry before a task exists sends the preserved request once", async () => {
  const { host, submit, retry } = await form();
  await submit();
  await host.reply("new_task", { ...failed, retained_task_id: null });
  await click(retry());
  assert.equal(host.sentCount("new_task"), 2);
  assert.equal(host.request("new_task").request, "Fix it");
});

test("stopping a retry returns to the saved task and reads its current checkout details", async () => {
  const { host, model, screen, submit, retry, button } = await form();
  await submit();
  await host.reply("new_task", failed);
  await waitFor(() => host.count("workspace_retry_info") === 1);
  await host.reply("workspace_retry_info", { retry: offer });
  await click(retry());
  await host.reply("retry_workspace", { operation_id: "r", state: "creating" });
  await click(screen.querySelector('[aria-label="Stop"]'));
  await host.reply("cancel_task_creation", { operation_id: "r", state: "cancelled", retained_task_id: 9 });
  await waitFor(() => host.count("workspace_retry_info") === 1);
  assert.match(text(screen), /Your task is saved/);
  assert.ok(button("Open saved task"));
  assert.equal(retry(), null);
  await host.reply("workspace_retry_info", { retry: { ...offer, token: "next" } });
  await waitFor(() => !!retry());
  assert.equal(model.store.state.newRequest, "");
  assert.equal(host.sentCount("new_task"), 1);
  assert.equal(host.sentCount("retry_workspace"), 1);
});
