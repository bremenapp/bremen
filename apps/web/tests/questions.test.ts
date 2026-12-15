// Answering the Lead's questions and approvals, and the question sheet's draft.
import assert from "node:assert/strict";
import { test } from "node:test";
import { answerFormat, approvalView, numberChoice, numberedQuestion, questionDraft } from "../src/app/sheet";
import { radioKey, radioStop } from "../src/ui/focus";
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

test("a radio group is one Tab stop that chooses nothing; a list goes round its ends and a scale stops at them", () => {
  // Nothing is chosen ahead of the user; Tab still reaches the first option.
  assert.equal(radioStop(-1, 3), 0);
  assert.equal(radioStop(2, 3), 2);
  assert.equal(radioStop(5, 3), 0);
  // A question's options go round.
  assert.equal(radioKey("ArrowDown", 0, 3, true), 1);
  assert.equal(radioKey("ArrowRight", 2, 3, true), 0);
  assert.equal(radioKey("ArrowUp", 0, 3, true), 2);
  assert.equal(radioKey("ArrowLeft", 1, 3, true), 0);
  // The effort levels stop at the ends.
  assert.equal(radioKey("ArrowRight", 2, 3, false), 2);
  assert.equal(radioKey("ArrowLeft", 0, 3, false), 0);
  assert.equal(radioKey("ArrowDown", 1, 3, false), 2);
  for (const wrap of [true, false]) {
    assert.equal(radioKey("Home", 2, 3, wrap), 0);
    assert.equal(radioKey("End", 0, 3, wrap), 2);
  }
  for (const key of ["Enter", " ", "Tab", "1"]) assert.equal(radioKey(key, 1, 3, true), null, key);
  assert.equal(radioKey("ArrowDown", 0, 0, true), null);
});

test("keys 1–9 choose an option, and the number after the options reaches the own answer row", () => {
  assert.equal(numberChoice("1", 3), 0);
  assert.equal(numberChoice("3", 3), 2);
  assert.equal(numberChoice("9", 9), 8);
  for (const key of ["0", "4", "10", "a", "", "1.5", " 1"]) assert.equal(numberChoice(key, 3), null, key);
  // With an own answer row after three options, 4 reaches that row.
  assert.equal(numberChoice("4", 3 + 1), 3);
});

test("keys 1–9 answer the question that has the keyboard, else the first unanswered one", () => {
  assert.equal(numberedQuestion(1, [false, false, false]), 1);
  assert.equal(numberedQuestion(0, [true, false]), 0);
  assert.equal(numberedQuestion(null, [true, false, false]), 1);
  assert.equal(numberedQuestion(null, [false, true]), 0);
  // Every question answered: the first, so a choice can still be changed.
  assert.equal(numberedQuestion(null, [true, true]), 0);
  assert.equal(numberedQuestion(null, []), null);
  assert.equal(numberedQuestion(5, [false, false]), 0);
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

  // A request the screen cannot read still asks, showing what came.
  const unread = approvalView({ params: { command: "ls" }, choices: [] });
  assert.equal(unread.title, "Allow this action?");
  assert.equal(unread.copy, JSON.stringify({ command: "ls" }, null, 2));
  assert.deepEqual(unread.rows, [{ label: "", text: unread.copy, clamp: true }]);
});

