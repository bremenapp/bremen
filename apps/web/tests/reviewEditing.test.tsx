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
  localStorage.clear();
  const { TaskPanel } = await import("../src/screens/panel/Panel");
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const task = pane(model);
  task.panel.set({ open: true, tab: "changes" });
  const screen = await draw(diff("original"));
  await click(screen.querySelector(".diff-number"));
  assert.deepEqual(model.store.state.drafted, []);
  await type(screen.querySelector("textarea"), "Save this");
  assert.deepEqual(model.store.state.drafted, [1]);
  const { DraftButton } = await import("../src/screens/TaskScreen");
  await update(() => render(<><DraftButton task={task} /><TaskPanel view={task} file={null} select={() => {}} panel terminal={false} browser={false} /></>, screen));
  assert.ok(screen.querySelector<HTMLButtonElement>(".review-send")?.disabled);
  await click(screen.querySelector("[aria-label='Open draft · Review comments']"));
  assert.match(text(screen.querySelector(".review-list")), /original.*a.ts/);
  const editor = screen.querySelector("textarea")!;
  await type(editor, "");
  assert.equal(screen.querySelector("textarea"), editor);
  assert.equal(screen.querySelector<HTMLButtonElement>(".review-send")?.disabled, true);
  await type(editor, "Save this");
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
  assert.deepEqual(model.store.state.drafted, []);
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
  const { ModalHost } = await import("../src/ui/Modal");
  await update(() => render(<><TaskPanel view={task} file={null} select={() => {}} panel terminal={false} browser={false} /><ModalHost /></>, screen));
  await click(screen.querySelector(".review-discard"));
  assert.match(text(screen), /Discard 1 comment/);
  await click(screen.querySelector(".dialog-button.secondary"));
  assert.equal(reviews.state.plan.length, 1);
  await click(screen.querySelector(".review-discard"));
  await click(screen.querySelector(".dialog-button.destructive"));
  assert.equal(reviews.state.plan.length, 0);
  await update(() => addPlanComment({ task: 1, item, text: "수정해" }));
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

test("an earlier rewind reason can join a newer draft without sending or replacing it", async () => {
  const { Result } = await import("../src/screens/thread/Result");
  localStorage.clear();
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one", { running: true }));
  const task = pane(model);
  model.drafts.writeRewind(1, { checkpoint: 10, text: "Wrong approach" });
  assert.deepEqual(model.store.state.drafted, [1]);
  task.setDraft("Keep this");
  const screen = await draw(<Result task={task} openFile={() => {}} />);
  assert.equal(screen.querySelector("textarea")?.value, "Wrong approach");
  await click(all(screen, ".rewind-recovery button").find(b => text(b) === "Append to draft"));
  assert.equal(task.store.state.draft, "Keep this\n\nWrong approach");
  assert.equal(model.drafts.rewind(1), null);
  assert.equal(screen.querySelector(".rewind-recovery"), null);
  assert.equal(host.sentCount("action"), 0);
});

test("Escape belongs to the input method until composition ends", async () => {
  reviews.set({ plan: [], comments: [] });
  const screen = await draw(diff("first"));
  await click(screen.querySelector(".diff-number"));
  const field = screen.querySelector("textarea")!;
  await type(field, "수정");
  const escape = (isComposing = false) => field.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", isComposing, bubbles: true }));
  await update(() => {
    escape(true);
    field.dispatchEvent(new window.Event("compositionstart"));
    escape();
    field.dispatchEvent(new window.Event("compositionend"));
  });
  assert.equal(reviews.state.comments[0]?.draft, "수정");
  await update(() => { escape(); });
  assert.equal(reviews.state.comments.length, 0);
});

test("Shift extends the focused comment after reopening a diff or returning to an earlier draft", async () => {
  reviews.set({ plan: [], comments: [] });
  const patch = <DiffView patch={"@@ -1,0 +1,4 @@\n+one\n+two\n+three\n+four\n"} review={review} />;
  const screen = await draw(patch);
  const extend = (index: number) => update(() => {
    all(screen, ".diff-number")[index]!.dispatchEvent(new MouseEvent("click", { bubbles: true, shiftKey: true }));
  });
  await click(screen.querySelector(".diff-number"));
  await type(screen.querySelector("textarea"), "First");
  await update(() => render(null, screen));
  await update(() => render(patch, screen));
  await extend(1);
  assert.equal(all(screen, "textarea").length, 1);
  await click(all(screen, ".diff-number")[3]);
  await type(all(screen, "textarea")[1], "Second");
  await update(() => { screen.querySelector("textarea")!.focus(); });
  await extend(2);
  assert.deepEqual(reviews.state.comments.map(c => [c.draft, c.lines.map(line => line.text)]), [
    ["First", ["one", "two", "three"]], ["Second", ["four"]],
  ]);
});

test("a line link prefers its replacement and can still reach a deletion", async t => {
  const targets: string[] = [];
  t.mock.method(HTMLElement.prototype, "scrollIntoView", function (this: HTMLElement) {
    if (this.classList.contains("diff-line")) targets.push(this.querySelector(".diff-text")!.textContent!);
  });
  const patch = "@@ -1,2 +1,1 @@\n-old\n-deleted\n+new\n";
  const screen = await draw(<DiffView patch={patch} line={1} />);
  await update(() => render(<DiffView patch={patch} line={2} />, screen));
  assert.deepEqual(targets, ["new", "deleted"]);
});

test("empty diff and Plan editors are reused, never counted or sent", async () => {
  localStorage.clear();
  const { TaskPanel } = await import("../src/screens/panel/Panel");
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const task = pane(model);
  const screen = await draw(diff("original"));
  await click(screen.querySelector(".diff-number"));
  await type(screen.querySelector("textarea"), "Keep this");
  await click(screen.querySelector(".comment-card-add"));
  await click(all(screen, ".diff-number")[1]);
  await type(screen.querySelector("textarea"), "   ");
  await click(all(screen, ".diff-number")[1]);
  assert.equal(all(screen, "textarea").length, 1);
  assert.equal(document.activeElement, screen.querySelector("textarea"));
  task.store.set({ taskPlan: { goal: "g", items: [{ id: "a", text: "Build", done: false }], decisions: [] } });
  task.panel.set({ open: true, tab: "plan" });
  await update(() => render(<TaskPanel view={task} file={null} select={() => {}} panel terminal={false} browser={false} />, screen));
  await click(screen.querySelector(".plan-comment-button"));
  await click(screen.querySelector(".plan-comment-button"));
  assert.equal(all(screen, "textarea").length, 1);
  assert.equal(document.activeElement, screen.querySelector("textarea"));
  assert.match(text(screen.querySelector(".review-where")), /^1 comment · 1 on a.ts$/);
  const saved = JSON.parse(localStorage.getItem('task:"/data":reviews:1')!);
  assert.equal(saved.comments.length, 1);
  assert.equal(saved.plan.length, 0);
  const send = screen.querySelector<HTMLButtonElement>(".review-send")!;
  assert.equal(send.disabled, false);
  await click(send);
  const sent = host.request("action").action as { text: string };
  assert.match(sent.text, /Keep this/);
  assert.doesNotMatch(sent.text, /last|Build/);
  await update(async () => { await host.reply("action", { control: taskView("one").control }); });
  assert.equal(screen.querySelector(".review-bar"), null);
  assert.deepEqual(model.store.state.drafted, []);
});
