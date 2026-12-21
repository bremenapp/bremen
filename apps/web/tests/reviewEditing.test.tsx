import { all, click, draw, text, type, update } from "./support/dom";
import { render } from "preact";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { reviews } from "../src/app/review";
import { DiffView } from "../src/ui/DiffView";
import { PlanPanel } from "../src/screens/panel/Plan";

const review = { task: 1, path: "a.ts", basis: { kind: "task", baseline: "base", baseBranch: null } } as const;
const diff = (line: string) => <DiffView patch={`@@ -1,0 +1,2 @@\n+${line}\n+last\n`} review={review} />;

test("a changed patch never substitutes new code for the selected range", async () => {
  reviews.set({ plan: [], comments: [] });
  const screen = await draw(diff("original"));
  await click(screen.querySelector(".diff-number"));
  await type(screen.querySelector("textarea"), "Keep this");
  await update(() => render(diff("replacement"), screen));
  await click(screen.querySelector(".comment-card-add"));
  assert.equal(reviews.state.comments[0]?.lines[0]?.text, "original");
  assert.match(text(screen), /changed/i);
});

test("a plan refresh preserves the to-do as it was when writing began", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const task = pane(model);
  const plan = (label: string) => ({ goal: "g", items: [{ id: "a", text: label, done: false }], decisions: [] });
  task.store.set({ taskPlan: plan("first") });
  const screen = await draw(<PlanPanel view={task} />);
  await click(screen.querySelector(".plan-comment-button"));
  await type(screen.querySelector("textarea"), "Keep this");
  await update(() => task.store.set({ taskPlan: plan("second") }));
  await click(screen.querySelector(".comment-card-add"));
  assert.equal(reviews.state.plan[0]?.item.text, "first");
  assert.match(text(screen), /changed/i);
});

test("a draft follows the file and cancelling an edit restores the saved comment", async () => {
  reviews.set({ plan: [], comments: [] });
  const screen = await draw(diff("original"));
  await click(screen.querySelector(".diff-number"));
  await type(screen.querySelector("textarea"), "Keep this");
  await update(() => render(null, screen));
  await update(() => render(diff("original"), screen));
  assert.equal(screen.querySelector("textarea")?.value, "Keep this");
  await click(screen.querySelector(".comment-card-add"));
  await click(screen.querySelector(".comment-card-action"));
  await type(screen.querySelector("textarea"), "A revision");
  await update(() => render(null, screen));
  await update(() => render(diff("original"), screen));
  assert.equal(screen.querySelector("textarea")?.value, "A revision");
  await click(screen.querySelector(".comment-card-action"));
  assert.equal(text(screen.querySelector(".comment-card-text")), "Keep this");
});

test("a missing file's comment remains reachable from the count, including edits during delivery", async () => {
  const { TaskPanel } = await import("../src/screens/panel/Panel");
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const task = pane(model);
  task.panel.set({ open: true, tab: "changes" });
  const screen = await draw(diff("original"));
  await click(screen.querySelector(".diff-number"));
  await type(screen.querySelector("textarea"), "Save this");
  await update(() => render(<TaskPanel view={task} file={null} select={() => {}} panel terminal={false} browser={false} />, screen));
  assert.ok(screen.querySelector<HTMLButtonElement>(".review-send")?.disabled);
  await click(screen.querySelector(".review-where"));
  assert.match(text(screen.querySelector(".review-list")), /original.*a.ts/);
  await click(screen.querySelector(".comment-card-add"));
  await click(screen.querySelector(".review-send"));
  await click(screen.querySelector(".comment-card-action"));
  await type(screen.querySelector("textarea"), "Follow-up");
  await update(async () => { await host.reply("action", { control: taskView("one").control }); });
  assert.equal(screen.querySelector("textarea")?.value, "Follow-up");
  assert.equal(reviews.state.comments[0]?.text, "");
  await click(screen.querySelector(".comment-card-add"));
  await click(all(screen, ".comment-card-action")[1]);
  assert.equal(reviews.state.comments.length, 0);
});

test("the review limit uses the full UTF-8 message and never sends a partial review", async () => {
  const { TaskPanel } = await import("../src/screens/panel/Panel");
  const { addPlanComment, decisionTarget, reviewMessage, editComment } = await import("../src/app/review");
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const item = decisionTarget("동작 유지");
  const comment = { id: "id", task: 1, item, text: "수정" };
  const limit = new TextEncoder().encode(reviewMessage([], [comment])).length;
  await host.reply("open_task", taskView("one", { message_limit_bytes: limit }));
  const task = pane(model);
  task.panel.set({ open: true, tab: "plan" });
  addPlanComment({ task: 1, item, text: "수정해" });
  const screen = await draw(<TaskPanel view={task} file={null} select={() => {}} panel terminal={false} browser={false} />);
  assert.match(text(screen.querySelector(".review-warning")), /3 bytes/);
  assert.equal(screen.querySelector<HTMLButtonElement>(".review-send")?.disabled, true);
  assert.equal(host.sentCount("action"), 0);
  assert.equal(reviews.state.plan.length, 1);
  await update(() => editComment(reviews.state.plan[0]!.id, "수정"));
  assert.equal(screen.querySelector(".review-warning"), null);
  await click(screen.querySelector(".review-send"));
  assert.equal(host.sentCount("action"), 1);
});

test("extending a draft keeps the text and checks every line when the last line is unchanged", async () => {
  reviews.set({ plan: [], comments: [] });
  const screen = await draw(diff("original"));
  await click(screen.querySelector(".diff-number"));
  await type(screen.querySelector("textarea"), "Review both");
  await update(() => {
    all(screen, ".diff-number")[1]!.dispatchEvent(new MouseEvent("click", { bubbles: true, shiftKey: true }));
  });
  assert.equal(screen.querySelector("textarea")?.value, "Review both");
  assert.equal(all(screen, ".diff-line.chosen").length, 2);
  await update(() => render(diff("replacement"), screen));
  assert.match(text(screen), /Diff changed/);
  assert.equal(screen.querySelector("textarea")?.value, "Review both");
  await click(screen.querySelector(".comment-card-add"));
  assert.deepEqual(reviews.state.comments[0]?.lines.map(line => line.text), ["original", "last"]);
});
