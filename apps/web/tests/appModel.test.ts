// The open task, its messages and actions.
import assert from "node:assert/strict";
import { test } from "node:test";
import { control, execution, savedTeam, field, home, sleep, storage, task, userItem, view, waitFor } from "./support/shell";
import { showPaneTab, showPaneFile } from "../src/app/pane";
import { sheetKey } from "../src/app/sheet";
import { AppModel, Scope, changes, hidden, opened, quiet, setup, shell, shown, taskView, track, usageReport, pane } from "./support/app";

// The sheet key of a pending platform prompt.
const formKey = (prompt: unknown) => sheetKey(control({ pending: prompt }) as never)!;
const actionOf = (request: unknown) => field(request, "action") as Record<string, unknown>;
const withQuestion = (session: string, question: string | null, revision: number) =>
  taskView(session, { question, workflow_revision: revision });

test("a close and reopen during opening reattaches fresh; stale replies never apply", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  hidden(model);
  shown(model);
  await host.reply("open_task", taskView("old"));
  assert.equal(pane(model).store.state.connected, false);
  await waitFor(() => host.count("open_task") === 1, "the reattach");
  await host.reply("open_task", taskView("fresh"));
  assert.equal(pane(model).store.state.connected, true);
  assert.equal(pane(model).store.state.control?.session, "fresh");
  // A poll that returns after the user moved on is dropped with its report.
  pane(model).poll();
  model.openTask(2);
  await host.reply("poll", taskView("old-poll", {}, { report: usageReport(99) }));
  assert.equal(pane(model).store.state.connected, false);
  assert.equal(pane(model).store.state.report, null);
  await host.reply("open_task", taskView("task-two"));
  assert.equal(pane(model).store.state.control?.session, "task-two");
});

test("a failed send shows an error and retries with the same message ID; newer typing survives", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(2);
  await host.reply("open_task", taskView("task-two"));
  pane(model).setDraft("follow up");
  pane(model).sendMessage();
  const first = actionOf(host.request("action"));
  await host.fail("action", "temporary failure");
  assert.equal(pane(model).store.state.outgoing[0]?.text, "follow up");
  assert.notEqual(pane(model).store.state.outgoing[0]?.failure?.error ?? null, null);
  assert.equal(pane(model).store.state.error, null);
  pane(model).setDraft("new unsent input");
  pane(model).retryOutgoing(pane(model).store.state.outgoing[0]!.id);
  assert.equal(actionOf(host.request("action")).message_id, first.message_id);
  assert.equal(pane(model).store.state.draft, "new unsent input");
  await host.reply("action", { control: taskView("task-two").control });
  assert.equal(pane(model).store.state.draft, "new unsent input");
});

test("a message to a role call names it, never answers the Lead and gets its own message ID", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", withQuestion("one", "Which layout?", 5));
  pane(model).setDraft("Use ink");
  pane(model).setRoleDraft("Use ink");
  pane(model).sendMessage(42);
  const direct = actionOf(host.request("action"));
  assert.deepEqual([direct.action, direct.to_attempt, direct.reply_to], ["message", 42, undefined]);
  await host.fail("action", "temporary failure");
  // The same words to the Lead are a different message.
  pane(model).sendMessage();
  const lead = actionOf(host.request("action"));
  assert.notEqual(lead.message_id, direct.message_id);
  assert.deepEqual([lead.to_attempt, lead.reply_to], [undefined, 5]);
  await host.reply("action", { control: taskView("one").control });
});

test("the role tab's box keeps its own text and sending it leaves the Lead's draft", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  pane(model).setDraft("for the Lead");
  pane(model).setRoleDraft("for Design");
  pane(model).sendMessage(42);
  const sent = actionOf(host.request("action"));
  assert.deepEqual([sent.text, sent.to_attempt], ["for Design", 42]);
  await host.reply("action", { control: taskView("one").control });
  assert.equal(pane(model).store.state.roleDraft, "");
  assert.equal(pane(model).store.state.draft, "for the Lead");
});

test("Send to Lead sends one fixed message to the Lead", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  pane(model).sendToLead("Design");
  const sent = actionOf(host.request("action"));
  assert.deepEqual([sent.text, sent.to_attempt], ["Continue with what I discussed with Design.", undefined]);
  await host.reply("action", { control: taskView("one").control });
});

test("Run carries the session, revision and workflow revision the screen last read", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(2);
  await host.reply("open_task", taskView("task-two"));
  pane(model).action({ kind: "run" });
  const run = actionOf(host.request("action"));
  assert.deepEqual([run.action, run.session, run.revision, run.workflow_revision], ["run", "task-two", 7, 3]);
  await host.reply("action", { control: taskView("task-two").control });
});

test("a failed shutdown leaves the app closing and admitting nothing", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  delete host.auto.shutdown;
  const failing = model.shutdown();
  await waitFor(() => host.count("shutdown") === 1, "shutdown");
  await host.fail("shutdown", "persistence failure");
  assert.equal(await failing, false);
  assert.equal(model.store.state.closing, true);
  assert.equal(model.canAct(), false);
  const stopping = model.shutdown();
  await waitFor(() => host.count("shutdown") === 1, "shutdown");
  await host.reply("shutdown", { stopped: true });
  assert.equal(await stopping, true);
  host.auto.shutdown = () => ({ stopped: true });
});

test("a limit answer carries the question's revisions and the chosen model and effort", async () => {
  const host = setup();
  Object.assign(host.auto, { diff: () => changes(""), home: () => home(), storage: () => storage() });
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("limit", {
    limit_question: {
      window: "five_hour", can_continue: false, role: "writing",
      model: { provider: "anthropic", account: "b", product: "claude-code", model: "claude-sonnet-5-5" },
      effort: { kind: "level", value: "high" }, resets_ms: 100, reason: "", models: [], waiting: false,
    },
  }));
  assert.equal(pane(model).store.state.control?.limit_question?.role, "writing");
  // The card names the role from the task's pinned crew, even before it has run.
  await host.reply("task_execution", execution("T", [{ id: "writing", name: "Writing" }]));
  assert.equal(pane(model).roleLabel("writing").name, "Writing");
  assert.equal(pane(model).store.state.control?.question, null);
  pane(model).setDraft("기다리기");
  pane(model).sendMessage();
  const message = actionOf(host.request("action"));
  assert.deepEqual([message.action, message.reply_to], ["message", 3]);
  await host.fail("action", "local fixture response");
  const other = { provider: "openai", account: "a", product: "codex", model: "gpt-6-astra" };
  pane(model).action({ kind: "answerLimit", choice: { choice: "switch", model: other, effort: { kind: "level", value: "medium" } } });
  const sent = actionOf(host.request("action"));
  assert.deepEqual([sent.action, sent.revision, sent.workflow_revision], ["answer_limit", 7, 3]);
  assert.equal(field(sent, "choice", "choice"), "switch");
  assert.equal(field(sent, "choice", "model", "model"), "gpt-6-astra");
  assert.equal(field(sent, "choice", "effort", "value"), "medium");
});

test("a message sent before a question appeared keeps no reply; a stale-question refusal rebinds it", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  pane(model).setDraft("멈추기");
  pane(model).sendMessage();
  const first = actionOf(host.request("action"));
  assert.equal(first.reply_to, undefined);
  await host.fail("action", "Database is locked");
  const question = withQuestion("one", "Usage limit question", 5);
  pane(model).poll();
  await host.reply("poll", question);
  pane(model).retryOutgoing(pane(model).store.state.outgoing[0]!.id);
  const retry = actionOf(host.request("action"));
  assert.equal(retry.message_id, first.message_id);
  assert.equal(retry.reply_to, undefined);
  await host.fail("action", "Question appeared before receipt", { staleQuestion: true });
  await host.reply("poll", question);
  assert.equal(pane(model).store.state.draft, "멈추기");
  assert.equal(host.count("action"), 0);
  pane(model).sendMessage();
  const rebound = actionOf(host.request("action"));
  assert.notEqual(rebound.message_id, first.message_id);
  assert.equal(rebound.reply_to, 5);
  await host.reply("action", { control: taskView("one").control });
  await host.reply("poll", taskView("one"));
  assert.equal(pane(model).store.state.draft, "");
});

test("an answer's receipt survives a changed question and another task's send", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", withQuestion("one", "First question", 3));
  pane(model).setDraft("yes");
  pane(model).sendMessage();
  const first = actionOf(host.request("action"));
  await host.fail("action", "Snapshot failed after the answer was saved");
  pane(model).poll();
  await host.reply("poll", withQuestion("one", null, 4));
  // Sending in another task must not discard this task's ambiguous receipt.
  model.openTask(2);
  await host.reply("open_task", taskView("two"));
  pane(model).setDraft("another task");
  pane(model).sendMessage();
  await host.reply("action", { control: taskView("two").control });
  await host.reply("poll", taskView("two"));
  model.openTask(1);
  await host.reply("open_task", withQuestion("one", null, 4));
  assert.equal(pane(model).store.state.outgoing[0]?.text, "yes");
  pane(model).retryOutgoing(pane(model).store.state.outgoing[0]!.id);
  const retry = actionOf(host.request("action"));
  assert.equal(retry.message_id, first.message_id);
  assert.equal(retry.reply_to, 3);
  await host.reply("action", { control: withQuestion("one", null, 4).control });
  await host.reply("poll", withQuestion("one", "Next question", 5));
  assert.equal(pane(model).store.state.draft, "");

  pane(model).setDraft("yes");
  pane(model).sendMessage();
  const rejected = actionOf(host.request("action"));
  assert.notEqual(rejected.message_id, first.message_id);
  await host.fail("action", "Question changed before receipt", { staleQuestion: true });
  await host.reply("poll", withQuestion("one", "Current question", 6));
  assert.equal(pane(model).store.state.draft, "yes");
  pane(model).sendMessage();
  const rebound = actionOf(host.request("action"));
  assert.notEqual(rebound.message_id, rejected.message_id);
  assert.equal(rebound.reply_to, 6);
  await host.reply("action", { control: withQuestion("one", null, 7).control });
});

