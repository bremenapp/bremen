import { click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { waitFor } from "./support/shell";
import { TerminalView } from "../src/screens/panel/Terminal";

test("a terminal that fails to initialize can load again without restarting a shell", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  let attempts = 0;
  Object.defineProperty(document, "fonts", { configurable: true, value: {
    load() { throw new Error(`Unavailable ${++attempts}`); },
  } });
  const screen = await draw(<TerminalView view={pane(model)} below={false} />);
  await waitFor(() => text(screen).includes("Unavailable 1"));
  assert.equal(text(screen.querySelector(".terminal-action")), "Try again");
  await click(screen.querySelector(".terminal-action"));
  await waitFor(() => text(screen).includes("Unavailable 2"));
  assert.equal(host.sentCount("terminal_open"), 0);
  assert.equal(host.sentCount("terminal_restart"), 0);
});
