// Merge into main (E28): a finished task in a repository without a remote
// asks, in place of the message box, to bring its branch into the starting
// branch. A merge says on the result card where the branch went and that it
// was rebased; a stop says why, with Ask Lead for the branch and Keep the
// branch to stop asking.
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, setup, changes } from "./support/app";
import { control, execution, field, home, storage, task, view, waitFor } from "./support/shell";
import { Result } from "../src/screens/thread/Result";
import { MergeCard, useMergeAsks } from "../src/screens/MergeCard";
import type { TaskView } from "../src/app/taskView";

// The task's bottom as TaskScreen draws it: the merge card in place of the
// message box while it asks.
function Bottom({ task }: { task: TaskView }) {
  return useMergeAsks(task) ? <MergeCard task={task} /> : <textarea class="message-box" />;
}

const done = { kind: "done", reason: "completed", label: null, detail: null, resets_ms: null };
const quick = { id: "role-1", name: "Quick", symbol: "cursor" };
const plan = (extra: Record<string, unknown> = {}) => ({
  branch: "bremen/1", base: "main", remote: null, head: "abc123", base_head: "def456", commits: 1,
  uncommitted: ["notes.txt"], moved_on: false, pushed: false, kept: false, ...extra,
});

async function screen(row: Record<string, unknown>, merging: Record<string, unknown> | null | (() => Record<string, unknown>)) {
  const host = setup();
  let shown = view();
  const syncs: unknown[] = [];
  host.auto.git_status = request => {
    syncs.push(request.sync);
    return typeof merging === "function" ? merging() : merging;
  };
  Object.assign(host.auto, {
    home: () => home({ tasks: [task(1, { status: done, title: "Add a greeting", ...row })] }),
    storage: () => storage(), task_execution: () => execution(), diff: () => changes("README.md"),
    poll: () => shown,
  });
  const model = await opened(host, home({ tasks: [task(1, { status: done, title: "Add a greeting", ...row })] }));
  model.openTask(1);
  await host.reply("open_task", shown);
  await waitFor(() => pane(model).store.state.merge !== null || !!pane(model).store.state.gitError || merging === null, "merge plan");
  await waitFor(() => (pane(model).store.state.changes?.files.length ?? 0) > 0, "changes");
  const card = await draw(<><Result task={pane(model)} openFile={() => {}} /><Bottom task={pane(model)} /></>);
  return { host, model, card, syncs, merged: (extra: Record<string, unknown>) => { shown = view([], extra); } };
}

test("a task without a remote asks to merge into main instead of the message box, then shows the merge", async () => {
  const { host, model, card, merged } = await screen({}, plan({ moved_on: true }));
  assert.match(text(card.querySelector(".result-branch")), /bremen\/1\s*local branch · no remote/);
  const ask = card.querySelector(".decision-card");
  assert.match(text(ask), /Bring it into main\?\s*no remote, so no PR/);
  assert.match(text(ask), /Bremen first rebases the branch onto main, which moved on\./);
  assert.match(text(ask), /1 file not committed · Bremen commits them as “Add a greeting”/);
  assert.equal(card.querySelector(".message-box"), null);

  await click([...all(card, "button")].find((b) => text(b) === "Merge into main"));
  const sent = host.request("merge_into_main");
  assert.deepEqual([field(sent, "plan", "head"), field(sent, "title")], ["abc123", "Add a greeting"]);
  merged({
    workspace: { mode: "git_worktree", project: "/projects/demo", path: "/projects/demo/.wt", branch: "bremen/1", retired: true },
    control: control({ local_merge: { base: "main", commit: "fff000", rebased: true, merged_ms: 1, continued: false } }),
  });
  await host.reply("merge_into_main", { stop: null, files: [], text: null });
  await update(() => pane(model).poll());
  await waitFor(() => /merged into main/.test(text(card.querySelector(".result-branch"))), "merged head");
  assert.match(text(card.querySelector(".result-rebased")), /Rebased onto main\s*tests ran before the rebase/);
  assert.match(text(card.querySelector(".result-foot")), /Merged into main · (just now|\d+[mhd] ago)\s*Archive/);
  assert.equal(card.querySelector(".decision-card"), null);
});