// Runs against the validating test build: a reply that breaks the schema is an
// invalid response, as a malformed host reply would be.
test("an invalid reply changes nothing on screen, blocks actions and keeps the draft and receipt", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const good = view([userItem("u1", 1, "Saved")]);
  await host.reply("open_task", good);
  const before = pane(model).store.state.control;
  const items = pane(model).thread.items;
  pane(model).setDraft("keep my input");
  pane(model).poll();
  await host.reply("poll", { ...good, control: control({ session: "must-not-apply" }), thread: { entries: [] } });
  assert.equal(pane(model).store.state.connected, false);
  assert.equal(pane(model).canAct(), false);
  assert.notEqual(pane(model).store.state.error, null);
  assert.equal(pane(model).store.state.control, before);
  assert.equal(pane(model).thread.items, items);
  assert.equal(pane(model).thread.headRevision, 1);
  assert.equal(pane(model).store.state.draft, "keep my input");
  pane(model).action({ kind: "run" });
  pane(model).sendMessage();
  assert.equal(host.count("action"), 0);
  model.openTask(1);
  await host.reply("open_task", good);
  pane(model).sendMessage();
  const receipt = actionOf(host.request("action")).message_id;
  await host.reply("action", { control: {} });
  assert.equal(pane(model).canAct(), false);
  // The message shows as not sent; the saved draft brings it back on reopening.
  assert.equal(pane(model).store.state.outgoing[0]?.text, "keep my input");
  assert.notEqual(pane(model).store.state.outgoing[0]?.failure?.error ?? null, null);
  assert.equal(pane(model).store.state.error, null);
  model.openTask(1);
  await host.reply("open_task", good);
  assert.equal(pane(model).store.state.outgoing[0]?.failure?.uncertain, true);
  pane(model).retryOutgoing(pane(model).store.state.outgoing[0]!.id);
  assert.equal(actionOf(host.request("action")).message_id, receipt);
  await host.reply("action", { control: good.control });
  await waitFor(() => host.count("poll") > 0, "poll");
  while (host.count("poll") > 0) await host.reply("poll", good);
  assert.equal(pane(model).store.state.draft, "");
  assert.equal(pane(model).store.state.connected, true);
  // A shutdown the host does not confirm is a failure.
  delete host.auto.shutdown;
  const failing = model.shutdown();
  await waitFor(() => host.count("shutdown") === 1, "shutdown");
  await host.reply("shutdown", { stopped: false });
  assert.equal(await failing, false);
  assert.equal(model.store.state.closing, true);
  assert.equal(model.canAct(), false);
  host.auto.shutdown = () => ({ stopped: true });
});

test("queued messages are edited and removed by ID and the text the user saw", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const received = (text: string, head: number, deleted = false) => view([], {
    thread: { items: [], deleted: [], total: 0, head_revision: head, has_earlier: false, changes_revision: 0,
      queued: deleted ? [] : [{ message_id: 7, state: "pending", text, deleted: false, editable: true, delivered_ms: null, attempt_id: null }] },
  });
  await host.reply("open_task", received("original", 1));
  assert.deepEqual(pane(model).store.state.queued, [{ id: 7, expectedText: "original", files: [], text: "original", editable: true, to: null, held: false }]);
  pane(model).editQueued(pane(model).store.state.queued[0]!, "edited");
  pane(model).saveQueued();
  const edit = actionOf(host.request("action"));
  assert.deepEqual([edit.action, edit.message_id, edit.expected_text, edit.text], ["edit_pending_message", 7, "original", "edited"]);
  await host.reply("action", { control: control() });
  pane(model).deleteQueued(pane(model).store.state.queued[0]!);
  const removal = actionOf(host.request("action"));
  assert.deepEqual([removal.action, removal.expected_text], ["delete_pending_message", "original"]);
  await host.reply("action", { control: control() });
  await host.reply("poll", received("edited", 2));
  assert.equal(pane(model).store.state.queued[0]?.text, "edited");
  pane(model).poll();
  await host.reply("poll", received("", 3, true));
  assert.deepEqual(pane(model).store.state.queued, []);
  assert.equal(pane(model).thread.items.length, 0);
});

test("a poll sends the report revision it holds; an unchanged report keeps the last one", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one", {}, { report: usageReport(10), report_revision: 7 }));
  pane(model).poll();
  assert.equal(host.request("poll").report_revision, 7);
  await host.reply("poll", taskView("one", {}, { report: null, report_revision: 7 }));
  assert.equal(pane(model).store.state.report?.tokens[0]?.tokens.input_tokens, 10);
  model.openTask(2);
  assert.equal(pane(model).store.state.report, null);
  await host.reply("open_task", taskView("two"));
  pane(model).poll();
  assert.equal(host.request("poll").report_revision, undefined);
});

test("an MCP form keeps its draft per task; declining never sends what was typed", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const prompt = {
    id: 9, kind: "mcp_elicitation",
    detail: { params: { mode: "form", message: "Pick", requestedSchema: { type: "object", required: ["name"], properties: { name: { type: "string" } } } } },
  };
  const asking = taskView("elicit", { pending: prompt });
  model.openTask(1);
  await host.reply("open_task", asking);
  const draft = model.drafts.sheet(1, formKey(prompt));
  draft.values.set("name", { kind: "text", text: "보존할 입력 QA" });
  draft.opened = true;
  model.openTask(2);
  await host.reply("open_task", taskView("other"));
  const other = model.drafts.sheet(2, formKey(prompt));
  assert.notEqual(other, draft);
  assert.equal(other.values.size, 0);
  assert.equal(other.opened, false);
  model.openTask(1);
  await host.reply("open_task", asking);
  assert.equal(model.drafts.sheet(1, formKey(prompt)), draft);
  assert.deepEqual(draft.values.get("name"), { kind: "text", text: "보존할 입력 QA" });
  const typed = { name: "Bremen" };
  pane(model).action({ kind: "respondElicitation", decision: "decline", content: typed });
  const declined = actionOf(host.request("action"));
  assert.deepEqual([declined.action, declined.request_id, declined.decision], ["respond_elicitation", 9, "decline"]);
  assert.equal(declined.content, undefined);
  await host.fail("action", "local fixture response");
  pane(model).action({ kind: "respondElicitation", decision: "accept", content: typed });
  const accepted = actionOf(host.request("action"));
  assert.equal(accepted.decision, "accept");
  assert.deepEqual(accepted.content, typed);
  await host.fail("action", "retryable transport failure");
  assert.equal(model.drafts.sheet(1, formKey(prompt)), draft);
  // Once the prompt is gone, its draft goes too.
  pane(model).poll();
  await host.reply("poll", taskView("finished"));
  assert.notEqual(model.drafts.sheet(1, formKey(prompt)), draft);
});

test("Trash closes the pane and drops approval forms but keeps unsent text; restore opens nothing", async () => {
  const host = quiet(setup());
  host.auto.trash = () => ({ tasks: [], next_before: null });
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  pane(model).setDraft("unsent");
  const prompt = { id: 9, kind: "mcp_elicitation", detail: {} };
  const form = model.drafts.sheet(1, formKey(prompt));
  form.values.set("name", { kind: "text", text: "discard on trash" });
  model.rememberTerminal(1);
  model.trashTask(1);
  hidden(model);
  await host.reply("trash_task", home());
  assert.equal(model.terminalShown(1), false);
  assert.equal(model.focused(), null);
  assert.equal(model.store.state.panes.length, 0);
  assert.equal(model.drafts.text(1), "unsent");
  assert.notEqual(model.drafts.sheet(1, formKey(prompt)), form);
  shown(model);
  assert.equal(host.count("open_task"), 0);
  model.restoreTask(1);
  await host.reply("restore_task", home({ tasks: [task(1, { request: "Restored" })] }));
  assert.equal(model.focused(), null);
  assert.equal(model.drafts.text(1), "unsent");
  assert.equal(host.count("action"), 0);
  assert.equal(host.count("open_task"), 0);
  assert.equal(host.sentCount("archive"), 0);
  assert.equal(host.sentCount("trash"), 0);
});

