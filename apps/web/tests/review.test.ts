import assert from "node:assert/strict";
import { test } from "node:test";
import { diffLines } from "../src/app/diff";
import { pathMatcher } from "../src/app/paths";
import {
  addPlanComment, decisionTarget, lineRange, loosePlanComments, looseLabel, removeComments, reviewMessage, reviews, samePlanItem, todoTarget,
  type PlanComment, type ReviewComment,
} from "../src/app/review";
import { fileSignature, isViewed, nextUnviewed } from "../src/app/viewed";
import { control, installShell, settle, task, userItem, view, home } from "./support/shell";

const lines = diffLines("@@ -3,3 +3,4 @@\n one\n-two\n+two!\n+three ```x``` \n four\n");
const comment = (extra: Partial<ReviewComment>): ReviewComment => ({
  id: "c", task: 7, path: "src/a.rs", text: "Keep the old name",
  basis: { kind: "task", baseline: "0123456789abcdef", baseBranch: "main" }, lines: lines.slice(2, 5), ...extra,
});

test("a comment names its file, both sides' lines, the rows and what the diff compares", () => {
  assert.equal(lineRange(lines.slice(2, 5)), "new lines 4–5 (old line 4)");
  assert.equal(lineRange(lines.slice(1, 2)), "new line 3 (old line 3)");
  assert.equal(lineRange(lines.slice(2, 3)), "old line 4");
  const text = reviewMessage([
    comment({}),
    comment({ path: "b.md", lines: lines.slice(5, 6), text: "  Why?  ",
      basis: { kind: "call", attempt: 12, role: "Coding", start: "aaaaaaaaaaaaaaaa", end: "bbbbbbbbbbbbbbbb" } }),
  ]);
  assert.equal(text, [
    "Review comments on the task's changes since 0123456789ab (base branch main):",
    "",
    "1. src/a.rs, new lines 4–5 (old line 4)\n````diff\n-two\n+two!\n+three ```x``` \n````\nKeep the old name",
    "",
    "Review comments on Coding's call 12, from aaaaaaaaaaaa to bbbbbbbbbbbb:",
    "",
    "2. b.md, new line 6 (old line 5)\n```diff\n four\n```\nWhy?",
  ].join("\n"));
});

test("a plan comment names the item, its role and state, quotes its text, and numbers on into the diff comments", () => {
  const todo = todoTarget({ id: "p2", text: "Implement the parser\nin two passes", done: false, running: true,
    role: { id: "coding", name: "Coding", symbol: "code" } });
  const decision = decisionTarget({ text: "Use SQLite", source_role: { id: "arch", name: "Architecture", symbol: "layers" } });
  assert.deepEqual([todo.kind, todo.id, todo.role?.name, todo.state], ["todo", "p2", "Coding", "in progress"]);
  assert.deepEqual(decisionTarget("Ship on Friday"), { kind: "decision", id: null, text: "Ship on Friday", role: null, state: null });
  const plan: PlanComment[] = [
    { id: "a", task: 7, item: todo, text: " Split it. " },
    { id: "b", task: 7, item: decision, text: "Why not files?" },
    { id: "c", task: 7, item: todoTarget({ id: "p3", text: "Ship", done: true }), text: "Not yet" },
    { id: "d", task: 7, item: decisionTarget("Ship on Friday"), text: "Monday" },
  ];
  assert.equal(reviewMessage([comment({})], plan), [
    "Comments on the plan:",
    "",
    "1. To-do p2 (Coding, in progress):\n> Implement the parser\n> in two passes\nSplit it.",
    "",
    "2. Decision (from Architecture):\n> Use SQLite\nWhy not files?",
    "",
    "3. To-do p3 (done):\n> Ship\nNot yet",
    "",
    "4. Decision:\n> Ship on Friday\nMonday",
    "",
    "Review comments on the task's changes since 0123456789ab (base branch main):",
    "",
    "5. src/a.rs, new lines 4–5 (old line 4)\n````diff\n-two\n+two!\n+three ```x``` \n````\nKeep the old name",
  ].join("\n"));
  assert.equal(reviewMessage([], plan.slice(0, 1)), "Comments on the plan:\n\n1. To-do p2 (Coding, in progress):\n> Implement the parser\n> in two passes\nSplit it.");
});

