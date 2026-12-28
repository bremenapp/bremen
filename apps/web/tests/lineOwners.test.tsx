// The task's diff names who wrote it (E28, E29): a hunk whose added lines one
// role wrote shows that role, a hunk mixing roles or others' lines shows none,
// and the comment box on a role's line says the role wrote it.
import { all, click, draw, text, update } from "./support/dom";
import { pageClock } from "./support/shell";
import assert from "node:assert/strict";
import { test } from "node:test";
import { DiffView, type LineRole } from "../src/ui/DiffView";

const patch = [
  "diff --git a/a.ts b/a.ts",
  "--- a/a.ts",
  "+++ b/a.ts",
  "@@ -1,2 +1,3 @@ first",
  " one",
  "+two",
  " three",
  "@@ -10,2 +11,4 @@ second",
  " ten",
  "+eleven",
  "+twelve",
  " thirteen",
  "",
].join("\n");
const coding: LineRole = { name: "Coding", symbol: "code" };
const review: LineRole = { name: "Review", symbol: "shield_check" };

test("a hunk one role wrote names it; a hunk with other writers names no one", async () => {
  const view = await draw(<DiffView patch={patch} owners={new Map([[2, coding], [12, coding], [13, review]])} />);
  assert.deepEqual(all(view, ".diff-hunk").map((h) => text(h.querySelector(".diff-hunk-by"))), ["Coding", ""]);
});

test("the comment box on a role's line says the role wrote it", async () => {
  const basis = { kind: "task", baseline: "base", baseBranch: null } as const;
  const view = await draw(<DiffView patch={patch} owners={new Map([[2, coding]])} review={{ task: 1, path: "a.ts", basis }} />);
  await click(all(view, "button").find((b) => b.getAttribute("aria-label") === "Comment on line 2"));
  assert.match(text(view), /Coding wrote this line/);
});

// While the task works, Changes refreshes every second; the writers of an open
// file are read when it opens and again only once its patch settles. An idle
// task reads a new patch at once.
async function probe(running: boolean, autoReply = true) {
  const { hidden, opened, pane, quiet, setup, shown, taskView } = await import("./support/app");
  const { waitFor } = await import("./support/shell");
  const { useLineOwners } = await import("../src/screens/panel/Changes");
  const { useState } = await import("preact/hooks");
  const host = quiet(setup());
  if (autoReply) host.auto.line_owners = () => [];
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one", { running }));
  await waitFor(() => pane(model).store.state.control !== null, "control");
  const file = (patch: string) => ({ path: [97], display_path: "a.ts", status: "modified", additions: 1, deletions: 0, patch, patch_omitted: false });
  let setPatch: (patch: string) => void = () => {};
  function Probe() {
    const [patch, set] = useState("one");
    setPatch = set;
    useLineOwners(pane(model), file(patch) as never);
    return null;
  }
  await draw(<Probe />);
  const reconnect = async () => {
    await update(() => hidden(model));
    await update(() => shown(model));
    await update(async () => { await host.reply("open_task", taskView("two", { running })); });
  };
  return { host, reconnect, change: (patch: string) => update(() => setPatch(patch)) };
}

test("a working task reads an open file's writers again only once its patch settles", async t => {
  const advance = pageClock(t);
  const { host, change } = await probe(true);
  assert.equal(host.sentCount("line_owners"), 1);
  await change("two");
  await advance(1000);
  await change("three");
  await advance(4999);
  assert.equal(host.sentCount("line_owners"), 1);
  await advance(1);
  assert.equal(host.sentCount("line_owners"), 2);
});

test("an idle task reads a new patch's writers at once", async () => {
  const { host, change } = await probe(false);
  await change("two");
  assert.equal(host.sentCount("line_owners"), 2);
});

test("an unchanged patch reads its writers again after a failed read and reattachment", async () => {
  const { host, reconnect } = await probe(true, false);
  await host.fail("line_owners", "View closed");
  await reconnect();
  assert.equal(host.sentCount("line_owners"), 2);
  assert.equal(host.request("line_owners").session, "two");
  await host.reply("line_owners", []);
});