test("old Archive and Trash replies cannot overwrite a later visit", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openSettings("archive");
  model.refreshArchive();
  model.refreshTrash();
  await host.reply("trash", { tasks: [trashRow(5)], next_before: trashCursor(5) });
  model.refreshTrash(trashCursor(5));
  model.releaseArchive();
  model.refreshTrash();
  await host.reply("trash", { next_before: null, tasks: [] }, (r) => r.before == null);
  await host.reply("trash", { next_before: null, tasks: [{ task: { id: 1, request: "old" }, project: "/old", no_folder: false, deleted_ms: 0, expires_ms: 1, purging: false }] });
  await host.reply("archive", { tasks: [task(1)], archived_ms: {} });
  assert.equal(model.store.state.archive, null);
  assert.equal(model.store.state.trash?.tasks.length, 0);
  model.releaseArchive();
  assert.equal(model.store.state.trash, null);
});

test("archiving the open task leaves its pane, keeps its draft and never tries to reopen it", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  pane(model).setDraft("unsent");
  // A poll on its way when the core closes the view fails, but it no longer applies.
  pane(model).poll();
  model.archiveTasks([1]);
  await host.reply("archive_task", { archived: true });
  await host.fail("poll", "Reopen the task view");
  assert.equal(model.store.state.panes.length, 0);
  assert.equal(model.focused(), null);
  assert.equal(model.drafts.text(1), "unsent");
  await sleep(700);
  assert.equal(host.sentCount("open_task"), 1);
  assert.equal(model.store.state.error, null);
});

test("archiving the right pane's task leaves the left pane; restoring opens nothing", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [], archived_ms: {} });
  const model = await opened(host, home({ tasks: [task(1), task(2)] }));
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const left = pane(model);
  model.openInSplit(2);
  await host.reply("open_task", taskView("two"));
  model.archiveTasks([2]);
  host.auto.home = () => home({ tasks: [task(1)] });
  await host.reply("archive_task", { archived: true });
  assert.deepEqual(model.store.state.panes, [left]);
  assert.equal(model.store.state.focus, 0);
  assert.equal(model.focused()?.id, 1);
  model.archiveTasks([2], false);
  host.auto.home = () => home({ tasks: [task(1), task(2)] });
  await host.reply("archive_task", { archived: false });
  assert.deepEqual(model.store.state.panes, [left]);
  assert.equal(host.count("open_task"), 0);
});

test("the thread shows before the task's crew arrives, and without it when that read fails", async () => {
  const host = setup();
  Object.assign(host.auto, { diff: () => changes(""), home: () => home(), storage: () => storage() });
  const model = await opened(host);
  const withRequest = (session: string) => view([userItem("r", 1, "Task request")], { control: control({ session }) });
  model.openTask(1);
  await host.reply("open_task", withRequest("t"));
  assert.notEqual(pane(model).thread.items.length, 0);
  await host.reply("task_execution", execution());
  assert.notEqual(pane(model).thread.items.length, 0);
  model.openTask(2);
  await host.reply("open_task", withRequest("u"));
  assert.notEqual(pane(model).thread.items.length, 0);
  await host.fail("task_execution", "snapshot unavailable");
  assert.notEqual(pane(model).thread.items.length, 0);
});

test("typing and an unchanged poll do not redraw the thread", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const shown = view([userItem("u1", 1, "Hello")]);
  await host.reply("open_task", shown);
  const version = pane(model).store.state.threadVersion;
  pane(model).setDraft("Typing");
  pane(model).setDraft("Typing more");
  assert.equal(pane(model).store.state.threadVersion, version);
  pane(model).poll();
  await host.reply("poll", shown);
  assert.equal(pane(model).store.state.threadVersion, version);
});

test("a new task keeps the request, team and branch across settings", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ clients: [{ provider: "claude", executable: "claude", account: "account" }] }));
  model.setNewRequest("결제 재시도 막기");
  model.setNewChoice({ kind: "team", id: 5 });
  model.setBase("refs/heads/dev");
  model.setScreen("settings");
  model.startNewTask();
  assert.equal(model.store.state.newRequest, "결제 재시도 막기");
  assert.deepEqual(model.store.state.newChoice, { kind: "team", id: 5 });
  assert.equal(model.store.state.base, "refs/heads/dev");
  // Asked again while it is being written, the draft stays and its box takes the cursor.
  model.setNewRequest("결제 재시도 막기");
  model.startNewTask();
  assert.equal(model.store.state.newRequest, "결제 재시도 막기");
  assert.equal(model.store.state.newTaskAsked, 1);
});

test("a notification click waits for the window, a running request and chained writes", async () => {
  const host = quiet(setup());
  host.auto.crews = () => ({ crews: [], models: [] });
  const known = () => home({ notification_tasks: [99, 100, 101].map((id) => ({ id, request: "", title: null, status: null, limit: null })) });
  host.auto.home = known;
  const model = await opened(host, known());
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  hidden(model);
  // A click queued before reopening opens its target, not task 1 again.
  model.openNotificationTask(99);
  assert.equal(host.count("open_task"), 0);
  shown(model);
  assert.equal(host.request("open_task").task_id, 99);
  await host.reply("open_task", taskView("notification"));
  assert.equal(model.focused()?.id, 99);
  assert.equal(pane(model).store.state.control?.session, "notification");
  // A click while another task opens shows its target at once; the older reply is dropped.
  model.openTask(2);
  model.openNotificationTask(100);
  await host.reply("open_task", taskView("stale-two"));
  await waitFor(() => host.count("open_task") === 1, "open_task");
  assert.equal(model.focused()?.id, 100);
  assert.equal(pane(model).store.state.busy, true);
  assert.equal(pane(model).store.state.control, null);
  assert.equal(host.request("open_task").task_id, 100);
  await host.reply("open_task", taskView("hundred"));
  // A click on the shown task from another screen still brings the task back.
  model.setScreen("settings");
  model.openNotificationTask(100);
  assert.equal(model.store.state.screen, "work");
  assert.equal(host.count("open_task"), 0);
  assert.equal(pane(model).store.state.control?.session, "hundred");
  // A click waits for chained writes, such as adding a new role to a team.
  const team = savedTeam();
  const definition = { name: "New role", instructions: "", speed: "standard", symbol: "sparkles", functions: [] } as const;
  let created = false;
  model.createRole({ ...definition, functions: [] }, [team as never], undefined, () => { created = true; });
  model.openNotificationTask(101);
  await host.reply("create_role", { reference: { id: 3, revision: 1 }, definition });
  assert.equal(created, true);
  assert.equal(host.count("update_role_team"), 1);
  assert.equal(host.count("open_task"), 0);
  await sleep(20);
  assert.equal(host.count("open_task"), 0);
  await host.reply("update_role_team", team);
  await waitFor(() => host.count("open_task") === 1, "open_task");
  assert.equal(host.request("open_task").task_id, 101);
  await host.reply("open_task", taskView("after-writes"));
});

test("a notification delivered before the host opens is opened once it has", async () => {
  const host = quiet(setup());
  const model = track(new AppModel());
  const opening = model.open();
  model.openNotificationTask(77);
  await waitFor(() => host.count("open") === 1, "open");
  await host.reply("open", home({ notification_tasks: [{ id: 77, request: "", title: null, status: null, limit: null }] }));
  await opening;
  assert.equal(host.request("open_task").task_id, 77);
  await host.reply("open_task", taskView("startup"));
  await model.shutdown();
});

// Thread.tsx asks for the page before in steps of 40.
test("reading back asks for the page before once at a time, joins it above, and drops it after switching tasks", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const page = (items: unknown[], head: number, earlier: boolean) =>
    ({ items, deleted: [], total: 3, head_revision: head, has_earlier: earlier, queued: [], changes_revision: 0 });
  model.openTask(1);
  await host.reply("open_task", view([], { thread: page([userItem("c", 3, "three")], 5, true) }));
  pane(model).earlier(40);
  pane(model).earlier(40);
  assert.equal(host.sentCount("thread_earlier"), 1);
  assert.deepEqual([host.request("thread_earlier").before_ordinal, host.request("thread_earlier").count], [3, 40]);
  await host.reply("thread_earlier", page([userItem("a", 1, "one"), userItem("b", 2, "two")], 9, false));
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["a", "b", "c"]);
  assert.equal(pane(model).thread.headRevision, 5);
  assert.equal(pane(model).thread.hasEarlier, false);
  // Back at the end, the read page leaves; the next read asks for it again.
  const version = pane(model).store.state.threadVersion;
  pane(model).keepLatest(1);
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["c"]);
  assert.equal(pane(model).store.state.threadVersion, version + 1);
  pane(model).earlier(40);
  // Not while that page is on its way: it would join above a gap.
  pane(model).keepLatest(0);
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["c"]);
  assert.equal(host.request("thread_earlier").before_ordinal, 3);
  await host.reply("thread_earlier", page([userItem("a", 1, "one"), userItem("b", 2, "two")], 9, false));
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["a", "b", "c"]);
  // A page for the task the user left never lands in the next one.
  model.openTask(2);
  await host.reply("open_task", view([], { thread: page([userItem("z", 3, "other")], 5, true) }));
  pane(model).earlier(40);
  model.openTask(1);
  await host.reply("thread_earlier", page([userItem("y", 1, "late")], 9, false));
  await host.reply("open_task", view([], { thread: page([userItem("c", 3, "three")], 5, true) }));
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["c"]);
  assert.equal(pane(model).store.state.historyLoading, false);
});

