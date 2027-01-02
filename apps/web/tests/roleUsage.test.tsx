import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { ContextMeter } from "../src/screens/ContextMeter";
import { TeamPanel } from "../src/screens/panel/Team";

test("a call without a usage reading has started, even before its first token", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("roles"));
  const task = pane(model);
  task.store.set({
    taskCrew: {
      name: "Team", changed: false, savedAs: null, reference: { id: 1, revision: 1 },
      members: ["Lead", "Coding", "Review"].map(name => ({
        name, id: name, lead: name === "Lead", symbol: "code", model: null, effort: null, scope: null,
      })),
    },
    control: { ...task.store.state.control!, running: true, running_roles: [{ attempt_id: 2, started_ms: 11 }] },
    report: { attempts: [
      { attempt: { id: 1, ended_ms: 10, assignment: { role: "Lead" } }, usage: [] },
      { attempt: { id: 2, parent_attempt: 1, ended_ms: null, assignment: { role: "Coding" } }, usage: [] },
    ] } as unknown as typeof task.store.state.report,
  });
  const screen = await draw(<><TeamPanel view={task} /><ContextMeter task={task} /></>);
  assert.deepEqual(all(screen, ".team-open").map(row => row.getAttribute("aria-label")),
    ["Lead, tokens not reported", "Coding, working, tokens not reported", "Review, not started"]);
  await click(screen.querySelector(".context-button"));
  assert.deepEqual(all(screen, ".context-count").map(text), ["not reported", "not reported", "not started"]);
});
