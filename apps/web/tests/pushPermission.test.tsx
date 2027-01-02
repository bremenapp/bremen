// The task's push permission (core-issues 38): Auto's team proposal ends
// with "When the work is done · push the branch and open a PR" and Ask me /
// Allow, Allow by default (E08), and a role's push card offers Allow for this
// task beside the main Allow (E11).
import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { field } from "./support/shell";
import { WaitSheet } from "../src/screens/WaitSheet";

const coding = { provider: "openai", account: "a", product: "codex", model: "gpt-6.1-sol" };
const actionOf = (request: unknown) => field(request, "action") as Record<string, unknown>;
const button = (root: HTMLElement, title: string) => all(root, "button").find((b) => text(b) === title);

async function sheet(control: Record<string, unknown>, view: Record<string, unknown> = {}) {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("auto", control, view));
  return { host, card: await draw(<WaitSheet task={pane(model)} />) };
}

const proposal = {
  awaiting_team: true,
  question: "Team for this task",
  team_proposal: { roles: [
    { role: { id: 7, revision: 2 }, name: "Coding", instructions: "Build", symbol: "code", model: coding,
      effort: { kind: "model_defined" }, reason: "Builds the screens" },
  ] },
};

test("the team proposal allows the push and PR unless the user picks Ask me", async () => {
  for (const ask of [false, true]) {
    const { host, card } = await sheet(proposal);
    const gate = card.querySelector(".proposal-push");
    assert.match(text(gate), /When the work is done · push the branch and open a PR/);
    const selected = () => all(card, ".proposal-push .segment.on").map(text);
    assert.deepEqual(selected(), ["Allow"]);
    if (ask) {
      await click(button(card, "Ask me"));
      assert.deepEqual(selected(), ["Ask me"]);
    }
    await click(button(card, "Start with this team"));
    const sent = actionOf(host.request("action"));
    assert.equal(sent.action, "approve_team");
    assert.equal(field(sent, "team", "allow_push"), !ask);
  }
});

test("adding roles never offers push permission, whatever the question says", async () => {
  const { host, card } = await sheet({ ...proposal, awaiting_team: false });
  assert.equal(card.querySelector(".proposal-push"), null);
  await click(button(card, "Add to team"));
  const sent = actionOf(host.request("action"));
  assert.equal(sent.action, "approve_team");
  assert.equal(Object.hasOwn(sent.team as object, "allow_push"), false);
});

const push = (pushes: boolean) => ({
  pending: { id: 5, kind: "codex_approval", detail: {
    pushes,
    request: { kind: "command", lines: [{ kind: "", target: "git push -u origin bremen/1" }], cwd: null },
    choices: [
      { label: "Allow push", response: { decision: "accept" } },
      { label: "Keep local", response: { decision: "decline" } },
    ],
  } },
});

test("a push request offers Allow for this task, which answers for the rest of the task", async () => {
  const { host, card } = await sheet(push(true));
  assert.deepEqual(all(card, ".card-actions button").map(text).filter(Boolean), ["Allow push", "Allow for this task", "Keep local"]);
  await click(button(card, "Allow for this task"));
  const sent = actionOf(host.request("action"));
  assert.deepEqual([sent.action, sent.request_id, sent.for_task], ["respond_native", 5, true]);
  assert.deepEqual(sent.response, { decision: "accept" });
});

test("a request the permission can't cover, such as a force push, has no Allow for this task", async () => {
  const { card } = await sheet(push(false));
  assert.equal(button(card, "Allow for this task"), undefined);
  assert.ok(button(card, "Allow push"));
});

test("a team without a branch starts without offering or granting push permission", async () => {
  const { host, card } = await sheet(proposal, { workspace: { mode: "current", project: "/tmp/chat", path: "/tmp/chat" } });
  assert.equal(card.querySelector(".proposal-push"), null);
  await click(button(card, "Start with this team"));
  const sent = actionOf(host.request("action"));
  assert.equal(sent.action, "approve_team");
  assert.equal(Object.hasOwn(sent.team as object, "allow_push"), false);
});
