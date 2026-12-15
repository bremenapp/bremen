// An old sidebar status cannot change the action sent to the current task.
import { click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { field, home } from "./support/shell";
import { Composer, LeadStopRow } from "../src/screens/Composer";

async function row(control: Record<string, unknown>) {
  const host = quiet(setup());
  const model = await opened(host, home());
  model.openTask(1);
  await host.reply("open_task", taskView("s1", control));
  const screen = await draw(<LeadStopRow task={pane(model)} />);
  return { host, screen };
}

for (const [title, line, control] of [
  ["Run", "Ready to run", { can_run: true }],
  ["Run", "Queued messages are waiting", { can_run: true, pending_messages: 1 }],
  ["Resume", "Stopped", { can_resume: true, can_run: true, pending_messages: 1 }],
] as const) {
  test(`${line} offers ${title} and sends the corresponding action`, async () => {
    const { host, screen } = await row(control);
    assert.ok(text(screen).includes(line));
    await click(screen.querySelector(`button[aria-label="${title}"]`)!);
    assert.equal(field(host.request("action"), "action", "action"), title.toLowerCase());
  });
}

test("a direct retry runs the saved turn instead of submitting the message again", async () => {
  const { host, screen } = await row({ retry_direct: 42, can_run: true, question: "What next?" });
  await click(screen.querySelector('button[aria-label="Try again"]')!);
  assert.equal(field(host.request("action"), "action", "action"), "run");
});

test("a Lead question without a failed direct turn still waits", async () => {
  const { screen } = await row({ question: "What next?", can_run: true });
  assert.equal(screen.querySelector("button"), null);
});

test("recovery shows progress and keeps drafts until the previous run stops", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("s1", { running: true, recovering: true }));
  const task = pane(model);
  task.setDraft("Follow up");
  const screen = await draw(<Composer task={task} openCall={() => {}} back={() => {}} />);
  assert.match(text(screen), /Checking whether the last run stopped/);
  assert.equal(task.canSendReview(), false);
  task.sendMessage();
  assert.equal(host.count("action"), 0);
  assert.equal(task.store.state.draft, "Follow up");
});
