// System lines in the conversation, drawn from what the host sends.
import { all, click, draw, roughLayout, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, shell } from "./support/app";
import { control, execution, userItem, view, waitFor } from "./support/shell";
import { ModalHost, dismiss } from "../src/ui/Modal";
import { Composer } from "../src/screens/Composer";
import { DraftButton } from "../src/screens/TaskScreen";
import { Thread } from "../src/screens/thread/Thread";
import { PaneContext } from "../src/screens/paneHooks";

roughLayout();

test("only cancelled messages offer recovery, without replacing a newer draft", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const message = (delivery: string, ordinal: number) => ({
    ...userItem(delivery, ordinal, "old"), value: { user: { id: delivery, text: "old", files: [], delivery } },
  });
  await host.reply("open_task", view([message("pending", 1), message("cancelled", 2)]));
  const task = pane(model);
  task.setDraft("new");
  const screen = await draw(<PaneContext.Provider value={task}><Thread task={task} alone={null} openRole={() => {}} /></PaneContext.Provider>);
  assert.equal(all(screen, ".user-back").length, 1);
  assert.ok(screen.querySelector(".user-back:disabled"));
  assert.equal(task.store.state.draft, "new");
  task.setDraft("");
  await waitFor(() => screen.querySelector<HTMLButtonElement>(".user-back")?.disabled === false);
  await click(screen.querySelector(".user-back"));
  assert.equal(task.store.state.draft, "old");
});

const lead = (id: string, ordinal: number, words: string, started: number, ended: number) => ({
  id, ordinal, revision: 1, summary_text: null,
  value: { lead: { _0: { attemptID: ordinal, model: "m", provider: "claude", kind: "conversation", startedMs: started,
    endedMs: ended, segmentID: id, live: false, blocks: [{ prose: { id: `${id}p`, text: words, streaming: false, interrupted: false } }] } } },
  render: { activity: [], work: {}, files: [], streaming: false },
});
// The Lead's last words in a turn, while the task waits for the user: the core
// keeps this open question at the end of the conversation.
const question = (id: string, words: string) => ({
  id, ordinal: Number.MAX_SAFE_INTEGER, revision: 1, summary_text: null, value: { question: { id, text: words, author: null } },
  render: { activity: [], work: {}, files: [], streaming: false },
});
const notice = (id: string, ordinal: number, words: string) => ({
  id, ordinal, revision: 1, summary_text: null, value: { notice: { id, text: words } },
  render: { activity: [], work: {}, files: [], streaming: false },
});

test("a team switch shows one quiet line in the conversation", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([
    userItem("u1", 1, "Fix the totals"),
    lead("l1", 2, "Fixed.", 1_000, 4_000),
    notice("n1", 3, "Switched to Helpers"),
  ]));
  const screen = await draw(<Thread task={pane(model)} alone={null} openRole={() => {}} />);
  assert.deepEqual(all(screen, ".notice-line").map(text), ["Switched to Helpers"]);
});

// What the conversation shows, top to bottom: bubbles, replies, footers and system lines.
const order = (screen: HTMLElement) => all(screen, ".user-text, p, .turn-footer, .notice-line").map((e) =>
  e.classList.contains("turn-footer") ? "footer" : e.classList.contains("notice-line") ? `line: ${text(e)}` : text(e));

test("a line that came after a finished turn sits under the turn's footer", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([
    userItem("u1", 1, "Fix the totals"),
    lead("l1", 2, "Fixed.", 1_000, 4_000),
    notice("n1", 3, "Switched to Helpers"),
  ]));
  const screen = await draw(<Thread task={pane(model)} alone={null} openRole={() => {}} />);
  assert.deepEqual(order(screen), ["Fix the totals", "Fixed.", "footer", "line: Switched to Helpers"]);
});

test("Task resumed keeps its place between the cut run and the run that went on", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([
    userItem("u1", 1, "Fix the totals"),
    lead("l1", 2, "Looking.", 1_000, 4_000),
    notice("n1", 3, "Task resumed"),
    lead("l2", 4, "Fixed.", 5_000, 9_000),
    notice("n2", 5, "Switched to Helpers"),
  ]));
  const screen = await draw(<Thread task={pane(model)} alone={null} openRole={() => {}} />);
  assert.deepEqual(order(screen),
    ["Fix the totals", "Looking.", "line: Task resumed", "Fixed.", "footer", "line: Switched to Helpers"]);
});

