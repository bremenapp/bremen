// The open task, its messages and actions.
import assert from "node:assert/strict";
import { test } from "node:test";
import { control, execution, field, home, sleep, storage, task, userItem, view, waitFor } from "./support/shell";
import { AppModel, changes, hidden, opened, quiet, setup, shell, shown, taskView, track, usageReport } from "./support/app";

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
  assert.equal(model.store.state.connected, false);
  assert.equal(model.store.state.busy, true);
  await host.reply("open_task", taskView("fresh"));
  assert.equal(model.store.state.connected, true);
  assert.equal(model.store.state.control?.session, "fresh");
  // A poll that returns after the user moved on is dropped with its report.
  model.poll();
  model.openTask(2);
  await host.reply("poll", taskView("old-poll", {}, { report: usageReport(99) }));
  assert.equal(model.store.state.connected, false);
  assert.equal(model.store.state.report, null);
  await host.reply("open_task", taskView("task-two"));
  assert.equal(model.store.state.control?.session, "task-two");
});

test("a failed send keeps the draft and retries with the same message ID; newer typing survives", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(2);
  await host.reply("open_task", taskView("task-two"));
  model.setDraft("follow up");
  model.sendMessage();
  const first = actionOf(host.request("action"));
  await host.fail("action", "temporary failure");
  assert.equal(model.store.state.draft, "follow up");
  model.sendMessage();
  assert.equal(actionOf(host.request("action")).message_id, first.message_id);
  model.setDraft("new unsent input");
  await host.reply("action", { control: taskView("task-two").control });
  assert.equal(model.store.state.draft, "new unsent input");
});

test("Run carries the session, revision and workflow revision the screen last read", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(2);
  await host.reply("open_task", taskView("task-two"));
  model.action({ kind: "run" });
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
  assert.equal(model.store.state.control?.limit_question?.role, "writing");
  // The card names the role from the task's pinned crew, even before it has run.
  await host.reply("task_execution", execution("T", [{ id: "writing", name: "Writing" }]));
  assert.equal(model.roleLabel("writing").name, "Writing");
  assert.equal(model.store.state.control?.question, null);
  model.setDraft("기다리기");
  model.sendMessage();
  const message = actionOf(host.request("action"));
  assert.deepEqual([message.action, message.reply_to], ["message", 3]);
  await host.fail("action", "local fixture response");
  const other = { provider: "openai", account: "a", product: "codex", model: "gpt-6-astra" };
  model.action({ kind: "answerLimit", choice: { choice: "switch", model: other, effort: { kind: "level", value: "medium" } } });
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
  model.setDraft("멈추기");
  model.sendMessage();
  const first = actionOf(host.request("action"));
  assert.equal(first.reply_to, undefined);
  await host.fail("action", "Database is locked");
  const question = withQuestion("one", "Usage limit question", 5);
  model.poll();
  await host.reply("poll", question);
  model.sendMessage();
  const retry = actionOf(host.request("action"));
  assert.equal(retry.message_id, first.message_id);
  assert.equal(retry.reply_to, undefined);
  await host.fail("action", "Question appeared before receipt", { staleQuestion: true });
  await host.reply("poll", question);
  assert.equal(model.store.state.draft, "멈추기");
  assert.equal(host.count("action"), 0);
  model.sendMessage();
  const rebound = actionOf(host.request("action"));
  assert.notEqual(rebound.message_id, first.message_id);
  assert.equal(rebound.reply_to, 5);
  await host.reply("action", { control: taskView("one").control });
  await host.reply("poll", taskView("one"));
  assert.equal(model.store.state.draft, "");
});

