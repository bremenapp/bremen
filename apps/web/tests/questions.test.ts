// Answering the Lead's questions and approvals, and the question sheet's draft.
import assert from "node:assert/strict";
import { test } from "node:test";
import { approvalReason, questionDraft } from "../src/app/sheet";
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

test("an approval outside Claude Code's sandbox says so before the tool's description", () => {
  assert.equal(approvalReason({ input: { command: "git push", description: "Push the branch", dangerouslyDisableSandbox: true } }),
    "Runs outside Claude Code's sandbox. Push the branch");
  assert.equal(approvalReason({ input: { description: "List files" } }), "List files");
  assert.equal(approvalReason({ params: { reason: "Needs the network", input: { description: "Fetch" } } }), "Needs the network");
});
