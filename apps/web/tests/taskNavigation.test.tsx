// Keyboard navigation through the sidebar, including tasks outside its loaded pages.
import "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, quiet, setup } from "./support/app";
import { home, task } from "./support/shell";
import { nextTaskNeedingYou } from "../src/screens/Sidebar";

test("Needs you follows folder order, then unloaded tasks, then wraps", async () => {
  const status = { kind: "response_needed", reason: null, label: null, detail: null, resets_ms: null };
  const data = home({
    tasks: [task(4), task(3, { project: "/other" }), task(2)],
    notification_tasks: [4, 3, 2, 1].map((id) => ({ id, request: "", title: null, status, limit: null })),
  });
  const host = quiet(setup());
  host.auto.home = () => data;
  const model = await opened(host, data);
  const visits: number[] = [];
  model.currentTaskId = () => visits.at(-1) ?? null;
  model.openTask = (id) => { visits.push(id); };
  for (let i = 0; i < 5; i++) nextTaskNeedingYou(model);
  assert.deepEqual(visits, [4, 2, 3, 1, 4]);
});
