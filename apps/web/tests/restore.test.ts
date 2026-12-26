// A role call's changes and rewinding the files to before it.
import assert from "node:assert/strict";
import { test } from "node:test";
import { attemptFilesKey, canRewind, loadAttemptFiles, missingReason, noAttemptFiles, showsChanges, type AttemptFiles } from "../src/app/attemptFiles";
import { restoreAction, restoreFailed, restoreText, rewindReasonMessage } from "../src/app/model";
import type { WorkspaceRestoreStatus } from "../src/native/types";
import { control, view, waitFor } from "./support/shell";
import { opened, quiet, setup, type Model, pane } from "./support/app";

const boundary = (phase: string, o: { commit?: boolean; error?: string; pending?: boolean; applied?: boolean } = {}) => ({
  id: 20, task_id: 1, attempt_id: 2, created_ms: 100, workspace_revision: "fingerprint",
  workspace_snapshot: {
    phase, commit: o.commit === false ? null : "snapshot", error: o.error ?? null,
    restore: phase === "restore" || phase === "undo"
      ? { attempt_id: 2, target_commit: "target", undo_of: null, pending: o.pending ?? false, applied: o.applied ?? true } : null,
  },
});
const receipt = (phase = "restore", o: { commit?: boolean; error?: string; pending?: boolean; applied?: boolean; started?: boolean; later?: number } = {}) => ({
  checkpoint_id: 20, checkpoint: boundary(phase, o), role: "Coding", later_calls: o.later ?? 2, execution_started: o.started ?? false,
});
const snapshots = (o: { running?: boolean; writes?: boolean; start?: unknown; end?: unknown; attempt?: number } = {}) => ({
  terminal_overlap: false,
  attempt_id: o.attempt ?? 2, writes_workspace: o.writes ?? true, running: o.running ?? false, checkpoint_id: 10,
  start: o.start === undefined ? boundary("start") : o.start, end: o.end === undefined ? boundary("end") : o.end, latest_restore: null,
});
const restoreView = (status: unknown = null, o: { running?: boolean; worktree?: boolean } = {}) => view([], {
  workspace_restore: status,
  control: control({ session: "rewind", running: o.running ?? false }),
  workspace: { mode: o.worktree === false ? "current" : "git_worktree", project: "/tmp", path: "/tmp", branch: "task", base_branch: "main", baseline_commit: "base" },
});
const diff = {
  terminal_overlap: false,
  attempt_id: 2, start_commit: "snapshot", end_commit: "snapshot", patch: [], total_bytes: 0, truncated: false,
  files: [{ path: [97], display_path: "a", status: "added", additions: 1, deletions: 0, patch: "@@ -0,0 +1 @@\n+new\n", patch_omitted: false }],
};
const actionOf = (request: unknown) => (request as { action: Record<string, unknown> }).action;

