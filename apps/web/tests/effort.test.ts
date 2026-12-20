import assert from "node:assert/strict";
import { test } from "node:test";
import {
  effortForModel, effortLevel, keepEffort, limitActionTitle, limitAnswer, sameCausePreview, usageBelowLimit, usageFor,
  type LimitFacts,
} from "../src/app/effort";
import type { LimitQuestion, ModelCapability, ProviderUsage } from "../src/native/types";

const opus = { provider: "claude", account: "a", product: "claude_code", model: "claude-opus-5-5" };
const gpt = { provider: "codex", account: "b", product: "codex", model: "gpt-5.5" };
const levels = (values: string[]): ModelCapability => ({ model: gpt, effort: { kind: "levels", values }, speeds: [] });
const question = (patch: Partial<LimitQuestion> = {}): LimitQuestion => ({
  window: "five_hour", can_continue: true, role: "coding", model: opus, effort: "high", resets_ms: 0, reason: "",
  models: [], waiting: false, ...patch,
});
const facts = (patch: Partial<LimitFacts> = {}): LimitFacts => ({ question: question(), used: 92, cap: 90, waitingNow: false, ...patch });

test("efforts read old bare strings and the model's own choice", () => {
  assert.equal(effortLevel("high"), "high");
  assert.equal(effortLevel({ kind: "level", value: "low" }), "low");
  assert.equal(effortLevel({ kind: "model_defined" }), null);
  assert.equal(effortLevel(null), null);
});

test("a new model keeps the effort only when it offers it", () => {
  assert.deepEqual(effortForModel(levels(["low", "high"]), "high"), "high");
  assert.equal(effortForModel(levels(["low"]), "high"), null);
  assert.deepEqual(effortForModel({ ...levels(["low"]), default_effort: { kind: "level", value: "low" } }, "high"), { kind: "level", value: "low" });
  assert.deepEqual(keepEffort("high", levels(["high"])), { kind: "level", value: "high" });
  assert.equal(keepEffort("xhigh", levels(["high"])), null);
  assert.deepEqual(keepEffort("high", { model: gpt, effort: { kind: "model_defined" }, speeds: [] }), { kind: "model_defined" });
});

test("usage below the cap offers a retry, not a pick", () => {
  assert.equal(usageBelowLimit(facts()), false);
  assert.equal(usageBelowLimit(facts({ used: 80 })), true);
  // Without a Bremen cap, only the provider's 100% counts.
  assert.equal(usageBelowLimit(facts({ used: 95, question: question({ can_continue: false }) })), true);
  assert.equal(usageBelowLimit(facts({ used: null })), false);
  assert.equal(limitActionTitle(null, true), "Check and continue");
  assert.equal(limitActionTitle(null, false), "Choose one");
  assert.deepEqual(limitAnswer(facts({ used: 80 }), null, null), { choice: "retry" });
  assert.equal(limitAnswer(facts(), null, null), null);
});

test("the limit card answers with the wire choices", () => {
  assert.deepEqual(limitAnswer(facts(), { kind: "continueTo100" }, null), { choice: "continue_to_100" });
  assert.deepEqual(limitAnswer(facts(), { kind: "wait" }, null), { choice: "wait" });
  assert.equal(limitAnswer(facts({ waitingNow: true }), { kind: "wait" }, null), null);
  const withModels = facts({ question: question({ models: [levels(["low"]), { model: { ...gpt, model: "o" }, effort: { kind: "model_defined" }, speeds: [] }] }) });
  assert.equal(limitAnswer(withModels, { kind: "other", model: gpt }, null), null);
  assert.equal(limitAnswer(withModels, { kind: "other", model: gpt }, "high"), null);
  assert.deepEqual(limitAnswer(withModels, { kind: "other", model: gpt }, { kind: "level", value: "low" }),
    { choice: "switch", model: gpt, effort: { kind: "level", value: "low" } });
  assert.deepEqual(limitAnswer(withModels, { kind: "other", model: { ...gpt, model: "o" } }, null),
    { choice: "switch", model: { ...gpt, model: "o" }, effort: { kind: "model_defined" } });
});

test("a model's usage keeps its product and its family's windows", () => {
  const window = (product: string, name: string, scope?: string) => ({ product, window: name, used_percent: 10, observed_ms: 1, scope });
  const usage: ProviderUsage[] = [{
    provider: "claude", account: "a",
    windows: [window("claude_code", "five_hour"), window("claude_code", "weekly_fable", "fable"), window("other", "x")],
  }];
  assert.deepEqual(usageFor(usage, opus)?.windows.map((w) => w.window), ["five_hour"]);
  assert.deepEqual(usageFor(usage, { ...opus, model: "claude-fable-5-1" })?.windows.map((w) => w.window), ["five_hour", "weekly_fable"]);
  assert.equal(usageFor(usage, gpt), null);
});

test("the same-cause line says which other tasks switch and which wait", () => {
  const sol = { ...gpt, model: "gpt-6.1-sol" };
  const astra = { ...gpt, model: "gpt-6-astra" };
  const fable = { ...opus, model: "claude-fable-5-2" };
  const other = (task_id: number, model: typeof gpt, patch: { waiting?: boolean; models?: (typeof gpt)[] } = {}) => ({
    task_id, title: `Task ${task_id}`, model, models: patch.models ?? [fable], resets_ms: new Date(2026, 0, 1, 14, 20).getTime(),
    waiting: patch.waiting ?? false,
  });
  const preview = (others: ReturnType<typeof other>[]) => sameCausePreview(others, sol, fable);
  assert.match(preview([other(1, sol), other(2, sol), other(3, astra)]), /^2 tasks switch to .+ · 1 task waits until .*14:20$/);
  // A question that does not offer the model waits; one already waiting is not counted.
  assert.match(preview([other(1, sol, { models: [] }), other(2, astra, { waiting: true })]), /^1 task waits until/);
  assert.match(preview([other(1, sol)]), /^1 task switches to /);
});

test("switching from a level to model-defined effort keeps the selected model usable", () => {
  assert.deepEqual(effortForModel({ model: gpt, effort: { kind: "model_defined" }, speeds: [] }, "high"),
    { kind: "model_defined" });
});