test("panel navigation supersedes calls before loading, during lookup and during paging", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const task = pane(model);
  task.openCall(5);
  showPaneTab(task.panel, "changes");
  await host.reply("open_task", view([userItem("u", 9, "latest")]));
  assert.equal(host.sentCount("thread_call"), 0);
  task.openCall(6);
  showPaneTab(task.panel, "plan");
  await host.reply("thread_call", { ordinal: 3 });
  assert.equal(host.sentCount("thread_around"), 0);
  task.openCall(7);
  await host.reply("thread_call", { ordinal: 4 });
  showPaneFile(task.panel, { path: "main.rs" });
  await host.reply("thread_around", { items: [userItem("old", 4, "old")], deleted: [], total: 9,
    head_revision: 5, has_later: true, queued: [], changes_revision: 0 });
  assert.deepEqual(task.thread.items.map(e => e.id), ["u"]);
  assert.deepEqual(task.panel.state.file, { path: "main.rs" });
  model.openBrowser = async () => "preview";
  task.openBrowser();
  showPaneTab(task.panel, "team");
  await Promise.resolve();
  assert.equal(task.panel.state.browser, false);
});

test("a late call lookup or window cannot move the thread after another selection or close", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([], { thread: { items: [userItem("i", 9, "nine")], deleted: [], total: 9,
    head_revision: 5, has_earlier: true, queued: [], changes_revision: 0 } }));
  const task = pane(model);
  task.openCall(7);
  task.openCall(8);
  await host.reply("thread_call", { ordinal: 6 }, r => r.attempt_id === 8);
  await host.reply("thread_call", { ordinal: 4 }, r => r.attempt_id === 7);
  assert.equal(host.sentCount("thread_around"), 1);
  task.closeRole();
  await host.reply("thread_around", { items: [userItem("old", 6, "old")], deleted: [], total: 9,
    head_revision: 5, has_later: true, queued: [], changes_revision: 0 });
  assert.deepEqual(task.thread.items.map(e => e.id), ["i"]);
  assert.equal(task.panel.state.role, null);
});

// A Lead citation of a call outside the loaded items loads the items around
// the call, then names its entry; a direct reply names the call it answers.
test("a cited call outside the loaded items opens after the items around it load", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const page = (items: unknown[], more: Record<string, unknown> = {}) =>
    ({ items, deleted: [], total: 9, head_revision: 5, has_earlier: true, queued: [], changes_revision: 0, ...more });
  const branch = (attempt: number, replies: number[] = []): Record<string, unknown> => ({
    attemptID: attempt, title: "", role: "Coding", symbol: "code", model: "m", provider: "p", state: "done", redo: 0, blocks: [],
    replies: replies.map((id) => ({ id, question: "q", attempts: [branch(id)] })),
  });
  const call = { id: "branch-3", ordinal: 4, revision: 1, value: { branch: { _0: branch(3, [7]) } }, summary_text: null,
    render: { activity: [], work: {}, files: [], streaming: false } };
  model.openTask(1);
  await host.reply("open_task", view([], { thread: page([userItem("i", 9, "nine")]) }));
  const entry = pane(model).callEntry(7);
  await waitFor(() => host.count("thread_call") === 1, "thread_call");
  assert.deepEqual([host.request("thread_call").task_id, host.request("thread_call").attempt_id], [1, 7]);
  await host.reply("thread_call", { ordinal: 4 });
  assert.equal(host.request("thread_around").ordinal, 4);
  await host.reply("thread_around", page([call], { has_later: true }));
  assert.equal(await entry, "branch-3");
  // A loaded call needs no request.
  assert.equal(await pane(model).callEntry(3), "branch-3");
  assert.equal(host.sentCount("thread_call"), 1);
  // An id that names no role call of this task loads nothing and opens nothing.
  const none = pane(model).callEntry(99);
  await waitFor(() => host.count("thread_call") === 1, "thread_call");
  await host.reply("thread_call", { ordinal: null });
  assert.equal(await none, null);
  assert.equal(host.sentCount("thread_around"), 1);
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["branch-3"]);
  // A message to the opened call shows under it, so the window stays; a
  // message to the Lead goes back to the latest items.
  pane(model).setRoleDraft("Why that test?");
  pane(model).sendMessage(3);
  await host.reply("action", { control: control() });
  assert.equal(host.sentCount("thread_earlier"), 0);
  pane(model).setDraft("Carry on");
  pane(model).sendMessage();
  await host.reply("action", { control: control() });
  assert.equal(host.request("thread_earlier").before_ordinal, null);
});

// A find match far from the loaded pages opens a window around it.
test("a window around a match grows downward a page at a time and gives way to the latest items", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const page = (items: unknown[], more: Record<string, unknown> = {}) =>
    ({ items, deleted: [], total: 9, head_revision: 5, has_earlier: true, queued: [], changes_revision: 0, ...more });
  model.openTask(1);
  await host.reply("open_task", view([], { thread: page([userItem("i", 9, "nine")]) }));
  const around = pane(model).around(4, 40);
  // An earlier page on its way would join above a window it does not belong to.
  pane(model).earlier(40);
  assert.deepEqual([host.request("thread_around").ordinal, host.request("thread_around").count], [4, 40]);
  await host.reply("thread_around", page([userItem("d", 4, "four")], { has_later: true }));
  assert.equal(await around, true);
  await host.reply("thread_earlier", page([userItem("h", 8, "eight")], { has_earlier: false }));
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["d"]);
  assert.equal(pane(model).store.state.historyLoading, false);
  pane(model).later(40);
  pane(model).later(40);
  assert.equal(host.sentCount("thread_later"), 1);
  assert.equal(host.request("thread_later").after_ordinal, 4);
  await host.reply("thread_later", page([userItem("e", 5, "five")], { has_later: true }));
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["d", "e"]);
  const latest = pane(model).latest(40);
  await host.reply("thread_earlier", page([userItem("i", 9, "nine")]));
  assert.equal(await latest, true);
  assert.deepEqual(pane(model).thread.items.map((e) => e.id), ["i"]);
  assert.equal(pane(model).thread.hasLater, false);
  assert.equal(pane(model).thread.toLatest, true);
});

test("showing a task clears its notification at once, hiding the window forgets it, and each open counts", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1)] }));
  const seen = () => shell.calls.filter((c) => c.cmd === "notifications_seen").map((c) => c.args.tasks);
  const homes = host.sentCount("home");
  model.openTask(1);
  assert.deepEqual(seen().at(-1), [1]);
  const first = pane(model).serial;
  await host.reply("open_task", taskView("one"));
  // Opening the shown task again is a new screen at its Lead conversation.
  model.openTask(1);
  assert.equal(pane(model).serial, first + 1);
  await host.reply("open_task", taskView("one"));
  hidden(model);
  assert.deepEqual(seen().at(-1), []);
  assert.equal(host.sentCount("home"), homes, "no Home read was needed");
});

test("approving a team proposal sends the edited team with the proposal's revision", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const coding = { provider: "openai", account: "a", product: "codex", model: "gpt-6.1-sol" };
  await host.reply("open_task", taskView("auto", {
    question: "Team for this task",
    team_proposal: { roles: [
      { role: { id: 7, revision: 2 }, name: "Coding", instructions: "Build", symbol: "code", model: coding,
        effort: { kind: "level", value: "high" }, reason: "Builds the screens" },
      { role: null, name: "Motion", instructions: "Tune timing", symbol: "pen", model: null, effort: null, reason: "Owns timing" },
    ] },
  }));
  assert.equal(pane(model).store.state.control?.team_proposal?.roles[1]?.role, null);
  pane(model).action({ kind: "approveTeam", team: { roles: [
    { proposed: 0, model: coding, effort: { kind: "level", value: "medium" } },
    { proposed: 1, model: coding, effort: { kind: "level", value: "low" } },
  ] } });
  const sent = actionOf(host.request("action"));
  assert.deepEqual([sent.action, sent.revision, sent.workflow_revision], ["approve_team", 7, 3]);
  assert.equal(field(sent, "team", "roles", "1", "proposed"), 1);
  assert.equal(field(sent, "team", "roles", "0", "effort", "value"), "medium");
});

test("a link or menu bar choice opens a known task and ignores an unknown one", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(3)], notification_tasks: [{ id: 3, request: "Task 3", title: null, status: null, limit: null }] }));
  shown(model);
  model.openNotificationTask(99);
  await sleep(0);
  assert.equal(host.count("open_task"), 0);
  assert.equal(model.focused(), null);
  model.openNotificationTask(3);
  await waitFor(() => host.count("open_task") === 1, "open_task");
  assert.equal(model.focused()?.id, 3);
});