test("an answer's receipt survives a changed question and another task's send", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", withQuestion("one", "First question", 3));
  model.setDraft("yes");
  model.sendMessage();
  const first = actionOf(host.request("action"));
  await host.fail("action", "Snapshot failed after the answer was saved");
  model.poll();
  await host.reply("poll", withQuestion("one", null, 4));
  // Sending in another task must not discard this task's ambiguous receipt.
  model.openTask(2);
  await host.reply("open_task", taskView("two"));
  model.setDraft("another task");
  model.sendMessage();
  await host.reply("action", { control: taskView("two").control });
  await host.reply("poll", taskView("two"));
  model.openTask(1);
  await host.reply("open_task", withQuestion("one", null, 4));
  assert.equal(model.store.state.draft, "yes");
  model.sendMessage();
  const retry = actionOf(host.request("action"));
  assert.equal(retry.message_id, first.message_id);
  assert.equal(retry.reply_to, 3);
  await host.reply("action", { control: withQuestion("one", null, 4).control });
  await host.reply("poll", withQuestion("one", "Next question", 5));
  assert.equal(model.store.state.draft, "");

  model.setDraft("yes");
  model.sendMessage();
  const rejected = actionOf(host.request("action"));
  assert.notEqual(rejected.message_id, first.message_id);
  await host.fail("action", "Question changed before receipt", { staleQuestion: true });
  await host.reply("poll", withQuestion("one", "Current question", 6));
  assert.equal(model.store.state.draft, "yes");
  model.sendMessage();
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
  const before = model.store.state.control;
  const items = model.thread.items;
  model.setDraft("keep my input");
  model.poll();
  await host.reply("poll", { ...good, control: control({ session: "must-not-apply" }), thread: { entries: [] } });
  assert.equal(model.store.state.connected, false);
  assert.equal(model.canAct(), false);
  assert.notEqual(model.store.state.error, null);
  assert.equal(model.store.state.control, before);
  assert.equal(model.thread.items, items);
  assert.equal(model.thread.headRevision, 1);
  assert.equal(model.store.state.draft, "keep my input");
  model.action({ kind: "run" });
  model.sendMessage();
  assert.equal(host.count("action"), 0);
  model.openTask(1);
  await host.reply("open_task", good);
  model.sendMessage();
  const receipt = actionOf(host.request("action")).message_id;
  await host.reply("action", { control: {} });
  assert.equal(model.canAct(), false);
  assert.equal(model.store.state.draft, "keep my input");
  model.openTask(1);
  await host.reply("open_task", good);
  model.sendMessage();
  assert.equal(actionOf(host.request("action")).message_id, receipt);
  await host.reply("action", { control: good.control });
  await waitFor(() => host.count("poll") > 0, "poll");
  while (host.count("poll") > 0) await host.reply("poll", good);
  assert.equal(model.store.state.draft, "");
  assert.equal(model.store.state.connected, true);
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
  assert.deepEqual(model.store.state.queued, [{ id: 7, text: "original", editable: true }]);
  model.editQueued(model.store.state.queued[0]!, "edited");
  const edit = actionOf(host.request("action"));
  assert.deepEqual([edit.action, edit.message_id, edit.expected_text, edit.text], ["edit_pending_message", 7, "original", "edited"]);
  await host.reply("action", { control: control() });
  model.deleteQueued(model.store.state.queued[0]!);
  const removal = actionOf(host.request("action"));
  assert.deepEqual([removal.action, removal.expected_text], ["delete_pending_message", "original"]);
  await host.reply("action", { control: control() });
  await host.reply("poll", received("edited", 2));
  assert.equal(model.store.state.queued[0]?.text, "edited");
  model.poll();
  await host.reply("poll", received("", 3, true));
  assert.deepEqual(model.store.state.queued, []);
  assert.equal(model.thread.items.length, 0);
});