test("a team switch while the Lead's question waits sits under that turn's footer", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([
    userItem("u1", 1, "Say hello"),
    lead("l1", 2, "Looking.", 1_000, 4_000),
    notice("n1", 3, "Switched to Helpers"),
    question("question-lead-1", "Hello! Anything else?"),
  ]));
  const screen = await draw(<Thread task={pane(model)} alone={null} openRole={() => {}} />);
  assert.deepEqual(order(screen),
    ["Say hello", "Looking.", "Hello! Anything else?", "footer", "line: Switched to Helpers"]);
});

// A failed call names how its process ended (E43): "exit 137" when the kernel
// killed it, and Failed alone when it ended cleanly or Bremen stopped it.
const failedCall = (id: string, ordinal: number, exitCode: number | null) => ({
  id, ordinal, revision: 1, summary_text: null,
  value: { branch: { _0: { attemptID: ordinal, title: "Run the full eval", role: "Coding", symbol: "code", model: "m",
    provider: "codex", state: "done", startedMs: 1_000, endedMs: 9_000, endReason: "error", exitCode,
    summary: "Killed", redo: 0, blocks: [] } } },
  render: { activity: [], work: {}, files: [], streaming: false },
});

test("a failed call row names the exit code its process ended with", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([
    userItem("u1", 1, "Run the eval"),
    failedCall("b1", 2, 137),
    failedCall("b2", 3, null),
  ]));
  const task = pane(model);
  const screen = await draw(<PaneContext.Provider value={task}><Thread task={task} alone={null} openRole={() => {}} /></PaneContext.Provider>);
  const [killed, stopped] = all(screen, ".relay-body").map(text);
  assert.match(killed ?? "", /^Failed · exit 137/);
  assert.match(stopped ?? "", /^Failed(?! ·)/);
});

test("a queued call, then the roles Lead's plan names next, sit dim at the end while the task works", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const coding = { id: "coding", name: "Coding", symbol: "code" };
  const review = { id: "review", name: "Review", symbol: "shield_check" };
  await host.reply("open_task", view([userItem("u1", 1, "Show the worktree steps")], {
    control: control({
      running: true,
      queued_roles: [{ role: coding, instructions: "Fix the totals" }],
      planned_roles: [{ role: review, instructions: "Review the change" }],
    }),
  }));
  const screen = await draw(<Thread task={pane(model)} alone={null} openRole={() => {}} />);
  const rows = all(screen, ".relay.queued");
  assert.deepEqual(rows.map((row) => text(row.querySelector(".relay-role"))), ["Coding", "Review"]);
  assert.deepEqual(rows.map((row) => text(row.querySelector(".relay-question"))), ["Fix the totals", "Review the change"]);
  assert.deepEqual(rows.map((row) => row.getAttribute("data-tip")), ["Starts after the current file changes", "Next in Lead's plan"]);
});

// A role call whose connection dropped (E64): Offline · retrying while it
// waits, then a line that it continued below, and the call it continued in
// identifies the new session.
test("a dropped role call says Offline · retrying, then where it continued", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  host.auto.task_execution = () => execution("T", [{ id: "writer", name: "Coding" }]);
  const offline = (continuedIn: number | null) => [
    { attempt_id: 2, since_ms: 1_000, retry_at_ms: continuedIn == null ? 5_000 : null, continued_in: continuedIn, restarted: true },
  ];
  const interrupted = failedCall("b1", 2, null);
  Object.assign(interrupted.value.branch._0, { roleId: "writer" });
  const items = [userItem("u1", 1, "Run the eval"), interrupted, failedCall("b2", 3, null)];
  await host.reply("open_task", view(items, { control: control({ running: true, offline_roles: offline(null) }) }));
  const task = pane(model);
  const screen = await draw(<PaneContext.Provider value={task}><Thread task={task} alone={null} openRole={() => {}} /></PaneContext.Provider>);
  const bodies = () => all(screen, ".relay-body").map(text);
  await waitFor(() => task.store.state.taskCrew !== null);
  assert.match(bodies()[0] ?? "", /Offline · retrying/);
  await click(all(screen, "button").find(b => text(b) === "Change Coding’s model"));
  assert.equal(task.store.state.roleChip, "writer");
  assert.equal(task.panel.state.tab, "team");
  task.store.set({ control: { ...task.store.state.control!, offline_roles: offline(3) } });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.match(bodies()[0] ?? "", /^connection lost · continued below/);
  assert.match(bodies()[1] ?? "", /^continued in a new session/);
});