test("split view: each pane opens, polls and sends for its own task; the sidebar drives the focused pane", async () => {
  const host = quiet(setup());
  host.auto.close_view = () => ({ closed: true });
  const model = await opened(host, home({ tasks: [task(1), task(2), task(3)] }));
  const seen = () => shell.calls.filter((c) => c.cmd === "notifications_seen").map((c) => c.args.tasks).at(-1);
  const split = () => shell.calls.filter((c) => c.cmd === "set_split").map((c) => c.args.split).at(-1);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const left = pane(model);
  // ⌥-click opens the right pane beside the left one, which keeps its view.
  model.openInSplit(2);
  assert.equal(host.request("open_task").task_id, 2);
  assert.equal(host.sentCount("close_view"), 0);
  await host.reply("open_task", taskView("two"));
  const right = pane(model);
  assert.deepEqual(model.store.state.panes, [left, right]);
  assert.equal(model.store.state.focus, 1);
  assert.equal(split(), true);
  assert.deepEqual(seen(), [1, 2]);
  assert.equal(left.store.state.control?.session, "one");
  assert.equal(model.currentTaskId(), 2);
  model.setScreen("settings");
  assert.equal(model.currentTaskId(), null);
  assert.equal(model.focused(), right);
  model.setScreen("work");
  assert.equal(model.currentTaskId(), 2);
  // Each pane sends to its own task with its own session.
  left.setDraft("to one");
  left.sendMessage();
  // The right pane sends while the left one's message is on its way.
  right.setDraft("to two");
  right.sendMessage();
  assert.equal(host.count("action"), 2);
  const first = host.request("action");
  assert.deepEqual([first.task_id, actionOf(first).session], [1, "one"]);
  await host.reply("action", { control: taskView("one").control });
  const second = host.request("action");
  assert.deepEqual([second.task_id, actionOf(second).session], [2, "two"]);
  await host.reply("action", { control: taskView("two").control });
  assert.equal(left.store.state.draft, "");
  assert.equal(right.store.state.draft, "");
  // Opening the other pane's task focuses it; another task replaces the focused pane.
  model.openTask(1);
  assert.equal(model.store.state.focus, 0);
  assert.equal(host.count("open_task"), 0);
  // The left pane shows task 3 and the core closes task 1's view.
  model.openTask(3);
  assert.equal(host.request("open_task").task_id, 3);
  await waitFor(() => host.sentCount("close_view") === 1, "close_view");
  await host.reply("open_task", taskView("three"));
  assert.deepEqual(model.store.state.panes.map((p) => p.id), [3, 2]);
  // Closing a pane closes its view in the core; the other takes the window.
  model.closePane(0);
  await waitFor(() => host.sentCount("close_view") === 2, "close_view");
  assert.deepEqual(model.store.state.panes, [right]);
  assert.equal(model.focused()?.id, 2);
  assert.equal(split(), false);
});

test("returning from Settings or Teams reuses either open pane and its draft", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1), task(2)] }));
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const left = pane(model);
  left.openRole("branch-7");
  left.setRoleDraft("Still editing");
  model.openInSplit(2);
  await host.reply("open_task", taskView("two"));
  const right = pane(model);
  showPaneFile(right.panel, { path: "notes.md" });
  model.openSettings("general");
  await model.openListedTask(1);
  assert.equal(model.currentTaskId(), 1);
  assert.equal(model.focused(), left);
  assert.equal(left.panel.state.role, "branch-7");
  assert.equal(left.store.state.roleDraft, "Still editing");
  model.setScreen("teams");
  await model.openListedTask(1);
  assert.equal(model.focused(), left);
  assert.deepEqual(right.panel.state.file, { path: "notes.md" });
  assert.equal(host.sentCount("open_task"), 2);
  assert.equal(host.sentCount("close_view"), 0);
  left.setRoleDraft("");
});

test("split view: a change to one task polls only its pane; a change for every task polls both", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1), task(2)] }));
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  model.openInSplit(2);
  await host.reply("open_task", taskView("two"));
  const polls = () => host.sent.filter((r) => r.op === "poll").map((r) => r.task_id);
  const before = polls().length;
  model.changed({ scopes: Scope.task, tasks: [2] });
  await waitFor(() => host.count("poll") === 1, "the right pane's poll");
  await host.reply("poll", taskView("two"));
  await sleep(150);
  assert.deepEqual(polls().slice(before), [2]);
  model.changed({ scopes: Scope.task, tasks: [9] });
  await sleep(150);
  assert.deepEqual(polls().slice(before), [2]);
  model.changed({ scopes: Scope.task, tasks: null });
  await waitFor(() => host.count("poll") === 2, "both panes' polls");
  assert.deepEqual(polls().slice(before + 1).sort(), [1, 2]);
});

test("a row dropped on a half of the panes opens there, opening or rearranging the split", async () => {
  const host = quiet(setup());
  host.auto.close_view = () => ({ closed: true });
  const model = await opened(host, home({ tasks: [task(1), task(2), task(3)] }));
  const ids = () => model.store.state.panes.map((p) => p.id);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  // The left half of one pane opens the split there; the shown task moves right.
  model.dropTask(2, 0);
  assert.equal(host.request("open_task").task_id, 2);
  await host.reply("open_task", taskView("two"));
  assert.deepEqual(ids(), [2, 1]);
  assert.equal(model.store.state.focus, 0);
  // With two panes, a half's pane shows the dropped task.
  model.dropTask(3, 1);
  assert.equal(host.request("open_task").task_id, 3);
  await waitFor(() => host.sentCount("close_view") === 1, "close_view");
  await host.reply("open_task", taskView("three"));
  assert.deepEqual(ids(), [2, 3]);
  // A task in the other pane trades places, with no new view.
  model.dropTask(2, 1);
  assert.deepEqual(ids(), [3, 2]);
  assert.equal(model.store.state.focus, 1);
  assert.equal(host.count("open_task"), 0);
  // Its own half only takes the focus.
  model.dropTask(3, 0);
  assert.deepEqual(ids(), [3, 2]);
  assert.equal(model.store.state.focus, 0);
});

test("the drop side is the half of the panes under the pointer", async () => {
  const { dropSide } = await import("../src/screens/rowDrag");
  const panes = { left: 240, top: 10, width: 1000, height: 700 };
  assert.equal(dropSide(panes, 300, 300), 0);
  assert.equal(dropSide(panes, 1100, 300), 1);
  assert.equal(dropSide(panes, 100, 300), null, "the sidebar is no drop target");
  assert.equal(dropSide(panes, 600, 800), null);
});

test("a cited call the loaded window does not hold puts the reader back at once", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const page = (items: unknown[], more: Record<string, unknown> = {}) =>
    ({ items, deleted: [], total: 90, head_revision: 5, has_earlier: true, queued: [], changes_revision: 0, ...more });
  model.openTask(1);
  await host.reply("open_task", view([], { thread: page([userItem("r", 60, "reading")]) }));
  pane(model).readPlace = () => ({ following: false, id: "r", ordinal: 60, offset: 4 });
  const entry = pane(model).callEntry(3);
  await host.reply("thread_call", { ordinal: 4 });
  await host.reply("thread_around", page([userItem("x", 4, "not the call")], { has_later: true }));
  assert.equal(await entry, null);
  assert.equal(host.request("thread_around").ordinal, 60);
  await host.reply("thread_around", page([userItem("r", 60, "reading")], { has_later: true }));
  assert.deepEqual(pane(model).thread.returnTo, { following: false, id: "r", ordinal: 60, offset: 4 });
});

test("a role line in the sidebar opens its task with that call's tab once the thread loads", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const page = (items: unknown[]) =>
    ({ items, deleted: [], total: 1, head_revision: 5, has_earlier: false, queued: [], changes_revision: 0 });
  const call = { id: "branch-3", ordinal: 0, revision: 1, value: { branch: { _0: {
    attemptID: 3, title: "", role: "Coding", symbol: "code", model: "m", provider: "p", state: "now", redo: 0, blocks: [] } } },
  summary_text: null, render: { activity: [], work: {}, files: [], streaming: false } };
  model.openTaskCall(1, 3);
  assert.equal(pane(model).panel.state.role, null);
  await host.reply("open_task", view([], { thread: page([call]) }));
  await waitFor(() => pane(model).panel.state.role === "branch-3", "role tab");
  assert.deepEqual([pane(model).panel.state.open, pane(model).panel.state.tab], [true, "role"]);
});

test("a role's model changed for this task and a team switch reread the team's models", async () => {
  const host = setup();
  Object.assign(host.auto, { diff: () => changes(""), home: () => home(), storage: () => storage() });
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("team"));
  await host.reply("task_execution", execution("T", [{ id: "writing", name: "Writing" }]));
  const sol = { provider: "openai", account: "a", product: "codex", model: "gpt-6-sol" };
  pane(model).setRoleModel("writing", sol, { kind: "level", value: "high" });
  const change = host.request("set_task_role_model") as Record<string, unknown>;
  assert.deepEqual([change.task_id, change.session, change.role], [1, "team", "writing"]);
  assert.equal(field(change, "model", "model"), "gpt-6-sol");
  assert.equal(field(change, "effort", "value"), "high");
  await host.reply("set_task_role_model", null);
  // The task's next calls changed without a new pinned crew: the Team tab reads them again.
  await host.reply("poll", taskView("team", { model_change: 4 }));
  await waitFor(() => host.count("task_execution") === 1, "the team's models read again");
  await host.reply("task_execution", execution("T", [{ id: "writing", name: "Writing" }]));
  pane(model).switchTeam({ id: 2, revision: 1 });
  const sent = actionOf(host.request("action"));
  assert.deepEqual([sent.action, sent.session], ["switch_team", "team"]);
  assert.deepEqual(sent.team, { id: 2, revision: 1 });
});