test("a conflicting rebase names the files and asks the Lead to resolve them", async () => {
  const { host, card } = await screen({}, plan({ moved_on: true }));
  await click([...all(card, "button")].find((b) => text(b) === "Merge into main"));
  await host.reply("merge_into_main", { stop: "conflict", files: ["src/a.ts", "README.md"], text: null });
  await waitFor(() => /Rebasing onto main conflicts/.test(text(card.querySelector(".decision-card"))), "conflict");
  assert.match(text(card.querySelector(".decision-card")), /src\/a\.ts, README\.md/);
  await click([...all(card, "button")].find((b) => text(b) === "Ask Lead to resolve"));
  const asked = field(host.request("action"), "action") as Record<string, unknown>;
  assert.equal(asked.action, "message");
  assert.match(String(asked.text), /conflicts in src\/a\.ts, README\.md[\s\S]*merge it into main again/);
});

test("a pushed branch behind main is not rebased; the card asks the role working alone", async () => {
  const { card } = await screen({ alone: quick }, plan({ moved_on: true, pushed: true }));
  assert.match(text(card.querySelector(".decision-card")), /main moved on[\s\S]*bremen\/1 is on a remote, so Bremen won't rebase it/);
  assert.ok([...all(card, "button")].some((b) => text(b) === "Ask Quick"));
  assert.ok(![...all(card, "button")].some((b) => text(b) === "Merge into main"));
  // Without a remote a one-role task merges instead of opening a PR.
  assert.equal(card.querySelector(".result-open-pr"), null);
});

test("Keep the branch stops asking and brings back the message box", async () => {
  const { host, card } = await screen({}, plan());
  await click([...all(card, "button")].find((b) => text(b) === "Keep the branch"));
  assert.equal(field(host.request("keep_branch"), "head"), "abc123");
  await host.reply("keep_branch", null);
  await waitFor(() => card.querySelector(".decision-card") === null, "kept");
  assert.ok(card.querySelector(".message-box"));
});

test("a task with a remote is not asked to merge", async () => {
  const { card } = await screen({}, plan({ remote: "origin" }));
  assert.equal(card.querySelector(".decision-card"), null);
  assert.equal(card.querySelector(".result-branch"), null);
});

test("a merge refused because main moved reads the plan again, so the card says what Merge now does", async () => {
  let current = plan();
  const { host, card } = await screen({}, () => current);
  assert.doesNotMatch(text(card.querySelector(".decision-card")), /rebases/);
  current = plan({ moved_on: true, base_head: "777aaa" });
  await click([...all(card, "button")].find((b) => text(b) === "Merge into main"));
  await host.fail("merge_into_main", "The branches changed since you chose Merge into main. Choose it again.");
  await waitFor(() => /first rebases the branch onto main/.test(text(card.querySelector(".decision-card"))), "new plan");
  await click([...all(card, "button")].find((b) => text(b) === "Merge into main"));
  assert.equal(field(host.request("merge_into_main"), "plan", "base_head"), "777aaa");
});

test("a failed Git read drops the action until sync succeeds", async () => {
  let calls = 0;
  const { card, model, syncs } = await screen({}, () => {
    if (++calls === 1) return { sync_error: "Import refused" };
    return plan();
  });
  assert.equal(card.querySelector(".decision-card"), null);
  await click([...all(card, "button")].find(b => text(b) === "Retry Git sync"));
  await waitFor(() => pane(model).store.state.merge !== null);
  assert.equal(pane(model).store.state.gitError, null);
  assert.deepEqual(syncs, [true, true]);
});

test("a branch read failure does not report a failed import", async () => {
  let first = true;
  const { card, syncs, model } = await screen({}, () => {
    if (first) { first = false; throw new Error("Missing base"); }
    return plan();
  });
  assert.match(text(card), /Retry merge check/);
  assert.doesNotMatch(text(card), /Retry Git sync/);
  await click([...all(card, "button")].find(b => text(b) === "Retry merge check"));
  await waitFor(() => pane(model).store.state.merge !== null);
  assert.deepEqual(syncs, [true, false]);
});