test("an approval sends the user's words with the plain decline, else the chosen choice, else plain allow or deny", async () => {
  const { approvalAnswer, approvalChoices, declineChoice } = await import("../src/app/sheet");
  const choices = approvalChoices({ choices: [
    { label: "Allow", response: { behavior: "allow" } },
    { label: "Deny and stop", response: { behavior: "deny", interrupt: true } },
    { label: "Deny", response: { behavior: "deny" } },
  ] });
  assert.equal(declineChoice(choices)?.label, "Deny", "never the choice that stops the turn");
  assert.deepEqual(approvalAnswer(choices, null, "  Use the staging key  "),
    { kind: "respondNative", response: { behavior: "deny" }, instructions: "Use the staging key" });
  assert.deepEqual(approvalAnswer(choices, 1, ""), { kind: "respondNative", response: { behavior: "deny", interrupt: true } });
  assert.equal(approvalAnswer(choices, null, " "), null);
  assert.deepEqual(approvalAnswer([], 1, ""), { kind: "respond", accept: false });
  // A permission request declines by granting nothing.
  const permissions = approvalChoices({ choices: [
    { label: "Grant", response: { permissions: { network: true } } }, { label: "Grant none", response: { permissions: {} } },
  ] });
  assert.equal(declineChoice(permissions)?.label, "Grant none");
  assert.equal(declineChoice(approvalChoices({ choices: [{ label: "Allow", response: { decision: "accept" } }] })), undefined);
});

test("the approval sheet puts allowing choices on its main button and refusing ones beside it", async () => {
  const { approvalChoices, approvalLayout } = await import("../src/app/sheet");
  assert.deepEqual(approvalLayout(approvalChoices({ choices: [
    { label: "Allow once", response: { decision: "accept" } }, { label: "Allow for this session", response: { decision: "acceptForSession" } },
    { label: "Decline", response: { decision: "decline" } }, { label: "Cancel", response: { decision: "cancel" } },
  ] })), { allow: [0, 1], refuse: [2, 3] });
  assert.deepEqual(approvalLayout(approvalChoices({ choices: [
    { label: "Allow", response: { behavior: "allow" } }, { label: "Deny and stop", response: { behavior: "deny", interrupt: true } },
    { label: "Deny", response: { behavior: "deny" } },
  ] })), { allow: [0], refuse: [1, 2] });
  assert.deepEqual(approvalLayout(approvalChoices({ choices: [
    { label: "Grant", response: { permissions: { network: true } } }, { label: "Grant none", response: { permissions: {} } },
  ] })), { allow: [0], refuse: [1] });
  // Saved rules carry the decision as an object; a denying network rule refuses.
  assert.deepEqual(approvalLayout(approvalChoices({ choices: [
    { label: "Allow once", response: { decision: "accept" } },
    { label: "Allow and save this command rule", response: { decision: { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["npx"] } } } },
    { label: "Deny and save this network rule", response: { decision: { applyNetworkPolicyAmendment: { network_policy_amendment: { host: "a.dev", action: "deny" } } } } },
    { label: "Decline", response: { decision: "decline" } },
  ] })), { allow: [0, 1], refuse: [2, 3] });
});

test("a form sends only what the user entered, typed as its schema says; platform questions key their answers", async () => {
  const { formContent, parseFields, userInputContent, userQuestions } = await import("../src/app/sheet");
  const fields = parseFields({ type: "object", required: ["count"], properties: {
    count: { type: "integer" }, note: { type: "string", default: "hint only" }, tags: { type: "array", items: { enum: ["a", "b", "c"] } },
  } });
  assert.deepEqual(fields.map((f) => [f.name, f.kind, f.required]), [["count", "integer", true], ["note", "text", false], ["tags", "choices", false]]);
  assert.deepEqual(formContent(fields, new Map([
    ["count", { kind: "text", text: " 12 " }], ["tags", { kind: "choices", values: ["c", "a"] }],
  ] as const)), { count: 12, tags: ["a", "c"] });
  assert.equal(answerFormat("mcp_elicitation"), "schema");
  assert.equal(answerFormat("claude_user_input"), "question");
  assert.equal(answerFormat("codex_user_input"), "id");
  assert.equal(answerFormat("unknown"), null);
  const claude = userQuestions({ params: { input: { questions: [{ question: "Which?" }] } } }, "question");
  assert.deepEqual(userInputContent(claude, "question", new Map([["Which?", { kind: "choice", value: "Left" }]])), { answers: { "Which?": "Left" } });
  const codex = userQuestions({ params: { questions: [{ id: "q1", question: "Name?" }] } }, "id");
  assert.deepEqual(userInputContent(codex, "id", new Map([["q1", { kind: "text", text: "Ada" }]])), { answers: { q1: { answers: ["Ada"] } } });
});

