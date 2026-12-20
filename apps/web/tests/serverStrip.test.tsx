// The server strip watches a visible terminal, even on an idle task.
import { draw, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { toggleTerminal } from "../src/app/pane";
import { ServerStrip } from "../src/screens/Composer";

test("idle panes stop the server timer and unchanged replies keep the list", async (t) => {
  const host = quiet(setup());
  const app = await opened(host);
  app.openTask(1);
  await host.reply("open_task", taskView("one"));
  const task = pane(app);
  const initial = task.store.state.servers;
  t.mock.timers.enable({ apis: ["setInterval"] });
  const timers = t.mock.method(globalThis, "setInterval");
  const screen = await draw(<ServerStrip task={task} />);
  assert.equal(timers.mock.callCount(), 0);
  assert.equal(host.sentCount("task_servers"), 1);
  await host.reply("task_servers", { servers: [] });
  await update(() => toggleTerminal(task.panel));
  // A slow inspection must not queue another request at every tick.
  t.mock.timers.tick(30_000);
  assert.equal(host.sentCount("task_servers"), 2);
  await host.reply("task_servers", { servers: [] });
  assert.equal(task.store.state.servers, initial);
  t.mock.timers.tick(5000);
  assert.equal(host.sentCount("task_servers"), 3);
  // Hiding during a slow poll still gets a final read.
  await update(() => toggleTerminal(task.panel));
  await host.reply("task_servers", { servers: [] });
  assert.equal(host.sentCount("task_servers"), 4);
  await host.reply("task_servers", { servers: [] });
  t.mock.timers.tick(30_000);
  assert.equal(host.sentCount("task_servers"), 4);
  await update(() => toggleTerminal(task.panel));
  await host.reply("task_servers", { servers: [] });
  await update(() => toggleTerminal(task.panel));
  await update(async () => {
    await host.reply("task_servers", { servers: [{
      owner: "terminal", endpoints: [{ address: "localhost", port: 3000 }],
      reference: { terminal_id: "one", process: { pid: 4, started_seconds: 1, started_microseconds: 2 } },
    }] });
  });
  assert.match(screen.textContent ?? "", /Terminal.*3000/);
});