test("Changed by retries a failed file list after reattach and keeps the other completed calls", async () => {
  const { hidden, opened, pane, quiet, setup, shown, taskView } = await import("./support/app");
  const { useRoleChanges, useRoleFiles, ChangesList } = await import("../src/screens/panel/Changes");
  const host = quiet(setup());
  const model = await opened(host);
  const report = { tokens: [], attempts: [1, 2].map(id => ({
    attempt: { id, started_ms: id, ended_ms: id + 1, outcome: "Succeeded", stop: null,
      assignment: { role: "coding", model: { provider: "openai", account: "a", product: "p", model: "m" },
        billing: "Subscription", selection: null, writes_workspace: true } },
    usage: [], submitted_turns: 1,
  })) };
  model.openTask(1);
  await host.reply("open_task", taskView("one", {}, { report }));
  const selected: string[] = [];
  function Probe() {
    const { groups: changes, error } = useRoleChanges(pane(model), true);
    const role = useRoleFiles(pane(model), changes, true, file => {
      if (file && "call" in file) selected.push(file.call.display_path);
      pane(model).panel.set({ file });
    });
    return <>{error}{role.error}<ChangesList view={pane(model)} role={role} open={() => {}} /></>;
  }
  pane(model).panel.set({ changedBy: "coding" });
  const screen = await draw(<Probe />);
  const files = (id: number) => ({
    attempt_id: id, start_commit: "a", end_commit: "b",
    files: [{ path: [id], display_path: id + ".ts", status: "added", additions: 1, deletions: 0, patch_omitted: true }],
  });
  await update(async () => { await host.reply("attempt_file_list", files(1)); });
  await update(async () => { await host.fail("attempt_file_list", "View closed"); });
  assert.match(text(screen), /load all role changes/);
  await click(screen.querySelector('[role="alert"] button'));
  assert.equal(host.request("attempt_file_list").attempt_id, 2);
  await update(async () => { await host.fail("attempt_file_list", "Still closed"); });
  assert.deepEqual(all(screen, ".file-name").map(e => text(e)), ["1.ts"]);
  await update(() => hidden(model));
  await update(() => shown(model));
  await update(async () => { await host.reply("open_task", taskView("two", {}, { report })); });
  assert.equal(host.sentCount("attempt_file_list"), 4);
  assert.equal(host.request("attempt_file_list").attempt_id, 2);
  await update(async () => { await host.reply("attempt_file_list", files(2)); });
  assert.deepEqual(all(screen, ".file-name").map(e => text(e)), ["1.ts", "2.ts"]);
  assert.equal(screen.querySelector('[role="alert"]'), null);
  assert.equal(host.sentCount("attempt_snapshots"), 0);
  assert.equal(host.sentCount("attempt_diff"), 0);
  const rows = all(screen, ".file-row");
  await click(rows[0]);
  await click(rows[1]);
  await update(async () => { await host.fail("attempt_snapshots", "Read failed"); });
  assert.equal(screen.querySelector('[role="alert"]'), null);
  await update(async () => { await host.fail("attempt_snapshots", "Read failed"); });
  assert.match(text(screen), /2.ts.*Read failed/);
  await click(screen.querySelector('[role="alert"] button'));
  assert.equal(host.request("attempt_snapshots").attempt_id, 2);
  assert.equal(screen.querySelector('[role="alert"]'), null);
  const boundary = (phase: string) => ({
    id: 20, task_id: 1, attempt_id: 2, created_ms: 100, workspace_revision: "fingerprint",
    workspace_snapshot: { phase, commit: "snapshot", error: null, restore: null },
  });
  await update(async () => { await host.reply("attempt_snapshots", {
    terminal_overlap: false, attempt_id: 2, writes_workspace: true, running: false, checkpoint_id: 10,
    start: boundary("start"), end: boundary("end"), latest_restore: null,
  }); });
  await update(async () => { await host.reply("attempt_diff", {
    ...files(2), terminal_overlap: false, patch: [], total_bytes: 0, truncated: false,
  }); });
  assert.deepEqual(selected, ["2.ts"]);
  await update(() => pane(model).stepRoleFile?.(1));
  assert.equal(host.count("attempt_snapshots"), 0);
  await update(() => pane(model).stepRoleFile?.(-1));
  assert.equal(host.request("attempt_snapshots").attempt_id, 1);
  await update(() => pane(model).panel.set({ changedBy: "gone" }));
  assert.equal(pane(model).panel.state.changedBy, null);
  assert.equal(pane(model).stepRoleFile, undefined);
  await update(async () => { await host.fail("attempt_snapshots", "late"); });
  assert.equal(pane(model).panel.state.file, null);
});

test("Changes keeps a file open through a failed read and a manual retry", async () => {
  const { opened, pane, setup, taskView, changes, quiet } = await import("./support/app");
  const { waitFor } = await import("./support/shell");
  const { ChangesStatus } = await import("../src/screens/panel/Changes");
  const host = quiet(setup());
  delete host.auto.diff;
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const task = pane(model);
  task.panel.set({ open: true, tab: "changes", file: { path: "file.md" } });
  const screen = await draw(<ChangesStatus view={task} />);
  await update(async () => { await host.fail("diff", "Folder unavailable"); });
  assert.match(text(screen), /refresh changes/);
  assert.doesNotMatch(text(screen), /last result/);
  await click(screen.querySelector("button"));
  await waitFor(() => host.count("diff") === 1);
  await update(async () => { await host.reply("diff", changes("file.md")); });
  assert.equal(text(screen), "");
  assert.deepEqual(task.panel.state.file, { path: "file.md" });
  assert.equal(host.sentCount("diff"), 2);
});