// A role call the user stopped (app check 12-10 #3): "Stopping…" while it
// winds down, whether the task or the call alone was stopped, and "Stopped"
// once it ended; the command the stop cut off never reads as a failure.
const stoppedCall = (state: "now" | "done") => ({
  id: "b1", ordinal: 2, revision: 1, summary_text: "Checked two of the three files.",
  value: { branch: { _0: { attemptID: 2, title: "Tidy the layout", role: "Coding", symbol: "code", model: "m",
    provider: "codex", state, startedMs: 1_000, endedMs: state === "done" ? 9_000 : null,
    endReason: state === "done" ? "cancelled" : null, summary: "Checking the files.", redo: 0, blocks: [] } } },
  render: { activity: [{ id: "x-failed", verb: "Failed", text: "1 step", mono: false, failed: true }],
    work: {}, files: [], streaming: false },
});

test("a stopped role call says Stopping… while it ends and Stopped after", async () => {
  for (const [state, controls, expected] of [
    ["now", { running: true, stopping_roles: [2] }, /^Stopping…/],
    ["now", { running: true, cancelling: true }, /^Stopping…/],
    ["done", { running: false }, /^Stopped\s*Checked two of the three files\./],
  ] as const) {
    const host = quiet(setup());
    const model = await opened(host);
    model.openTask(1);
    await host.reply("open_task", view([userItem("u1", 1, "Tidy it"), stoppedCall(state)], { control: control(controls) }));
    const task = pane(model);
    const screen = await draw(<PaneContext.Provider value={task}><Thread task={task} alone={null} openRole={() => {}} /></PaneContext.Provider>);
    const body = text(all(screen, ".relay-body")[0]);
    assert.match(body, expected);
    assert.doesNotMatch(body, /Failed/);
  }
});

// One Lead turn's calls (app check 12-10 #1, #2). The core cuts the Lead's run
// at each call, and the Lead says what is under way after its calls; the
// conversation shows its words first, then every call in one card, under one
// Lead name, whichever order the words came in.
const segment = (id: string, ordinal: number, blocks: unknown[], live = false) => ({
  id, ordinal, revision: 1, summary_text: null,
  value: { lead: { _0: { attemptID: 9, model: "m", provider: "codex", kind: "plan", startedMs: 1_000,
    endedMs: live ? null : 9_000, segmentID: id, live, blocks } } },
  render: { activity: [], work: {}, files: [], streaming: false },
});
const said = (words: string) => ({ prose: { id: `p-${words.length}`, text: words, streaming: false, interrupted: false } });
const handoff = (id: string) => ({ roleCall: { id } });
const roleCall = (id: string, ordinal: number, role: string, live = false) => ({
  id, ordinal, revision: 1, summary_text: null,
  value: { branch: { _0: { attemptID: ordinal, title: `${role} part`, role, symbol: "code", model: "m", provider: "codex",
    state: live ? "now" : "done", startedMs: 1_000, endedMs: live ? null : 5_000, endReason: live ? null : "completed",
    summary: null, redo: 0, blocks: [] } } },
  render: { activity: [], work: {}, files: [], streaming: false },
});