test("a poll sends the report revision it holds; an unchanged report keeps the last one", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one", {}, { report: usageReport(10), report_revision: 7 }));
  model.poll();
  assert.equal(host.request("poll").report_revision, 7);
  await host.reply("poll", taskView("one", {}, { report: null, report_revision: 7 }));
  assert.equal(model.store.state.report?.tokens[0]?.tokens.input_tokens, 10);
  model.openTask(2);
  assert.equal(model.store.state.report, null);
  await host.reply("open_task", taskView("two"));
  model.poll();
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
  const draft = model.elicitationDraft(1, prompt);
  draft.values.set("name", { kind: "text", text: "보존할 입력 QA" });
  draft.opened = true;
  model.openTask(2);
  await host.reply("open_task", taskView("other"));
  const other = model.elicitationDraft(2, prompt);
  assert.notEqual(other, draft);
  assert.equal(other.values.size, 0);
  assert.equal(other.opened, false);
  model.openTask(1);
  await host.reply("open_task", asking);
  assert.equal(model.elicitationDraft(1, prompt), draft);
  assert.deepEqual(draft.values.get("name"), { kind: "text", text: "보존할 입력 QA" });
  const typed = { name: "Bremen" };
  model.action({ kind: "respondElicitation", decision: "decline", content: typed });
  const declined = actionOf(host.request("action"));
  assert.deepEqual([declined.action, declined.request_id, declined.decision], ["respond_elicitation", 9, "decline"]);
  assert.equal(declined.content, undefined);
  await host.fail("action", "local fixture response");
  model.action({ kind: "respondElicitation", decision: "accept", content: typed });
  const accepted = actionOf(host.request("action"));
  assert.equal(accepted.decision, "accept");
  assert.deepEqual(accepted.content, typed);
  await host.fail("action", "retryable transport failure");
  assert.equal(model.elicitationDraft(1, prompt), draft);
  // Once the prompt is gone, its draft goes too.
  model.poll();
  await host.reply("poll", taskView("finished"));
  assert.notEqual(model.elicitationDraft(1, prompt), draft);
});

test("trashing the open task while hidden clears it, its draft and its form; restore opens nothing", async () => {
  const host = quiet(setup());
  host.auto.trash = () => ({ tasks: [], next_before: null });
  host.auto.archive = () => ({ tasks: [], next_before: null });
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  model.setDraft("unsent");
  const prompt = { id: 9, kind: "mcp_elicitation", detail: {} };
  const form = model.elicitationDraft(1, prompt);
  form.values.set("name", { kind: "text", text: "discard on trash" });
  model.trashTask(1);
  hidden(model);
  await host.reply("trash_task", home());
  assert.equal(model.store.state.selected, null);
  assert.equal(model.store.state.draft, "");
  assert.equal(model.store.state.connected, false);
  assert.notEqual(model.elicitationDraft(1, prompt), form);
  shown(model);
  assert.equal(host.count("open_task"), 0);
  model.restoreTask(1);
  await host.reply("restore_task", home({ tasks: [task(1, { request: "Restored" })] }));
  assert.equal(model.store.state.selected, null);
  assert.equal(host.count("action"), 0);
  assert.equal(host.count("open_task"), 0);
});

test("the thread shows before the task's crew arrives, and without it when that read fails", async () => {
  const host = setup();
  Object.assign(host.auto, { diff: () => changes(""), home: () => home(), storage: () => storage() });
  const model = await opened(host);
  const withRequest = (session: string) => view([userItem("r", 1, "Task request")], { control: control({ session }) });
  model.openTask(1);
  await host.reply("open_task", withRequest("t"));
  assert.notEqual(model.thread.items.length, 0);
  await host.reply("task_execution", execution());
  assert.notEqual(model.thread.items.length, 0);
  model.openTask(2);
  await host.reply("open_task", withRequest("u"));
  assert.notEqual(model.thread.items.length, 0);
  await host.fail("task_execution", "snapshot unavailable");
  assert.notEqual(model.thread.items.length, 0);
});

test("typing and an unchanged poll do not redraw the thread", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const shown = view([userItem("u1", 1, "Hello")]);
  await host.reply("open_task", shown);
  const version = model.store.state.threadVersion;
  model.setDraft("Typing");
  model.setDraft("Typing more");
  assert.equal(model.store.state.threadVersion, version);
  model.poll();
  await host.reply("poll", shown);
  assert.equal(model.store.state.threadVersion, version);
});

test("a new task starts empty on the default branch and keeps the last team", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.setNewRequest("결제 재시도 막기");
  model.setNewChoice({ kind: "team", id: 5 });
  model.setBase("refs/heads/dev");
  model.startNewTask();
  assert.equal(model.store.state.newRequest, "");
  assert.deepEqual(model.store.state.newChoice, { kind: "team", id: 5 });
  assert.equal(model.store.state.base, "");
});