test("an approved team names proposed roles by index and added ones by role, and waits for every model", async () => {
  const { proposalRows, teamApproval } = await import("../src/app/sheet");
  const model = { provider: "openai", account: "a", product: "codex", model: "m" };
  const rows = proposalRows({ roles: [
    { role: { id: 7, revision: 2 }, name: "Coding", instructions: "", symbol: "code", model, effort: null, reason: "" },
  ] } as never);
  const added = { key: "r9", role: { id: 9, revision: 1 }, name: "Docs", symbol: "pen" as const, reason: "", model, effort: { kind: "level", value: "low" } as const };
  assert.deepEqual(teamApproval([...rows, added]), { roles: [
    { proposed: 0, role: undefined, model, effort: { kind: "model_defined" } },
    { proposed: undefined, role: { id: 9, revision: 1 }, model, effort: { kind: "level", value: "low" } },
  ] });
  assert.equal(teamApproval([{ ...added, model: null }]), null);
  assert.equal(teamApproval([]), null);
});

test("a sheet's choice and words outlive the sheet's screen while its request stands", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const { sheetKey } = await import("../src/app/sheet");
  const asking = taskView("one", { question: "Keep the old label?", question_options: [{ label: "Keep", description: "", recommended: false }] });
  model.openTask(1);
  await host.reply("open_task", asking);
  const key = sheetKey(pane(model).store.state.control!)!;
  const draft = model.drafts.sheet(1, key);
  draft.chosen = 0;
  draft.typed = "half an answer";
  // Another task and back: the same draft.
  model.openTask(2);
  await host.reply("open_task", taskView("two"));
  model.openTask(1);
  await host.reply("open_task", asking);
  assert.equal(model.drafts.sheet(1, key), draft);
  // The next question starts empty.
  pane(model).poll();
  await host.reply("poll", taskView("one", { question: "And the icon?", workflow_revision: 4 }));
  const next = model.drafts.sheet(1, sheetKey(pane(model).store.state.control!)!);
  assert.notEqual(next, draft);
  assert.equal(next.typed, "");
});

test("a request that arrives over a question keeps the question's draft until the question itself is answered", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  const { sheetKey } = await import("../src/app/sheet");
  const question = { question: "Keep the old label?", question_options: [{ label: "Keep", description: "", recommended: false }] };
  model.openTask(1);
  await host.reply("open_task", taskView("one", question));
  const key = sheetKey(pane(model).store.state.control!)!;
  model.drafts.sheet(1, key).typed = "half an answer";
  // A role asks for approval while the question waits.
  const approval = { id: 9, kind: "command_approval", detail: {} };
  pane(model).poll();
  await host.reply("poll", taskView("one", { ...question, pending: approval }));
  assert.notEqual(sheetKey(pane(model).store.state.control!), key, "the approval shows first");
  pane(model).poll();
  await host.reply("poll", taskView("one", question));
  assert.equal(model.drafts.sheet(1, key).typed, "half an answer");
});

test("a limit question keeps its draft while only its usage figures change", async () => {
  const { sheetKey } = await import("../src/app/sheet");
  const limit = (used: number) => ({
    limit_question: { window: "5h", can_continue: true, role: "coding", model: { provider: "anthropic", account: "a", product: "claude", model: "m" },
      resets_ms: used, reason: "limit", models: [], waiting: used > 1 },
  });
  const keyOf = (extra: Record<string, unknown>) => sheetKey({ pending: null, recovery: null, workspace_conflict: null, team_proposal: null, question: null, ...extra } as never);
  assert.equal(keyOf(limit(1)), keyOf(limit(2)));
});
