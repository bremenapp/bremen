// The queue above the message box, drawn from what the host sends: a message
// held for the Lead's next wake offers ↑ (send now) beside edit and remove.
import { all, click, draw, type, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { render } from "preact";
import { opened, pane, quiet, setup } from "./support/app";
import { control, field, view, waitFor } from "./support/shell";
import { DraftButton } from "../src/screens/TaskScreen";
import { ModalHost } from "../src/ui/Modal";
import { Composer } from "../src/screens/Composer";

const queued = (id: number, text: string, held: boolean) =>
  ({ message_id: id, state: "pending", text, deleted: false, editable: true, delivered_ms: null, attempt_id: null, held });

test("a held queued message shows Send now; one already on its way does not", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([], {
    thread: { items: [], deleted: [], total: 0, head_revision: 1, has_earlier: false, changes_revision: 0,
      queued: [queued(7, "Also check the prices", true), queued(8, "And the totals", false)] },
  }));
  const screen = await draw(<Composer task={pane(model)} openCall={() => {}} back={() => {}} />);
  const lines = all(screen, ".queue-line");
  assert.deepEqual(lines.map((line) => line.querySelector(".queue-text")?.textContent), ["Also check the prices", "And the totals"]);
  const buttons = (line: HTMLElement) => all(line, "button").map((b) => b.getAttribute("aria-label"));
  assert.deepEqual(buttons(lines[0]!), ["Send queued message now", "Edit queued message", "Remove queued message"]);
  assert.deepEqual(buttons(lines[1]!), ["Edit queued message", "Remove queued message"]);
  // ↑ asks the host to send that message now.
  await click(lines[0]!.querySelector("[aria-label='Send queued message now']"));
  const action = field(host.request("action"), "action") as Record<string, unknown>;
  assert.deepEqual([action.action, action.message_id, action.expected_text], ["send_queued_now", 7, "Also check the prices"]);
});

test("a role tab leaves the task queue and its edit focus in the Lead column", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(102);
  await host.reply("open_task", view([], {
    thread: { items: [], deleted: [], total: 0, head_revision: 1, has_earlier: false, changes_revision: 0,
      queued: [queued(7, "Lead queued", true)] },
  }));
  const task = pane(model);
  task.openRole("branch-2");
  const props = { task, openCall: () => {}, back: () => {} };
  const screen = await draw(<>
    <Composer {...props} />
    <Composer {...props} to={{ entry: "branch-2", attempt: 2, role: "Coding", symbol: "code" }} />
  </>);
  assert.equal(all(screen, ".queue-line").length, 1);
  await click(screen.querySelector("[aria-label='Edit queued message']"));
  const edits = all(screen, ".queue-edit textarea");
  assert.equal(edits.length, 1);
  assert.equal(document.activeElement, edits[0]);
  assert.equal(screen.querySelector(".composer")?.contains(edits[0]!), true);
});

test("queue edits keep files out of the field and survive failure and delivery", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const message = { ...queued(7, "Review", true), files: [{ name: "note", path: "/private/note" }], expected_text: "original input" };
  const batch = (head: number, rows: typeof message[]) => view([], {
    thread: { items: [], deleted: [], total: 0, head_revision: head, has_earlier: false, changes_revision: 0, queued: rows },
  });
  await host.reply("open_task", batch(1, [message]));
  const task = pane(model);
  const composer = () => <Composer task={task} openCall={() => {}} back={() => {}} />;
  const first = await draw(composer());
  await click(first.querySelector("[aria-label='Edit queued message']"));
  render(null, first);
  const screen = await draw(composer());
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  assert.equal(document.activeElement, screen.querySelector(".queue-edit textarea"));
  const input = () => screen.querySelector<HTMLTextAreaElement>(".queue-edit textarea");
  assert.equal(input()?.value, "Review");
  assert.match(screen.textContent ?? "", /note/);
  await type(input(), "Updated");
  await update(() => {
    input()?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", isComposing: true }));
  });
  assert.equal(model.drafts.queueEdit(1)?.text, "Updated");
  await click(screen.querySelector(".queue-save"));
  const action = field(host.request("action"), "action") as Record<string, unknown>;
  assert.deepEqual([action.expected_text, action.text], ["original input", "Updated"]);
  await update(async () => { await host.fail("action", "Database is locked"); });
  assert.equal(input()?.value, "Updated");
  await update(() => { input()?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", cancelable: true })); });
  assert.deepEqual(field(host.request("action"), "action"), action);
  await update(async () => { await host.fail("action", "The message changed"); });
  task.poll();
  await update(async () => { await host.reply("poll", batch(2, [{ ...message, text: "Other", expected_text: "other input" }])); });
  assert.equal(screen.querySelector(".queue-save"), null);
  task.saveQueued();
  task.poll();
  await update(async () => { await host.reply("poll", batch(3, [])); });
  assert.equal(screen.querySelector<HTMLTextAreaElement>("[aria-label='Unsaved edit']")?.value, "Updated");
  assert.equal(host.sentCount("action"), 2);
});

test("each failed send keeps its own retry and copy action", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([], { control: control({ running: true }) }));
  const task = pane(model);
  const ids = [];
  for (const text of ["first", "second"]) {
    task.setDraft(text);
    task.sendMessage();
    ids.push(field(host.request("action"), "action", "message_id"));
    await host.fail("action", "Not accepted");
  }
  const screen = await draw(<Composer task={task} openCall={() => {}} back={() => {}} />);
  assert.deepEqual(all(screen, ".outgoing .queue-text").map(e => e.textContent), ["first", "second"]);
  assert.equal(all(screen, ".outgoing [aria-label='Copy message']").length, 2);
  await click(all(screen, ".outgoing-retry")[1]);
  assert.equal(field(host.request("action"), "action", "message_id"), ids[1]);
  await update(async () => { await host.reply("action", { control: view([]).control }); });
  assert.deepEqual(task.store.state.outgoing.map(item => item.id), [ids[0]]);
});