test("one Lead turn's words come first and its calls share one card", async () => {
  const words = "Coding and Review work at once.";
  for (const [items, running] of [
    [[segment("l1", 2, [handoff("c1")]), roleCall("b1", 3, "Coding"), segment("l2", 4, [handoff("c2")]),
      roleCall("b2", 5, "Review"), segment("l3", 6, [said(words)])], false],
    [[segment("l1", 2, [said(words), handoff("c1")]), roleCall("b1", 3, "Coding"), segment("l2", 4, [handoff("c2")]),
      roleCall("b2", 5, "Review")], false],
    [[segment("l1", 2, [handoff("c1")], true), roleCall("b1", 3, "Coding", true), segment("l2", 4, [handoff("c2")], true),
      roleCall("b2", 5, "Review", true)], true],
  ] as const) {
    const host = quiet(setup());
    const model = await opened(host);
    model.openTask(1);
    await host.reply("open_task", view([userItem("u1", 1, "Tidy it"), ...items], { control: control({ running }) }));
    const task = pane(model);
    const screen = await draw(<PaneContext.Provider value={task}><Thread task={task} alone={null} openRole={() => {}} /></PaneContext.Provider>);
    assert.deepEqual(all(screen, ".author-name").map(text), ["Lead"]);
    const shown = all(screen, ".author-content p, .relay-role").map(text);
    assert.deepEqual(shown, running ? ["Coding", "Review"] : [words, "Coding", "Review"]);
    const cards = all(screen, ".entry").filter((e) => e.querySelector(".relay")).map((e) => e.className.replace("entry", "").trim());
    assert.deepEqual(cards, ["call-card card-top", "call-card card-bottom"]);
  }
});

// The Lead's question with choices shows once, as the sheet's title (app
// check 12-10 #5); a question without choices stays in the conversation,
// where the composer answers it.
test("a question the sheet asks is not repeated in the conversation", async () => {
  const asked = "Which look should the settings card use?";
  for (const [options, shown] of [[[{ label: "Paper", description: "", recommended: true }], false], [[], true]] as const) {
    const host = quiet(setup());
    const model = await opened(host);
    model.openTask(1);
    await host.reply("open_task", view([userItem("u1", 1, "Pick a look"), lead("l1", 2, "The draft is ready.", 1_000, 4_000),
      question("q1", asked)], { control: control({ question: asked, question_options: options }) }));
    const task = pane(model);
    const screen = await draw(<PaneContext.Provider value={task}><Thread task={task} alone={null} openRole={() => {}} /></PaneContext.Provider>);
    assert.equal(text(screen.querySelector(".thread-column")).includes(asked), shown);
    assert.ok(text(screen.querySelector(".thread-column")).includes("The draft is ready."));
  }
});

test("Up recalls only the messages sent to this call or to the Lead", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(101);
  const call = failedCall("branch-2", 2, null);
  Object.assign(call.value.branch._0, { replies: [{ id: 1, question: "For Coding", attempts: [] }] });
  await host.reply("open_task", view([userItem("u1", 1, "Lead only"), call, failedCall("branch-3", 3, null)]));
  const task = pane(model);
  for (const attempt of [3, 2, null]) {
    const to = attempt ? { entry: `branch-${attempt}`, attempt, role: "Coding", symbol: "code" as const } : null;
    if (to) task.openRole(to.entry);
    const screen = await draw(<Composer task={task} to={to} openCall={() => {}} back={() => {}} />);
    const field = screen.querySelector("textarea")!;
    await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", cancelable: true })); });
    assert.equal(field.value, attempt === 3 ? "" : attempt === 2 ? "For Coding" : "Lead only");
  }
});

test("only the unsent role has a pencil and its shortcut leaves the Lead draft alone", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([userItem("u1", 1, "Go"), failedCall("branch-2", 2, null), failedCall("branch-3", 3, null)]));
  const task = pane(model);
  task.setDraft("Lead only");
  task.openRole("branch-3");
  task.setRoleDraft("For the second call");
  task.closeRole();
  const screen = await draw(<PaneContext.Provider value={task}>
    <DraftButton task={task} /><Thread task={task} alone={null} openRole={() => {}} />
  </PaneContext.Provider>);
  assert.equal(all(screen, ".relay-ask [title='Unsent draft']").length, 1);
  assert.ok(screen.querySelector("[aria-label='Unsent drafts (2)']"));
  task.setDraft("");
  await waitFor(() => !!screen.querySelector("[aria-label^='Open draft']"));
  await click(screen.querySelector("[aria-label^='Open draft']"));
  task.setDraft("Lead only");
  assert.equal(task.panel.state.role, "branch-3");
  assert.equal(task.store.state.roleDraft, "For the second call");
  task.setRoleDraft("");
  await waitFor(() => !!screen.querySelector("[aria-label='Open draft · Message']"));
  assert.equal(task.store.state.draft, "Lead only");
});