test("a call's changes show only after it ends with a saved boundary, and an unchanged patch is read once", async () => {
  const host = quiet(setup());
  await opened(host);
  let files: AttemptFiles = noAttemptFiles;
  const load = (attempt = 2) => loadAttemptFiles(1, "rewind", attempt, files, (next) => { files = next; }, () => true);
  const answered = async (attempt: number, reply: unknown) => {
    const loading = load(attempt);
    // Another call never shows this one's changes while it loads.
    if (attempt !== 2) assert.equal(showsChanges(files), false);
    await waitFor(() => host.count("attempt_snapshots") === 1, "attempt_snapshots");
    await host.reply("attempt_snapshots", reply);
    return loading;
  };
  // Running calls show nothing and read no patch, even after a failed capture.
  const first = load();
  assert.equal(showsChanges(files), false, "Do not show loading text before a writing boundary is known");
  await waitFor(() => host.count("attempt_snapshots") === 1, "attempt_snapshots");
  await host.reply("attempt_snapshots", snapshots({ running: true, end: null }));
  await first;
  assert.deepEqual([showsChanges(files), missingReason(files), files.diff], [false, null, null]);
  assert.equal(host.sentCount("attempt_diff"), 0);
  await answered(2, snapshots({ running: true, start: boundary("start", { commit: false, error: "Capture failed" }), end: null }));
  assert.deepEqual([showsChanges(files), missingReason(files)], [false, null]);
  // A finished call reads its patch once.
  const finished = load();
  await waitFor(() => host.count("attempt_snapshots") === 1, "attempt_snapshots");
  await host.reply("attempt_snapshots", snapshots());
  await waitFor(() => host.count("attempt_diff") === 1, "attempt_diff");
  await host.reply("attempt_diff", diff);
  await finished;
  assert.equal(showsChanges(files), true);
  assert.equal(canRewind(files), true);
  assert.equal(files.diff?.files.length, 1);
  assert.equal(missingReason(files), null);
  const reads = host.sentCount("attempt_diff");
  await answered(2, snapshots());
  assert.equal(host.sentCount("attempt_diff"), reads, "Immutable patches are read once");
  // A missing or failed boundary says why; only a saved start can be rewound to.
  const cases: [unknown, unknown, boolean][] = [
    [boundary("start"), null, true],
    [boundary("start", { commit: false, error: "Capture failed" }), boundary("end"), false],
    [boundary("start"), boundary("end", { commit: false, error: "Capture failed" }), true],
  ];
  for (const [start, end, rewind] of cases) {
    await answered(2, snapshots({ start, end }));
    assert.equal(showsChanges(files), true);
    assert.notEqual(missingReason(files), null);
    assert.equal(files.diff, null);
    assert.equal(canRewind(files), rewind);
  }
  await answered(2, snapshots({ writes: false, start: null, end: null }));
  assert.deepEqual([showsChanges(files), missingReason(files), files.diff, canRewind(files)], [false, null, null, false]);
  // A writing call without boundaries is unmanaged or older history, not a failed capture.
  const diffReads = host.sentCount("attempt_diff");
  await answered(3, snapshots({ attempt: 3, start: null, end: null }));
  assert.deepEqual([showsChanges(files), missingReason(files), files.diff, canRewind(files)], [false, null, null, false]);
  assert.equal(host.sentCount("attempt_diff"), diffReads, "Calls without snapshots must not request a diff");
});

test("the restore line says what was rewound and how many later writing calls went with it", () => {
  const status = (later: number, phase = "restore") => receipt(phase, { later }) as unknown as WorkspaceRestoreStatus;
  assert.equal(restoreText(status(2)), "Files rewound before Coding's call · 2 later calls also rewound");
  assert.equal(restoreText(status(0)), "Files rewound before Coding's call");
  assert.equal(restoreText(status(1)), "Files rewound before Coding's call · 1 later call also rewound");
  assert.equal(restoreText(status(2, "undo")), "Rewind before Coding's call undone");
  const failed = receipt("restore", { applied: false, error: "Restore failed" }) as unknown as WorkspaceRestoreStatus;
  assert.equal(restoreFailed(failed), true);
  assert.equal(restoreText(failed), "Rewind before Coding's call unfinished");
  // One role working alone has turns, not calls, and no later calls to count.
  assert.equal(restoreText(status(0), true), "Files rewound before Coding's turn");
  assert.equal(restoreText(status(2, "undo"), true), "Rewind before Coding's turn undone");
  assert.equal(rewindReasonMessage(status(0), "Keep the old API.", true),
    "Why I rewound the files to before one of your turns:\n\nKeep the old API.");
});

async function rewindModel(): Promise<{ host: ReturnType<typeof setup>; model: Model }> {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", restoreView());
  return { host, model };
}
const notice = (model: Model) => pane(model).workspaceRestoreNotice();
const action = (model: Model) => {
  const status = pane(model).store.state.workspaceRestore;
  return status ? restoreAction(status) : undefined;
};