test("a notification click waits for the window, a running request and chained writes", async () => {
  const host = quiet(setup());
  host.auto.crews = () => ({ crews: [], models: [], default_team: { id: 1, revision: 1 } });
  const known = () => home({ notification_tasks: [99, 100, 101].map((id) => ({ id, request: "", title: null, status: null })) });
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
  assert.equal(model.store.state.selected, 99);
  assert.equal(model.store.state.control?.session, "notification");
  // A click during another request survives until that request finishes.
  model.openTask(2);
  model.openNotificationTask(100);
  await host.reply("open_task", taskView("stale-two"));
  await waitFor(() => host.count("open_task") === 1, "open_task");
  assert.equal(model.store.state.selected, 100);
  assert.equal(model.store.state.busy, true);
  assert.equal(model.store.state.control, null);
  assert.equal(host.request("open_task").task_id, 100);
  await host.reply("open_task", taskView("hundred"));
  // A click on the shown task from another screen still brings the task back.
  model.setScreen("settings");
  model.openNotificationTask(100);
  assert.equal(model.store.state.screen, "work");
  await host.reply("open_task", taskView("hundred-again"));
  // A click waits for chained writes, such as adding a new role to a team.
  const team = execution();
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
  await host.reply("open", home({ notification_tasks: [{ id: 77, request: "", title: null, status: null }] }));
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
  model.earlier(40);
  model.earlier(40);
  assert.equal(host.sentCount("thread_earlier"), 1);
  assert.deepEqual([host.request("thread_earlier").before_ordinal, host.request("thread_earlier").count], [3, 40]);
  await host.reply("thread_earlier", page([userItem("a", 1, "one"), userItem("b", 2, "two")], 9, false));
  assert.deepEqual(model.thread.items.map((e) => e.id), ["a", "b", "c"]);
  assert.equal(model.thread.headRevision, 5);
  assert.equal(model.thread.hasEarlier, false);
  // Back at the end, the read page leaves; the next read asks for it again.
  const version = model.store.state.threadVersion;
  model.keepLatest(1);
  assert.deepEqual(model.thread.items.map((e) => e.id), ["c"]);
  assert.equal(model.store.state.threadVersion, version + 1);
  model.earlier(40);
  // Not while that page is on its way: it would join above a gap.
  model.keepLatest(0);
  assert.deepEqual(model.thread.items.map((e) => e.id), ["c"]);
  assert.equal(host.request("thread_earlier").before_ordinal, 3);
  await host.reply("thread_earlier", page([userItem("a", 1, "one"), userItem("b", 2, "two")], 9, false));
  assert.deepEqual(model.thread.items.map((e) => e.id), ["a", "b", "c"]);
  // A page for the task the user left never lands in the next one.
  model.openTask(2);
  await host.reply("open_task", view([], { thread: page([userItem("z", 3, "other")], 5, true) }));
  model.earlier(40);
  model.openTask(1);
  await host.reply("thread_earlier", page([userItem("y", 1, "late")], 9, false));
  await host.reply("open_task", view([], { thread: page([userItem("c", 3, "three")], 5, true) }));
  assert.deepEqual(model.thread.items.map((e) => e.id), ["c"]);
  assert.equal(model.store.state.historyLoading, false);
});

test("showing a task clears its notification at once, hiding the window forgets it, and each open counts", async () => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1)] }));
  const seen = () => shell.calls.filter((c) => c.cmd === "notifications_seen").map((c) => c.args.task);
  const homes = host.sentCount("home");
  const revision = model.store.state.selectionRevision;
  model.openTask(1);
  assert.equal(seen().at(-1), 1);
  assert.equal(model.store.state.selectionRevision, revision + 1);
  await host.reply("open_task", taskView("one"));
  // Opening the shown task again goes back to its Lead conversation.
  model.openTask(1);
  assert.equal(model.store.state.selectionRevision, revision + 2);
  await host.reply("open_task", taskView("one"));
  hidden(model);
  assert.equal(seen().at(-1), null);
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
  assert.equal(model.store.state.control?.team_proposal?.roles[1]?.role, null);
  model.action({ kind: "approveTeam", team: { roles: [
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
  const model = await opened(host, home({ tasks: [task(3)], notification_tasks: [{ id: 3, request: "Task 3", title: null, status: null }] }));
  shown(model);
  model.openNotificationTask(99);
  await sleep(0);
  assert.equal(host.count("open_task"), 0);
  assert.equal(model.store.state.selected, null);
  model.openNotificationTask(3);
  await waitFor(() => host.count("open_task") === 1, "open_task");
  assert.equal(model.store.state.selected, 3);
});