test("a missing role call leaves the original draft available to read and copy", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(103);
  await host.reply("open_task", view([userItem("u", 5, "Latest")]));
  const task = pane(model);
  task.openRole("branch-2");
  task.setRoleDraft("Keep this\nexact text");
  task.closeRole();
  const screen = await draw(<><DraftButton task={task} /><ModalHost /></>);
  await click(screen.querySelector("[aria-label^='Open draft']"));
  await host.reply("thread_call", { ordinal: null });
  await waitFor(() => !!screen.querySelector(".dialog textarea"));
  assert.equal(screen.querySelector<HTMLTextAreaElement>(".dialog textarea")?.value, "Keep this\nexact text");
  await click(screen.querySelector("[aria-label='Copy draft']"));
  assert.deepEqual(shell.calls.filter(c => c.cmd === "copy_text").at(-1)?.args, { text: "Keep this\nexact text" });
  await update(dismiss);
  assert.equal(model.drafts.role(103, "branch-2"), "Keep this\nexact text");
  assert.equal(task.panel.state.role, null);
});

test("an unloaded draft opens only its own task's call after paging", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([userItem("u", 5, "Latest")]));
  const task = pane(model);
  task.openRole("branch-2");
  task.setRoleDraft("Still here");
  task.closeRole();
  task.openRoleDraft("branch-2");
  assert.equal(host.request("thread_call").attempt_id, 2);
  assert.equal(host.request("thread_call").task_id, 1);
  await host.reply("thread_call", { ordinal: 2 });
  await host.reply("thread_around", { items: [failedCall("branch-2", 2, null)], deleted: [], total: 5,
    head_revision: 5, has_earlier: false, has_later: true, queued: [], changes_revision: 0 });
  await waitFor(() => task.panel.state.role === "branch-2");
  assert.equal(task.store.state.roleDraft, "Still here");
});

test("opening a draft for the visible role focuses its existing editor", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(109);
  await host.reply("open_task", view([failedCall("branch-2", 2, null)]));
  const task = pane(model);
  task.openRole("branch-2");
  task.setRoleDraft("Continue here");
  const screen = await draw(<div class="task-screen">
    <DraftButton task={task} />
    <div class="panel-role-bottom">
      <Composer task={task} to={{ entry: "branch-2", attempt: 2, role: "Coding", symbol: "code" }}
        openCall={() => {}} back={() => {}} />
    </div>
  </div>);
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  const button = screen.querySelector<HTMLButtonElement>("[aria-label^='Open draft']")!;
  button.focus();
  await click(button);
  assert.equal(document.activeElement, screen.querySelector("textarea"));
  assert.equal(host.sentCount("thread_call"), 0);
});

test("an idle history window offers Back to latest until the newest page arrives", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const page = { deleted: [], total: 90, head_revision: 5, has_earlier: true, queued: [], changes_revision: 0 };
  const latest = { ...page, items: [userItem("latest", 90, "Latest")] };
  await host.reply("open_task", view([], { thread: latest }));
  const task = pane(model);
  const jump = task.around(4);
  await host.reply("thread_around", { ...page, items: [userItem("old", 4, "Earlier")], has_later: true });
  await jump;
  const screen = await draw(<Thread task={task} alone={null} openRole={() => {}} />);
  const back = () => screen.querySelector('[aria-label="Back to latest"]');
  await waitFor(() => !!back());
  await click(back());
  await update(async () => { await host.reply("thread_earlier", latest, r => r.before_ordinal === null); });
  assert.equal(back(), null);
  assert.ok(task.thread.entries.has("latest"));
});
