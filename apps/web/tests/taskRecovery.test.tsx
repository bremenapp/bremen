// An old sidebar status cannot change the action sent to the current task.
import { click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { field, home } from "./support/shell";
import { LeadStopRow } from "../src/screens/Composer";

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