test("a plan comment stays with its item while the plan keeps it, and shows loose once the item is gone", () => {
  const todo = todoTarget({ id: "p2", text: "Implement the parser", done: false });
  const decision = decisionTarget("Use SQLite");
  // The Lead saved the plan again: the to-do moved on, the decision was reworded.
  const now = [todoTarget({ id: "p2", text: "Implement the parser", done: true }), decisionTarget("Use files")];
  assert.equal(samePlanItem(todo, now[0]!), true, "a to-do is the same item by its id");
  assert.equal(samePlanItem(decision, now[1]!), false, "a decision has only its text");
  assert.equal(samePlanItem(todo, decisionTarget("Implement the parser")), false);
  reviews.set({ comments: [], plan: [] });
  addPlanComment({ task: 7, item: todo, text: "Split it" });
  addPlanComment({ task: 7, item: decision, text: "Why?" });
  addPlanComment({ task: 8, item: decision, text: "Another task" });
  const mine = reviews.state.plan.filter((c) => c.task === 7);
  assert.deepEqual(loosePlanComments(now, mine).map((c) => c.text), ["Why?"]);
  // Only a plan that was read can say a row is gone; until then the comment just names its row.
  assert.equal(looseLabel(decision, true), "Decision, no longer in the plan");
  assert.equal(looseLabel(decision, false), "Decision");
  removeComments(mine.map((c) => c.id));
  assert.deepEqual(reviews.state.plan.map((c) => c.text), ["Another task"]);
  reviews.set({ comments: [], plan: [] });
});

test("only known workspace files become links, with their line", () => {
  const match = pathMatcher("/w", (path) => ["src/main.rs", "docs/notes.md"].includes(path));
  assert.deepEqual(match.target("src/main.rs:42"), { path: "src/main.rs", line: 42 });
  assert.deepEqual(match.target("/w/src/main.rs:7:3"), { path: "src/main.rs", line: 7 });
  assert.deepEqual(match.target("./docs/notes.md"), { path: "docs/notes.md", line: null });
  assert.equal(match.target("src/other.rs"), null);
  assert.equal(match.target("../src/main.rs"), null);
  assert.deepEqual(match.find("다른폴더/src/main.rs /outside/src/main.rs ../src/main.rs"), []);
  const found = match.find("See src/main.rs:42, and docs/notes.md. Not v1.2 or e.g. /w/docs/notes.md:3");
  assert.deepEqual(found.map((f) => [f.start, f.end, f.target.path, f.target.line]), [
    [4, 18, "src/main.rs", 42], [24, 37, "docs/notes.md", null], [56, 74, "docs/notes.md", 3],
  ]);
});

test("a viewed mark holds until the file's diff changes", () => {
  const file = { path: [], display_path: "a.rs", status: "modified" as const, patch: "@@ -1 +1 @@\n-a\n+b\n", patch_omitted: false };
  const marks = { "a.rs": fileSignature(file) };
  assert.equal(isViewed(marks, file), true);
  assert.equal(isViewed(marks, { ...file, patch: "@@ -1 +1 @@\n-a\n+c\n" }), false);
  const binary = { ...file, versions: "a:b", patch: null, patch_omitted: true, additions: null, deletions: null };
  assert.equal(isViewed({ "a.rs": fileSignature(binary) }, binary), true);
  assert.equal(isViewed({ "a.rs": fileSignature(binary) }, { ...binary, versions: "a:c" }), false);
});