test("files can be rewound only in an idle task's own worktree, and the line offers Undo", async () => {
  const { host, model } = await rewindModel();
  assert.equal(pane(model).canRestoreFiles(), true);
  pane(model).poll();
  await host.reply("poll", restoreView(null, { running: true }));
  assert.equal(pane(model).canRestoreFiles(), false);
  pane(model).poll();
  await host.reply("poll", restoreView(null, { worktree: false }));
  assert.equal(pane(model).canRestoreFiles(), false);
  pane(model).poll();
  await host.reply("poll", restoreView());
  pane(model).rewindFiles(2, "Coding", 10);
  const sent = actionOf(host.request("action"));
  assert.deepEqual([sent.action, sent.attempt_id, sent.checkpoint], ["restore_attempt", 2, 10]);
  await host.reply("action", { control: control({ session: "rewind" }) });
  await host.reply("poll", restoreView(receipt()));
  assert.equal(action(model), "Undo");
  assert.equal(restoreText(notice(model)!), "Files rewound before Coding's call · 2 later calls also rewound");
  pane(model).recoverFiles();
  const undo = actionOf(host.request("action"));
  assert.deepEqual([undo.action, undo.restore_checkpoint], ["undo_workspace_restore", 20]);
  await host.reply("action", { control: control({ session: "rewind" }) });
  await host.reply("poll", restoreView(receipt("undo")));
  assert.equal(action(model), null);
  assert.notEqual(notice(model), null);
});

test("a reason for the rewind goes to the Lead as one message naming the rewound call, once", async () => {
  const applied = receipt() as unknown as WorkspaceRestoreStatus;
  assert.equal(rewindReasonMessage(applied, "  Wrong approach.\nUse a tokenizer.  "),
    "Why I rewound the files to before Coding's call 2:\n\nWrong approach.\nUse a tokenizer.");
  const { host, model } = await rewindModel();
  assert.equal(pane(model).canExplainRewind(), false, "No rewind, no reason");
  // An undone or unfinished rewind, one a run already followed, and a Lead's sheet take no reason.
  const refused: [unknown, Record<string, unknown>][] = [
    [receipt("undo"), {}],
    [receipt("restore", { applied: false, error: "Restore failed" }), {}],
    [receipt("restore", { started: true }), {}],
    [receipt(), { question: "Which one?", question_options: [{ label: "A", description: "", recommended: false }] }],
  ];
  for (const [status, extra] of refused) {
    pane(model).poll();
    await host.reply("poll", view([], { ...restoreView(status), control: control({ session: "rewind", running: false, ...extra }) }));
    assert.equal(pane(model).canExplainRewind(), false);
    const sent = host.sentCount("action");
    pane(model).explainRewind("Wrong approach", () => assert.fail("must not send"));
    assert.equal(host.sentCount("action"), sent);
  }
  pane(model).poll();
  await host.reply("poll", restoreView(receipt()));
  assert.equal(pane(model).canExplainRewind(), true);
  let done = 0;
  pane(model).explainRewind("Wrong approach", () => done++);
  const message = actionOf(host.request("action"));
  assert.deepEqual([message.action, message.text], ["message", "Why I rewound the files to before Coding's call 2:\n\nWrong approach"]);
  await host.reply("action", { control: control({ session: "rewind" }) });
  await waitFor(() => done === 1, "the reason's delivery");
  assert.equal(pane(model).canExplainRewind(), false, "One rewind takes one reason");
  assert.equal(pane(model).rewindToExplain(), null);
  // Another task and back: the rewind still stands with no run after it, and its reason stays sent.
  model.openTask(2);
  await host.reply("open_task", restoreView());
  model.openTask(1);
  await host.reply("open_task", restoreView(receipt()));
  assert.equal(pane(model).rewindToExplain(), null, "Opening the task again must not ask for a second reason");
});