test("a batch archive reads Home once and reloads older tasks from its new cursor", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(7), task(6), task(5)], next_before: 5 }));
  model.loadOlderTasks();
  await host.reply("older_tasks", { tasks: [task(4), task(3), task(2)], next_before: 2 });
  host.auto.home = () => home({ tasks: [task(4), task(3), task(2)], next_before: 2 });
  model.archiveTasks([7, 6, 5]);
  for (let i = 0; i < 3; i++) {
    assert.equal(host.sentCount("home"), 0);
    await host.reply("archive_task", { archived: true });
  }
  await waitFor(() => host.sentCount("older_tasks") === 2, "reload older tasks");
  assert.equal(host.request("older_tasks").before, 2);
  await host.reply("older_tasks", { tasks: [task(1)], next_before: null });
  assert.deepEqual(model.taskRows().map((row) => row.id), [4, 3, 2, 1]);
  assert.equal(host.sentCount("home"), 1);
  assert.equal(host.sentCount("archive"), 0);
});

test("a partial archive updates Home and offers Undo only for the tasks that moved", async () => {
  const host = quiet(setup());
  host.auto.archive = () => ({ tasks: [task(1)], archived_ms: {} });
  const model = await opened(host, home({ tasks: [task(1), task(2)] }));
  model.rememberTerminal(1);
  model.rememberTerminal(2);
  model.archiveTasks([1, 2]);
  assert.equal(model.store.state.note, null);
  host.auto.home = () => home({ tasks: [task(2)] });
  await host.reply("archive_task", { archived: true });
  assert.equal(host.sentCount("home"), 0);
  await host.fail("archive_task", "Task is busy");
  await waitFor(() => model.taskRows().length === 1, "Home after the failure");
  assert.equal(host.sentCount("home"), 1);
  assert.deepEqual(model.taskRows().map((row) => row.id), [2]);
  assert.deepEqual(model.store.state.note, { kind: "archived", ids: [1], name: "Task 1" });
  assert.equal(model.terminalShown(1), false);
  assert.equal(model.terminalShown(2), true);
  assert.match(model.store.state.error ?? "", /Task is busy/);
});

test("a refused move to Trash keeps the task and never offers Undo", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1)] }));
  model.rememberTerminal(1);
  model.trashTask(1);
  await host.fail("trash_task", "Task is busy");
  assert.equal(model.store.state.note, null);
  assert.equal(model.terminalShown(1), true);
  assert.equal(model.taskRow(1)?.id, 1);
});

test("identical new messages get distinct ids and retry only confirms the original", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const view = taskView("one");
  await host.reply("open_task", view);
  const task = pane(model);
  task.setDraft("yes");
  task.sendMessage();
  const first = actionOf(host.request("action")).message_id;
  await host.fail("action", "Host failed");
  assert.equal(task.store.state.outgoing[0]?.failure?.uncertain, false);
  task.setDraft("yes");
  task.sendMessage();
  assert.notEqual(actionOf(host.request("action")).message_id, first);
  task.setDraft("yes");
  await host.reply("action", { control: view.control });
  await waitFor(() => task.store.state.outgoing[0]?.id === first, "original receipt");
  task.retryOutgoing(task.store.state.outgoing[0]!.id);
  assert.equal(actionOf(host.request("action")).message_id, first);
  await host.reply("action", { control: view.control });
  assert.equal(task.store.state.draft, "yes");
});

test("an attachment lookup reserves the send and a failed lookup releases it", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(2);
  await host.reply("open_task", taskView("two"));
  model.attach("/item", 2);
  await host.reply("import_attachment", { id: "a", task_id: 2, name: "item", path: "/item", bytes: 10, sha256: "0" });
  const task = pane(model);
  task.setDraft("read");
  task.sendMessage();
  task.sendMessage();
  assert.equal(host.count("attachment_input"), 1);
  assert.equal(host.request("attachment_input").for_send, true);
  await host.fail("attachment_input", "missing file");
  assert.equal(task.store.state.draft, "read");
  assert.equal(task.store.state.attachments.length, 1);
  task.sendMessage();
  task.sendMessage();
  task.setDraft("next");
  await host.reply("attachment_input", { text: "\n\nAttached files (saved local copies):\n[]" });
  await host.reply("action", { control: taskView("two").control });
  assert.equal(host.count("attachment_input"), 0);
  assert.equal(host.sentCount("action"), 1);
  assert.equal(task.store.state.draft, "next");
  assert.equal(task.store.state.attachments.length, 0);
});

test("attachment retries keep the ID and a stale question restores the files and readable draft", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(2);
  await host.reply("open_task", taskView("two"));
  model.attach("/item", 2);
  await host.reply("import_attachment", { id: "a", task_id: 2, name: "item", path: "/item", bytes: 10, sha256: "0" });
  const task = pane(model);
  task.setDraft("read");
  task.sendMessage();
  await host.reply("attachment_input", { text: "\n\nAttached files (saved local copies):\n[]" });
  const id = field(host.request("action"), "action", "message_id");
  task.setDraft("next");
  await host.fail("action", "offline");
  task.retryOutgoing(task.store.state.outgoing[0]!.id);
  assert.equal(field(host.request("action"), "action", "message_id"), id);
  assert.equal(host.sentCount("attachment_input"), 1);
  await host.fail("action", "Question changed before receipt", { staleQuestion: true });
  assert.equal(task.store.state.draft, "read\n\nnext");
  assert.equal(task.store.state.attachments[0]?.id, "a");
  assert.equal(task.store.state.outgoing.length, 0);
});

test("an attachment started before Trash cannot return after Undo or replace a new copy", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.attach("/old", 1, true);
  model.trashTask(1);
  await host.reply("trash_task", home());
  model.restoreTask(1);
  await host.reply("restore_task", home({ tasks: [task(1)] }));
  assert.equal(model.store.state.importing.includes(1), false);
  assert.equal(model.store.state.importing.length, 1, "shutdown still waits for cleanup");
  model.attach("/new", 1);
  const file = (id: string) => ({ id, task_id: 1, name: id, path: "/" + id, bytes: 1, sha256: "0" });
  await host.reply("import_attachment", file("old"));
  assert.ok(shell.calls.some(c => c.cmd === "discard_pasted" && c.args.path === "/old"));
  assert.equal(host.request("discard_task_draft_attachment").id, "old");
  await host.reply("discard_task_draft_attachment", {});
  assert.deepEqual(model.store.state.importing, [1]);
  assert.deepEqual(model.drafts.attachments(1), []);
  assert.deepEqual(model.store.state.drafted, []);
  await host.reply("import_attachment", file("new"));
  assert.deepEqual(model.drafts.attachments(1).map(a => a.id), ["new"]);
  assert.deepEqual(model.store.state.importing, []);
});

function trashCursor(task_id: number, deleted_ms = 1) {
  return { task_id, deleted_ms };
}

test("Trash search can advance to a higher task ID deleted earlier", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openSettings("archive");
  model.refreshTrash();
  await host.reply("trash", { tasks: [{ ...trashRow(2), deleted_ms: 3 }], next_before: trashCursor(2, 3) });
  model.olderTrash();
  await host.reply("trash", { tasks: [{ ...trashRow(9), deleted_ms: 2 }], next_before: trashCursor(9, 2) });
  assert.deepEqual(host.request("trash").before, trashCursor(9, 2));
  await host.reply("trash", { tasks: [trashRow(1)], next_before: null });
  assert.deepEqual(model.store.state.trash?.tasks.map(row => row.task.id), [2, 9, 1]);
  assert.equal(model.store.state.trash?.browseCount, 1);
});

function trashRow(id: number) {
  return {
    task: { id, request: "Task" }, project: "/demo", no_folder: false, deleted_ms: 1, expires_ms: 2, purging: false,
  };
}

test("Trash rejects repeated or newer cursors before publishing or following a page", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openSettings("archive");
  const first = { tasks: [trashRow(3)], next_before: trashCursor(3) };
  model.refreshTrash();
  await host.reply("trash", first);
  model.refreshTrash(trashCursor(3));
  await host.reply("trash", first);
  assert.equal(model.store.state.trash?.tasks.length, 1);
  model.store.state.trashRead?.retry?.();
  await host.reply("trash", { tasks: [trashRow(2)], next_before: trashCursor(2) });
  model.refreshTrash();
  await host.reply("trash", first);
  await host.reply("trash", { tasks: [trashRow(4)], next_before: trashCursor(4) });
  assert.equal(host.sentCount("trash"), 5);
  assert.ok(model.store.state.trashRead?.retry);
  assert.deepEqual(model.store.state.trash?.tasks.map(row => row.task.id), [3, 2]);
  model.refreshTrash();
  await host.reply("trash", { tasks: [trashRow(3), trashRow(2)], next_before: trashCursor(2) });
  model.olderTrash();
  await host.reply("trash", first);
  assert.ok(model.store.state.trashRead?.retry);
  assert.equal(model.store.state.trash?.browseCount, undefined);
});