test("marking a file viewed leads to the next file not viewed, going round, and to none when all are", () => {
  const file = (name: string) => ({ path: [], display_path: name, status: "modified" as const, patch: `+${name}\n`, patch_omitted: false });
  const [a, b, c] = [file("a"), file("b"), file("c")];
  const files = [a, b, c];
  const marked = (...seen: typeof files) => Object.fromEntries(seen.map((f) => [f.display_path, fileSignature(f)]));
  assert.equal(nextUnviewed(files, a, marked(a)), b);
  assert.equal(nextUnviewed(files, a, marked(a, b)), c);
  assert.equal(nextUnviewed(files, c, marked(b, c)), a);
  assert.equal(nextUnviewed(files, b, marked(a, b, c)), null);
});

const shell = installShell();
const { AppModel } = await import("../src/app/model");
const pane = (model: InstanceType<typeof AppModel>) => model.focused()!;

test("comments go as an ordinary message, never as a sheet's answer, and answer a reply without choices", async () => {
  let running = false;
  let question: string | null = null;
  let options: Record<string, unknown>[] = [];
  const sent: { op: string; action?: Record<string, unknown> }[] = [];
  shell.commands.bootstrap = () => ({ dataDirectory: "/data" });
  shell.core = (request) => {
    sent.push(request as never);
    const now = () => control({ running, question, question_options: options });
    switch (request.op) {
      case "open": case "home": return { ok: true, data: home({ tasks: [task(7)] }) };
      case "open_task": case "poll": return { ok: true, data: view([userItem("u1", 1, "Hi")], { control: now() }) };
      case "action": return { ok: true, data: { control: now() } };
      case "task_plan": return { ok: true, data: { goal: "", items: [], decisions: [] } };
      default: return { ok: true, data: { entries: [], truncated: false } };
    }
  };
  const model = new AppModel();
  await model.open();
  model.openTask(7);
  await settle();
  for (const state of [false, true]) {
    running = state;
    pane(model).poll();
    await settle();
    await settle();
    let done = 0;
    pane(model).sendReview("1. a.rs, new line 3\nFix", () => done++);
    await settle();
    await settle();
    const message = sent.filter((r) => r.op === "action").pop()!.action!;
    assert.equal(message.action, "message");
    assert.equal(message.text, "1. a.rs, new line 3\nFix");
    assert.equal(message.reply_to, undefined);
    assert.equal(done, 1, `sent while running=${state}`);
    sent.length = 0;
  }
  running = false;
  question = "Which one?";
  options = [{ label: "A", description: "", recommended: false }];
  pane(model).poll();
  await settle();
  await settle();
  assert.equal(pane(model).asksInSheet(), true);
  assert.equal(pane(model).canSendReview(), false);
  pane(model).sendReview("ignored", () => assert.fail("must not send while the Lead asks"));
  await settle();
  assert.equal(sent.filter((r) => r.op === "action").length, 0);

  // A report that ends the Lead's turn without finishing waits for a reply in the composer.
  question = "Two tests still fail. Should I fix them?";
  options = [];
  pane(model).poll();
  await settle();
  await settle();
  assert.equal(pane(model).waitsForUser(), true);
  assert.equal(pane(model).asksInSheet(), false);
  let replied = 0;
  pane(model).sendReview("1. a.rs, new line 3\nFix", () => replied++);
  await settle();
  await settle();
  const reply = sent.filter((r) => r.op === "action").pop()!.action!;
  assert.equal(reply.reply_to, 1, "the comments answer the Lead's reply");
  assert.equal(replied, 1);
});

test("a file with no mark is not viewed without fingerprinting its patch", () => {
  const file = { display_path: "big.ts", status: "modified", additions: 1, deletions: 0, patch_omitted: false,
    get patch(): string { throw new Error("the patch was read"); } } as never;
  assert.equal(isViewed({}, file), false);
});

test("identical quotes share one reference without dropping comments or merging comparison bases", () => {
  const a = comment({});
  const b = comment({ text: "second" });
  const c = comment({ text: "third", basis: { kind: "task", baseline: "0123456789abffff", baseBranch: "main" } });
  const result = reviewMessage([a, b, c]);
  assert.equal(result.match(/\+two!/g)?.length, 2);
  assert.match(result, /2\. Same target as comment 1:\nsecond/);
  assert.match(result, /3\. src\/a.rs.*\n[\s\S]*third/);
});