test("a reason being written stays while the task is busy, and a failed send keeps it open", async () => {
  const { host, model } = await rewindModel();
  pane(model).poll();
  await host.reply("poll", restoreView(receipt()));
  assert.equal(pane(model).rewindToExplain()?.checkpoint.id, 20);
  let done = 0;
  pane(model).explainRewind("Wrong approach", () => done++);
  // While the message is on its way nothing more can be sent, but the rewind still takes its reason.
  assert.equal(pane(model).canExplainRewind(), false);
  assert.equal(pane(model).rewindToExplain()?.checkpoint.id, 20, "The box must not close under the words being sent");
  await host.fail("action", "No connection");
  assert.equal(done, 0);
  assert.equal(pane(model).rewindToExplain()?.checkpoint.id, 20, "A failed send leaves the reason to send again");
  assert.equal(pane(model).canExplainRewind(), true);
});

test("a turn with no start snapshot says so once, sends no restore, and loses its button", async () => {
  const { host, model } = await rewindModel();
  assert.equal(pane(model).rewindsTurn(2), true);
  pane(model).rewindTurn(2, "Coding");
  await host.reply("attempt_snapshots", snapshots({ start: boundary("start", { commit: false, error: "Capture failed" }) }));
  assert.equal(host.sentCount("action"), 0, "The core would only refuse it");
  assert.equal(pane(model).rewindFailure, null, "No Try again that can never work");
  assert.match(pane(model).store.state.error ?? "", /Capture failed/);
  assert.equal(pane(model).rewindsTurn(2), false);
  assert.equal(pane(model).rewindsTurn(3), true);
});

test("a turn the files are already rewound to offers no second rewind until a run follows or it is undone", async () => {
  const { host, model } = await rewindModel();
  pane(model).poll();
  await host.reply("poll", restoreView(receipt()));
  assert.equal(pane(model).rewindsTurn(2), false, "A second rewind would replace the Undo of the first");
  assert.equal(pane(model).rewindsTurn(3), true);
  pane(model).poll();
  await host.reply("poll", restoreView(receipt("undo")));
  assert.equal(pane(model).rewindsTurn(2), true);
  pane(model).poll();
  await host.reply("poll", restoreView(receipt("restore", { started: true })));
  assert.equal(pane(model).rewindsTurn(2), true);
});

test("a turn of one role working alone rewinds from its first run, reading the checkpoint when asked", async () => {
  const { host, model } = await rewindModel();
  pane(model).rewindTurn(2, "Coding");
  await waitFor(() => host.count("attempt_snapshots") === 1, "attempt_snapshots");
  assert.equal(host.sentCount("action"), 0, "The restore waits for the task's current checkpoint");
  await host.reply("attempt_snapshots", snapshots());
  const sent = actionOf(host.request("action"));
  assert.deepEqual([sent.action, sent.attempt_id, sent.checkpoint], ["restore_attempt", 2, 10]);
  await host.reply("action", { control: control({ session: "rewind" }) });
  await host.reply("poll", restoreView(receipt()));
  assert.equal(action(model), "Undo");
  // A running task rewinds nothing and reads nothing.
  pane(model).poll();
  await host.reply("poll", restoreView(null, { running: true }));
  const reads = host.sentCount("attempt_snapshots");
  pane(model).rewindTurn(2, "Coding");
  assert.equal(host.sentCount("attempt_snapshots"), reads);
});

test("a successful line hides once execution starts, and stays hidden after reopening", async () => {
  const { host, model } = await rewindModel();
  for (const phase of ["restore", "undo"]) {
    pane(model).poll();
    await host.reply("poll", restoreView(receipt(phase), { running: true }));
    assert.equal(notice(model), null, "Hide the successful line as soon as control reports execution");
    pane(model).poll();
    await host.reply("poll", restoreView(receipt(phase, { started: true })));
    assert.equal(notice(model), null, "The whole line stays hidden when execution stops");
    model.openTask(1);
    await host.reply("open_task", restoreView(receipt(phase, { started: true })));
    assert.equal(notice(model), null, "Reopening must not bring back a successful line");
  }
});