test("restoring from Trash preserves older rows through the next refresh", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openSettings("archive");
  const ids = () => model.store.state.trash?.tasks.map(row => row.task.id);
  model.refreshTrash();
  await host.reply("trash", { tasks: [trashRow(4), trashRow(3)], next_before: trashCursor(3) });
  model.refreshTrash(trashCursor(3));
  await host.reply("trash", { tasks: [trashRow(2), trashRow(1)], next_before: null });
  model.restoreTask(2);
  await host.reply("restore_task", home({ tasks: [task(2)] }));
  assert.deepEqual(ids(), [4, 3, 1]);
  assert.equal(host.sentCount("trash"), 2, "restore does not reread all pages");
  model.refreshTrash();
  await host.reply("trash", { tasks: [trashRow(4), trashRow(3)], next_before: trashCursor(3) });
  assert.deepEqual(ids(), [4, 3, 1]);
  assert.deepEqual(host.request("trash").before, trashCursor(3));
  await host.reply("trash", { tasks: [trashRow(1)], next_before: null });
  assert.deepEqual(ids(), [4, 3, 1]);
});

test("permanent deletion keeps older Trash rows and reuses the returned first page", async () => {
  const host = quiet(setup());
  const heard: string[] = [];
  const model = await opened(host, home(), text => heard.push(text));
  model.openSettings("archive");
  const ids = () => model.store.state.trash?.tasks.map(row => row.task.id);
  model.refreshTrash();
  await host.reply("trash", { tasks: [trashRow(4), trashRow(3)], next_before: trashCursor(3) });
  model.refreshTrash(trashCursor(3));
  await host.reply("trash", { tasks: [trashRow(2), trashRow(1)], next_before: null });
  model.setNote({ kind: "trashed", ids: [2], name: "Two" });
  model.deleteTrashed(2);
  await host.reply("delete_trashed", { tasks: [trashRow(4), trashRow(3)], next_before: trashCursor(3) });
  assert.equal(heard.at(-1), "Deleting task permanently");
  assert.equal(model.store.state.note, null);
  assert.deepEqual(ids(), [4, 3, 2, 1]);
  assert.deepEqual(host.request("trash").before, trashCursor(3));
  await host.reply("trash", { tasks: [{ ...trashRow(2), purging: true }, trashRow(1)], next_before: null });
  assert.equal(model.store.state.trash?.tasks[2]?.purging, true);
  assert.deepEqual(ids(), [4, 3, 2, 1]);
  model.deleteTrashed();
  await host.reply("delete_trashed", { tasks: [], next_before: null });
  assert.equal(heard.at(-1), "Emptying Trash");
  assert.deepEqual(ids(), []);
});

test("a pending Trash refresh cannot return a restored row, and an empty page fills again", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openSettings("archive");
  model.refreshTrash();
  await host.reply("trash", { tasks: [trashRow(2)], next_before: trashCursor(2) });
  model.refreshTrash();
  model.restoreTask(2);
  await host.reply("restore_task", home({ tasks: [task(2)] }));
  await host.reply("trash", { tasks: [trashRow(2)], next_before: trashCursor(2) });
  assert.equal(model.store.state.trash?.tasks.length, 0);
  await host.reply("trash", { tasks: [trashRow(1)], next_before: null });
  assert.equal(model.store.state.trash?.tasks[0]?.task.id, 1);
});

test("recover only this task’s saved files and keep typing during the read", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(2);
  await host.reply("open_task", taskView("task-two"));
  const task = pane(model);
  const file = { name: "notes", path: "/data/notes" };
  const record = { ...file, id: "a", task_id: 2, bytes: 8, sha256: "abc" };
  const first = task.restoreMessage("before", [file]);
  assert.equal(host.request("recover_attachments").task_id, 2);
  task.setDraft("new");
  await host.reply("recover_attachments", [record]);
  assert.equal(await first, false);
  assert.equal(task.store.state.draft, "new");
  task.setDraft("");
  const concurrent = task.restoreMessage("before", [file]);
  model.attach("/other", 2);
  await host.reply("recover_attachments", [record]);
  assert.equal(await concurrent, false);
  assert.equal(await task.restoreMessage("before", []), false);
  await host.fail("import_attachment", "Copy cancelled");
  const missing = task.restoreMessage("before", [file]);
  await host.fail("recover_attachments", "Missing file");
  assert.equal(await missing, false);
  assert.equal(task.store.state.draft, "");
  const restored = task.restoreMessage("", [file]);
  await host.reply("recover_attachments", [record]);
  assert.equal(await restored, true);
  assert.deepEqual(task.store.state.attachments, [{ ...file, id: "a" }]);
  assert.equal(host.count("action"), 0);
});

test("attachment preparation keeps the question visible when Send was pressed", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", withQuestion("one", "First", 3));
  const task = pane(model);
  model.attach("/item", 1);
  await host.reply("import_attachment", { id: "a", task_id: 1, name: "item", path: "/item", bytes: 10, sha256: "0" });
  task.setDraft("yes");
  task.poll();
  task.sendMessage();
  await host.reply("poll", withQuestion("one", "Second", 4));
  await host.reply("attachment_input", { text: " files" });
  assert.equal(actionOf(host.request("action")).reply_to, 3);
  await host.fail("action", "Question changed", { staleQuestion: true });
  assert.equal(task.store.state.draft, "yes");
  assert.equal(task.store.state.attachments[0]?.id, "a");
});

test("a queued edit follows its task, including a late save confirmation", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const first = view([], { thread: { items: [], deleted: [], total: 0, head_revision: 1, has_earlier: false, changes_revision: 0,
    queued: [{ message_id: 7, state: "pending", text: "before", editable: true }] } });
  const reopen = async () => {
    model.openTask(2);
    await host.reply("open_task", taskView("two"));
    model.openTask(1);
    await host.reply("open_task", first);
  };
  model.openTask(1);
  await host.reply("open_task", first);
  pane(model).editQueued(pane(model).store.state.queued[0]!, "after");
  await reopen();
  assert.equal(pane(model).store.state.queueEdit?.text, "after");
  pane(model).saveQueued();
  await reopen();
  await host.reply("action", { control: control() });
  assert.equal(pane(model).store.state.queueEdit, null);
});

test("a reopened pane reflects the original send without guessing its outcome", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  for (const result of ["success", "failure"]) {
    pane(model).setDraft(result);
    pane(model).sendMessage();
    model.openTask(2);
    await host.reply("open_task", taskView("two"));
    model.openTask(1);
    await host.reply("open_task", taskView("again"));
    assert.equal(pane(model).store.state.outgoing[0]?.failure, undefined);
    if (result === "success") {
      await host.reply("action", { control: taskView("one").control });
      assert.equal(pane(model).store.state.outgoing.length, 0);
    } else {
      await host.fail("action", "Not accepted");
      assert.equal(pane(model).store.state.outgoing[0]?.failure?.error, "Not accepted");
    }
    assert.equal(pane(model).store.state.control?.session, "again");
  }
  assert.equal(host.sentCount("action"), 2);
});

test("the final UTF-8 size is checked before creating a receipt or saving a queued edit", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const first = taskView("one", { message_limit_bytes: 6 });
  await host.reply("open_task", { ...first, thread: { items: [], deleted: [], total: 0, head_revision: 1, has_earlier: false, changes_revision: 0,
    queued: [{ message_id: 7, state: "pending", text: "a", expected_text: "a!", editable: true }] } });
  const task = pane(model);
  task.setDraft("한글!");
  task.sendMessage();
  assert.match(task.store.state.error!, /1 byte over/);
  assert.equal(task.store.state.draft, "한글!");
  assert.equal(task.store.state.outgoing.length, 0);
  task.editQueued(task.store.state.queued[0]!, "한글");
  task.saveQueued();
  assert.equal(task.store.state.queueEdit?.text, "한글");
  model.attach("/item", 1);
  await host.reply("import_attachment", { id: "a", task_id: 1, name: "item", path: "/item", bytes: 10, sha256: "0" });
  task.setDraft("한글");
  task.sendMessage();
  await host.reply("attachment_input", { text: "!" });
  assert.equal(host.sentCount("action"), 0);
  assert.equal(task.store.state.attachments.length, 1);
  assert.equal(task.store.state.draft, "한글");
});

test("restoring an archived task refreshes Archive without reopening it in Home", async () => {
  const host = quiet(setup());
  const heard: string[] = [];
  const model = await opened(host, home(), text => heard.push(text));
  model.openSettings("archive");
  model.refreshArchive();
  await host.reply("archive", { tasks: [task(5, { title: "Review" })], archived_ms: { 5: 100 } });
  model.trashTask(5);
  assert.equal(model.store.state.note, null);
  await host.reply("trash_task", home());
  assert.deepEqual(model.store.state.note, { kind: "trashed", ids: [5], name: "Review" });
  await host.reply("archive", { tasks: [], archived_ms: {} });
  await host.reply("trash", { tasks: [trashRow(5)], next_before: null });
  model.restoreTask(5);
  await host.reply("restore_task", home());
  assert.equal(heard.at(-1), "Restored task from Trash");
  assert.equal(host.count("archive"), 1);
  await host.reply("archive", { tasks: [task(5)], archived_ms: { 5: 100 } });
  assert.deepEqual(model.store.state.archive?.tasks.map(row => row.id), [5]);
  assert.equal(model.store.state.trash?.tasks.length, 0);
  assert.equal(model.taskRow(5), undefined);
  assert.equal(model.store.state.note, null);
});

