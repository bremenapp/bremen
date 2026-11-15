// Answering the Lead's questions and approvals, and the question sheet's draft.
import assert from "node:assert/strict";
import { test } from "node:test";
import { approvalView, questionDraft } from "../src/app/sheet";
import type { QuestionOption } from "../src/native/types";
import { opened, quiet, setup, taskView, pane } from "./support/app";

test("a typed answer and a chosen option both reply to the question; a choice leaves the draft alone", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const asking = taskView("one", { question: "Keep the old label?", workflow_revision: 7 });
  await host.reply("open_task", asking);
  pane(model).setDraft("Change it");
  pane(model).sendMessage();
  const typed = host.request("action").action as Record<string, unknown>;
  assert.deepEqual([typed.text, typed.reply_to], ["Change it", 7]);
  await host.reply("action", { control: asking.control });
  assert.equal(pane(model).store.state.draft, "");
  pane(model).setDraft("Unsent thought");
  pane(model).answer({ label: "Keep", description: "Keep the current label", recommended: true });
  const choice = host.request("action").action as Record<string, unknown>;
  assert.deepEqual([choice.text, choice.reply_to], ["Keep", 7]);
  await host.reply("action", { control: asking.control });
  assert.equal(pane(model).store.state.draft, "Unsent thought");
});

test("the preview follows the selected choice, and shows the first offered draft before a choice and while typing", () => {
  const options = [
    { label: "First layout", description: "Keep the navigation", recommended: true, preview: "draft.md" },
    { label: "Second layout", description: "Move the navigation", recommended: false },
    { label: "Third layout", description: "Drop the navigation", recommended: false, preview: "third.png" },
  ] as QuestionOption[];
  // No choice yet, or an answer being typed (which clears the choice).
  assert.equal(questionDraft(options, null), "draft.md");
  assert.equal(questionDraft(options, 0), "draft.md");
  assert.equal(questionDraft(options, 1), null);
  assert.equal(questionDraft(options, 2), "third.png");
  assert.equal(questionDraft(options.slice(1, 2), null), null);
});

test("the approval sheet shows the core's description of the request, not the provider's params", () => {
  const request = (fields: Record<string, unknown>) =>
    ({ params: { command: "ignored" }, request: { lines: [], cwd: null, reason: null, input: null, ...fields } }) as never;
  const command = approvalView(request({ kind: "command", lines: [{ kind: "", target: "git push" }], cwd: "/work/app",
    reason: "Runs outside Claude Code's sandbox. Push the branch" }));
  assert.equal(command.title, "Run a command");
  assert.equal(command.reason, "Runs outside Claude Code's sandbox. Push the branch");
  assert.deepEqual(command.rows, [{ label: "app $", text: "git push", clamp: true }]);
  assert.equal(command.copy, "git push");

  const file = approvalView(request({ kind: "file", lines: [{ kind: "Write", target: "/a.rs" }] }));
  assert.equal(file.title, "Change a file");
  assert.deepEqual(file.rows, [{ label: "Write", text: "/a.rs", clamp: false }]);
  assert.equal(file.copy, "Write /a.rs");

  const access = approvalView(request({ kind: "access", lines: [
    { kind: "write", target: "/out" }, { kind: "read", target: "/in" }, { kind: "network", target: "" }] }));
  assert.equal(access.title, "Allow access");
  assert.deepEqual(access.rows.map((row) => [row.label, row.text]), [["write", "/out"], ["read", "/in"], ["network", ""]]);
  assert.equal(access.copy, "write /out\nread /in\nnetwork");

  const tool = approvalView(request({ kind: "tool", lines: [{ kind: "mcp__docs__read", target: "" }], input: "{\n  \"id\": 7\n}" }));
  assert.equal(tool.title, "Allow this action?");
  assert.deepEqual(tool.rows, [{ label: "mcp__docs__read", text: "", clamp: false }, { label: "", text: "{\n  \"id\": 7\n}", clamp: true }]);
  assert.equal(tool.copy, "mcp__docs__read\n{\n  \"id\": 7\n}");
});