test("a failed role message stays with its call and retries with the original recipient and ID", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(103);
  await host.reply("open_task", view([], { control: control({ running: true }) }));
  const task = pane(model);
  task.openRole("branch-2");
  task.setDraft("same");
  task.setRoleDraft("same");
  task.sendMessage(2);
  const id = field(host.request("action"), "action", "message_id");
  task.setRoleDraft("next");
  await host.fail("action", "Rejected");
  const props = { task, openCall: () => {}, back: () => {} };
  const screen = await draw(<>
    <Composer {...props} />
    <Composer {...props} to={{ entry: "branch-2", attempt: 2, role: "Coding", symbol: "code" }} />
  </>);
  assert.equal(all(screen, ".outgoing").length, 1);
  assert.equal(screen.querySelector(".composer .outgoing")?.closest(".composer"), all(screen, ".composer")[1]);
  await click(screen.querySelector(".outgoing-retry"));
  const action = host.request("action");
  assert.equal(field(action, "action", "message_id"), id);
  assert.equal(field(action, "action", "to_attempt"), 2);
  await update(async () => { await host.reply("action", { control: control() }); });
  assert.equal(task.store.state.roleDraft, "next");
  assert.equal(task.store.state.draft, "same");
  assert.equal(task.store.state.outgoing.length, 0);
});

test("a failed message opens from the header even without a composer", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(104);
  await host.reply("open_task", view([]));
  const task = pane(model);
  task.setDraft("Try this");
  task.sendMessage();
  await host.fail("action", "Rejected");
  const screen = await draw(<><DraftButton task={task} /><ModalHost /></>);
  await click(screen.querySelector("[aria-label*='Send failed']"));
  assert.equal(screen.querySelector("textarea")?.value, "Try this");
  await update(() => model.attach("/other", task.id));
  assert.ok(screen.querySelector<HTMLButtonElement>(".outgoing-back")?.disabled);
  assert.equal(task.restoreRejected(task.store.state.outgoing[0]!.id), false);
  await host.fail("import_attachment", "Copy cancelled");
  await click(screen.querySelector(".outgoing-back"));
  assert.equal(task.store.state.draft, "Try this");
  assert.equal(task.store.state.outgoing.length, 0);
  assert.equal(host.sentCount("action"), 1);
});

test("a delayed Return belongs only to the role that composed it", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(110);
  await host.reply("open_task", view([]));
  const task = pane(model);
  task.openRole("branch-3");
  task.setRoleDraft("Keep this");
  task.openRole("branch-2");
  task.setRoleDraft("이전");
  const screen = await draw(<Composer task={task} to={{ entry: "branch-2", attempt: 2, role: "Coding", symbol: "code" }}
    openCall={() => {}} back={() => {}} />);
  const box = screen.querySelector("textarea")!;
  box.dispatchEvent(new window.Event("compositionstart"));
  box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", isComposing: true }));
  box.dispatchEvent(new window.Event("compositionend"));
  task.openRole("branch-3");
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(model.drafts.role(110, "branch-3"), "Keep this");
  assert.equal(model.drafts.role(110, "branch-2"), "이전");
  assert.equal(host.sentCount("action"), 0);
});

test("Lead, role and queued edits show the UTF-8 excess before Return or a click", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(113);
  await host.reply("open_task", view([], {
    control: control({ message_limit_bytes: 6 }),
    thread: { items: [], deleted: [], total: 0, head_revision: 1, has_earlier: false, changes_revision: 0,
      queued: [{ ...queued(7, "a", true), expected_text: "a!" }] },
  }));
  const task = pane(model);
  task.openRole("branch-2");
  const props = { task, openCall: () => {}, back: () => {} };
  const screen = await draw(<>
    <Composer {...props} />
    <Composer {...props} to={{ entry: "branch-2", attempt: 2, role: "Coding", symbol: "code" }} />
  </>);
  await click(screen.querySelector("[aria-label='Edit queued message']"));
  const boxes = all(screen, ".editor textarea, .queue-edit textarea");
  assert.equal(boxes.length, 3);
  for (const box of boxes) {
    await type(box, box.closest(".queue-edit") ? "한글" : "한글!");
    await update(() => { box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", cancelable: true })); });
  }
  assert.equal(host.sentCount("action"), 0);
  assert.equal(all(screen, ".message-limit").length, 3);
  assert.equal(all(screen, ".send:disabled, .queue-send:disabled, .queue-save:disabled").length, 3);
  for (const box of boxes) await type(box, box.closest(".queue-edit") ? "한ab" : "한글");
  assert.equal(all(screen, ".message-limit").length, 0);
  assert.equal(all(screen, ".send:disabled, .queue-send:disabled, .queue-save:disabled").length, 0);
  await update(() => model.attach("/item", task.id));
  await host.reply("import_attachment", { id: "a", task_id: 1, name: "item", path: "/item", bytes: 1, sha256: "a" });
  await waitFor(() => host.count("attachment_input") === 1);
  assert.equal(host.request("attachment_input").for_send, false);
  await host.reply("attachment_input", { text: "!" });
  await waitFor(() => !!screen.querySelector(".message-limit"));
  assert.match(screen.querySelector(".message-limit")!.textContent!, /1 byte over/);
  await type(screen.querySelector(".editor textarea"), "한");
  assert.equal(host.sentCount("attachment_input"), 1);
  assert.equal(host.sentCount("action"), 0);
});
