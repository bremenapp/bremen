// The Plan tab's version (E65): Saved by Lead · v2 · 11:32 at the goal's
// right, and the Lead's notes on what v2 changed under the to-dos.
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { view, waitFor } from "./support/shell";
import { addComment, addPlanComment, editComment, reviews } from "../src/app/review";
import { TaskPanel } from "../src/screens/panel/Panel";
import { PlanPanel } from "../src/screens/panel/Plan";

const at = new Date(2026, 11, 7, 11, 32).getTime();
const items = [
  { id: "a", text: "Check the core", done: true },
  { id: "b", text: "Show the steps", done: false },
];

async function panel(plan: Record<string, unknown>) {
  const host = quiet(setup());
  Object.assign(host.auto, { task_plan: () => ({ goal: "Show worktree steps", items, decisions: [], ...plan }) });
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view());
  const screen = await draw(<PlanPanel view={pane(model)} />);
  await waitFor(() => pane(model).store.state.taskPlan !== null, "plan");
  await update(() => {});
  return screen;
}

test("a second version says who saved it and when, and lists what changed", async () => {
  const screen = await panel({
    version: 2, saved_ms: at,
    changes: [{ kind: "added", text: "Failures apart as step 3" }, { kind: "changed", text: "Review once at the end" }],
  });
  assert.match(text(screen.querySelector(".plan-saved")), /^Saved by Lead · v2 · /);
  assert.equal(text(screen.querySelector(".plan-changes .panel-label")), "Changed since v1");
  assert.deepEqual(all(screen, ".plan-change").map(text), ["+Failures apart as step 3", "~Review once at the end"]);
});

test("a first version has no notes, and a plan saved before versions shows neither line", async () => {
  const first = await panel({ version: 1, saved_ms: at, changes: [] });
  assert.match(text(first.querySelector(".plan-saved")), /v1/);
  assert.equal(first.querySelector(".plan-changes"), null);
  const legacy = await panel({});
  assert.equal(legacy.querySelector(".plan-saved"), null);
});

test("Plan reads only while visible, retries a failed read and discards a stale answer", async () => {
  const host = quiet(setup());
  delete host.auto.task_plan;
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view());
  const task = pane(model);
  assert.equal(host.sentCount("task_plan"), 0);
  const stop = task.watchPlan();
  await waitFor(() => host.count("task_plan") === 1, "first read");
  stop();
  const close = task.watchPlan();
  await host.reply("task_plan", { goal: "obsolete", items, decisions: [] });
  assert.equal(task.store.state.taskPlan, null);
  await waitFor(() => host.count("task_plan") === 1, "second read");
  await host.fail("task_plan", "Temporary read failure");
  await waitFor(() => host.count("task_plan") === 1, "retry");
  await host.reply("task_plan", { goal: "latest", items, decisions: [] });
  assert.equal(pane(model).store.state.taskPlan?.goal, "latest");
  close();
});

test("a review acknowledgement clears only comments that still match the sent text", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const task = pane(model);
  task.panel.set({ open: true, tab: "plan" });
  const item = { kind: "decision", text: "Go", role: null, id: null, state: null } as const;
  addPlanComment({ task: 1, text: "sent", item });
  addPlanComment({ task: 1, text: "first", item });
  addComment({ task: 1, path: "a", basis: { kind: "task", baseline: null, baseBranch: null },
    lines: [{ kind: "added", old: null, new: 1, text: "line", id: 1 }], text: "original" });
  const screen = await draw(<TaskPanel view={task} file={null} select={() => {}} panel terminal={false} browser={false} />);
  await click(screen.querySelector(".review-send"));
  await update(() => {
    editComment(reviews.state.plan[1]!.id, "edited");
    editComment(reviews.state.comments[0]!.id, "revised");
    addPlanComment({ task: 1, text: "later", item });
  });
  await host.reply("action", { control: taskView("one").control });
  assert.deepEqual(reviews.state.plan.map(c => c.text), ["edited", "later"]);
  assert.deepEqual(reviews.state.comments.map(c => c.text), ["revised"]);
});