test("partial unarchive leaves Undo only for the tasks still archived", async () => {
  const host = quiet(setup());
  const heard: string[] = [];
  const model = await opened(host, home(), text => heard.push(text));
  model.setNote({ kind: "archived", ids: [1, 2, 3], name: "3 tasks" });
  model.archiveTasks([1, 2, 3], false);
  await host.reply("archive_task", { archived: false });
  await host.fail("archive_task", "Unavailable");
  assert.equal(heard.at(-1), "Unarchived 1 task");
  assert.deepEqual(model.store.state.note, { kind: "archived", ids: [2, 3], name: "2 tasks" });
});

test("a reopened role shows only the new draft after the original send completes", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  pane(model).openRole("branch-7");
  pane(model).setRoleDraft("first");
  pane(model).sendMessage(7);
  model.openTask(2);
  model.openTask(1);
  await host.reply("action", { control: taskView("one").control });
  await host.reply("open_task", taskView("two"));
  await host.reply("open_task", taskView("one"));
  const task = pane(model);
  task.openRole("branch-7");
  assert.deepEqual(task.store.state.roleDraftEntries, []);
  assert.equal(task.store.state.roleDraft, "");
  model.drafts.rememberRole(1, "branch-7", "new");
  assert.deepEqual(task.store.state.roleDraftEntries, ["branch-7"]);
  assert.equal(task.store.state.roleDraft, "new");
});

test("an open chat keeps its role and folder when pushed off Home and when pages reload", async () => {
  const host = quiet(setup());
  delete host.auto.home;
  const alone = { id: "r", name: "Coding", symbol: "code" };
  const chat = task(5, { alone, no_folder: true });
  const page = (tasks: Record<string, unknown>[], next: number, ids: number[]) => home({
    tasks, next_before: next, notification_tasks: ids.map(id => ({ id, request: "Task " + id })),
  });
  const model = await opened(host, page([task(8), chat], 5, [8, 5, 4]));
  model.openTask(5);
  await host.reply("open_task", taskView("chat"));
  model.refreshHome();
  await host.reply("home", page([task(9), task(8)], 8, [9, 8, 5, 4]));
  assert.ok(model.isBare(5));
  model.trashTask(8);
  await host.reply("trash_task", page([task(9), task(7)], 7, [9, 7, 5, 4]));
  assert.equal(model.currentTaskId(), 5);
  assert.deepEqual(model.aloneRole(5), alone);
  assert.ok(model.isBare(5));
  assert.equal(host.count("older_tasks"), 0);
  model.loadOlderTasks();
  assert.equal(host.request("older_tasks").before, 7);
  await host.reply("older_tasks", { tasks: [chat, task(4)], next_before: null });
  assert.deepEqual(model.taskRows().map(r => r.id), [9, 7, 5, 4]);
});

test("removing a background pane keeps Settings and Teams on screen", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1), task(2)] }));
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  model.openInSplit(2);
  await host.reply("open_task", taskView("two"));
  model.openSettings("archive");
  model.trashTask(1);
  await host.reply("trash_task", home({ tasks: [task(2)] }));
  assert.equal(model.store.state.screen, "settings");
  assert.equal(model.store.state.settingsSection, "archive");
  assert.equal(model.focused()?.id, 2);
  model.setScreen("teams");
  model.archiveTasks([2]);
  await host.reply("archive_task", { archived: true });
  await waitFor(() => !model.focused(), "archive the remaining pane");
  assert.equal(model.store.state.screen, "teams");
});

test("a find move to a loaded item supersedes a pending window without another read", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([userItem("u", 9, "latest")]));
  const task = pane(model);
  let selected = "old";
  const pending = task.around(4, 40, () => selected === "old");
  selected = "u";
  await host.reply("thread_around", { items: [userItem("old", 4, "old")], deleted: [], total: 9,
    head_revision: 5, has_earlier: true, has_later: true, queued: [], changes_revision: 0 });
  assert.equal(await pending, false);
  assert.deepEqual(task.thread.items.map(item => item.id), ["u"]);
});

test("paging Trash cannot replace a refresh or start a second copy of the same page", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openSettings("archive");
  const first = { tasks: [trashRow(3)], next_before: trashCursor(3) };
  model.refreshTrash();
  await host.reply("trash", first);
  model.refreshTrash();
  model.refreshTrash(first.next_before);
  assert.equal(host.count("trash"), 1);
  await host.reply("trash", { ...first, tasks: [{ ...trashRow(3), purging: true }] });
  model.refreshTrash(first.next_before);
  model.refreshTrash(first.next_before);
  assert.equal(host.count("trash"), 1);
  await host.reply("trash", { tasks: [trashRow(2)], next_before: null });
  assert.deepEqual(model.store.state.trash?.tasks.map(row => row.purging), [true, false]);
});

test("a drop lists each failed file and keeps the draft and successful copies", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.setNewRequest("Keep the text");
  model.attach(["/one", "/two", "/three"], "new", false);
  await host.fail("import_attachment", "file missing");
  await host.reply("import_attachment", { id: "b", name: "two", path: "/two", bytes: 1, sha256: "0" });
  await host.fail("import_attachment", "folder");
  assert.match(model.store.state.error ?? "", /one.*file missing[\s\S]*three.*folder/);
  assert.equal(model.store.state.newRequest, "Keep the text");
  assert.deepEqual(model.store.state.newAttachments.map(a => a.name), ["two"]);
});

test("removing an unsent chip requests only that task's saved copy once", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(2);
  await host.reply("open_task", taskView("two"));
  model.attach("/item", 2);
  await host.reply("import_attachment", { id: "a", task_id: 2, name: "item", path: "/item", bytes: 10, sha256: "0" });
  pane(model).removeAttachment("a");
  pane(model).removeAttachment("a");
  assert.equal(host.count("discard_task_draft_attachment"), 1);
  assert.equal(host.request("discard_task_draft_attachment").task_id, 2);
  assert.equal(host.request("discard_task_draft_attachment").id, "a");
  await host.reply("discard_task_draft_attachment", {});
  assert.deepEqual(model.drafts.attachments(2), []);
});

test("sending to the Lead supersedes a pending find even when the latest page is still loaded", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([userItem("latest", 9, "Latest")]));
  const task = pane(model);
  const jump = task.around(4);
  task.setDraft("Continue");
  task.sendMessage();
  await host.reply("action", { control: control() });
  await host.reply("thread_around", { items: [userItem("old", 4, "Earlier")], deleted: [], total: 9,
    head_revision: 5, has_earlier: true, has_later: true, queued: [], changes_revision: 0 });
  assert.equal(await jump, false);
  assert.equal(host.sentCount("thread_earlier"), 0);
  assert.equal(task.thread.hasLater, false);
  assert.ok(task.thread.entries.has("latest"));
  assert.equal(task.thread.toLatest, true);
});

test("late page errors neither replace the new window’s error nor clear its loading state", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const page = (ordinal: number) => ({ items: [userItem(String(ordinal), ordinal, "Item")], deleted: [], total: 9,
    head_revision: 5, has_earlier: true, has_later: ordinal < 9, queued: [], changes_revision: 0 });
  model.openTask(1);
  await host.reply("open_task", view([], { thread: page(9) }));
  const task = pane(model);
  task.earlier();
  const jump = task.around(4);
  await host.reply("thread_around", page(4));
  await jump;
  assert.equal(task.store.state.historyLoading, false);
  task.earlier();
  await host.fail("thread_earlier", "Old page");
  assert.equal(task.store.state.error, null);
  assert.equal(task.store.state.historyLoading, true);
  await host.fail("thread_earlier", "Current page");
  assert.equal(task.store.state.error, "Current page");
  assert.equal(task.store.state.historyLoading, false);
  task.later();
  const latest = task.latest();
  await host.reply("thread_earlier", page(9));
  await latest;
  await host.fail("thread_later", "Old window");
  assert.equal(task.store.state.error, "Current page");
});

test("a Trash refresh replaces overlapping search pages without moving the browsing boundary", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openSettings("archive");
  const ids = () => model.store.state.trash?.tasks.map(row => row.task.id);
  model.refreshTrash();
  await host.reply("trash", { tasks: [trashRow(4)], next_before: trashCursor(4) });
  model.olderTrash();
  await host.reply("trash", { tasks: [trashRow(3), trashRow(2), trashRow(1)], next_before: null });
  model.refreshTrash();
  await host.reply("trash", { tasks: [trashRow(4), trashRow(3)], next_before: trashCursor(3) });
  assert.deepEqual(ids(), [4, 3, 2, 1]);
  await host.reply("trash", { tasks: [trashRow(2)], next_before: trashCursor(2) });
  assert.deepEqual(ids(), [4, 3, 2, 1]);
  model.restoreTask(3);
  await host.reply("restore_task", home({ tasks: [task(3)] }));
  assert.deepEqual(ids(), [4, 2, 1]);
  model.clearTrashResults();
  await host.reply("trash", { tasks: [trashRow(1)], next_before: null });
  assert.deepEqual(ids(), [4]);
  assert.deepEqual(model.store.state.trash?.next_before, trashCursor(3));
});