test("an interrupted rewind offers recovery after reopening, waits for the saved backup state, and persists until recovered", async () => {
  const { host, model } = await rewindModel();
  for (const backup of [false, true]) {
    const name = backup ? "undo_workspace_restore" : "restore_attempt";
    model.openTask(1);
    await host.reply("open_task", restoreView(receipt("restore", { commit: backup, pending: true, applied: false })));
    assert.equal(action(model), backup ? "Undo" : "Try again");
    assert.equal(restoreFailed(pane(model).store.state.workspaceRestore!), true);
    pane(model).recoverFiles();
    assert.equal(actionOf(host.request("action")).action, name);
    await host.fail("action", "Restore failed");
    assert.equal(pane(model).canRestoreFiles(), false, "Wait for the durable backup state before offering recovery");
    const sent = host.sentCount("action");
    pane(model).recoverFiles();
    assert.equal(host.sentCount("action"), sent);
    await host.reply("poll", restoreView(receipt("restore", { commit: backup, error: "Restore failed", applied: false })));
    for (const running of [true, false]) {
      pane(model).poll();
      await host.reply("poll", restoreView(receipt("restore", { commit: backup, error: "Restore failed", applied: false, started: true }), { running }));
      assert.equal(restoreFailed(notice(model)!), true, "Failed lines persist until recovery");
      assert.equal(restoreAction(notice(model)!), backup ? "Undo" : "Try again");
    }
    pane(model).recoverFiles();
    assert.equal(actionOf(host.request("action")).action, name);
    await host.reply("action", { control: control({ session: "rewind" }) });
    await host.reply("poll", restoreView(receipt(backup ? "undo" : "restore")));
    assert.equal(restoreFailed(notice(model)!), false);
  }
});

test("a rewind refused before a receipt stays offered and retries with a fresh checkpoint", async () => {
  const { host, model } = await rewindModel();
  pane(model).rewindFiles(2, "Coding", 10);
  await host.fail("action", "The task changed");
  await host.reply("poll", restoreView());
  assert.notEqual(pane(model).rewindFailure, null);
  assert.equal(model.store.state.error, null);
  pane(model).poll();
  await host.reply("poll", restoreView(null, { running: true }));
  assert.notEqual(pane(model).rewindFailure, null, "A failure before a receipt also remains until recovery");
  pane(model).poll();
  await host.reply("poll", restoreView());
  pane(model).recoverFiles();
  await host.reply("attempt_snapshots", snapshots());
  assert.equal(actionOf(host.request("action")).checkpoint, 10);
  await host.reply("action", { control: control({ session: "rewind" }) });
  await host.reply("poll", restoreView(receipt()));
  assert.equal(pane(model).rewindFailure, null);
  // Another task starts without this one's restore line.
  model.openTask(2);
  await host.reply("open_task", restoreView());
  assert.equal(pane(model).store.state.workspaceRestore, null);
});

// Another task opens in a new screen, so the key needs no task.
test("an open role call reads its files again when the workflow moves while the Lead runs", () => {
  const running = { control: { session: "s", running: true, workflow_revision: 3 } } as never;
  const key = attemptFilesKey(running);
  assert.equal(attemptFilesKey(running), key);
  assert.notEqual(attemptFilesKey({ control: { session: "s", running: true, workflow_revision: 4 } } as never), key);
  assert.notEqual(attemptFilesKey({ control: { session: "s", running: false, workflow_revision: 3 } } as never), key);
  assert.notEqual(attemptFilesKey({ control: { session: "t", running: true, workflow_revision: 3 } } as never), key);
});

test("a late rewind confirmation leaves a newer reason available for recovery", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", restoreView(receipt()));
  model.drafts.writeRewind(1, { checkpoint: 20, text: "first" });
  pane(model).explainRewind("first");
  model.drafts.writeRewind(1, { checkpoint: 20, text: "new" });
  await host.reply("action", { control: control() });
  assert.equal(pane(model).rewindToExplain(), null);
  assert.equal(pane(model).store.state.rewindDraft?.text, "new");
});
