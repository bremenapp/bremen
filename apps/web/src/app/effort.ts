// Effort values as the wire carries them, and the limit card's rules, kept apart
// from the card so tests reach them.
import { modelTitle, sameModel, stamp, usageWindowLabel } from "./format";
import type { LimitChoice } from "../native/requests";
import type {
  Effort, EffortSupport, LimitQuestion, ModelCapability, ModelIdentity, ProviderUsage, SameCauseLimit,
} from "../native/types";

// The level an effort names; older records store a bare string, and a model's
// own choice names none.
export function effortLevel(effort: Effort | null | undefined): string | null {
  if (effort == null) return null;
  if (typeof effort === "string") return effort;
  return effort.kind === "level" ? effort.value : null;
}
export function sameEffort(a: Effort | null | undefined, b: Effort | null | undefined): boolean {
  const key = (effort: Effort | null | undefined) => effortLevel(effort) ?? (effort == null ? null : "model_defined");
  return key(a) === key(b);
}
export function level(value: string): Effort {
  return { kind: "level", value };
}
function supportsEffort(support: EffortSupport, effort: Effort): boolean {
  if (support.kind === "model_defined") return typeof effort !== "string" && effort.kind === "model_defined";
  const value = effortLevel(effort);
  return value !== null && support.values.includes(value);
}
export function effortLevels(support: EffortSupport | undefined): readonly string[] {
  return support?.kind === "levels" ? support.values : [];
}

// A model picked for a role: the CLI's default effort, or the current one when
// the new model also supports it. A CLI may omit its default.
export function effortForModel(chosen: ModelCapability, current: Effort | null | undefined): Effort | null {
  return chosen.default_effort ?? (current != null && supportsEffort(chosen.effort, current) ? current : null);
}

// The usage windows that limit one model: its product, and its family when a
// window is scoped to one (Claude's Fable weekly allowance).
export function usageFor(usage: readonly ProviderUsage[], identity: ModelIdentity): ProviderUsage | null {
  const saved = usage.find((u) => u.provider === identity.provider && u.account === identity.account);
  if (!saved) return null;
  const model = identity.model.toLowerCase();
  return {
    ...saved,
    windows: saved.windows.filter((w) => w.product === identity.product && (w.scope == null || model.includes(w.scope.toLowerCase()))),
  };
}

// The window a limit question stopped at, as "5h" or "Fable 7d"; nil when no
// reading names it.
export function limitWindow(usage: readonly ProviderUsage[], question: LimitQuestion): string | null {
  const window = usageFor(usage, question.model)?.windows.find((w) => w.window === question.window);
  return window ? usageWindowLabel(window) : null;
}

// What the user picked on the limit card. Waiting for the reset is the default
// while the app runs; nothing is picked ahead of the user.
export type LimitPick = { readonly kind: "continueTo100" } | { readonly kind: "wait" } | { readonly kind: "other"; readonly model: ModelIdentity };

export interface LimitFacts {
  readonly question: LimitQuestion;
  // The hit window's reading, if the provider reported one.
  readonly used: number | null;
  // The saved Bremen ceiling for the hit window.
  readonly cap: number | null;
  // The wait is running in this app session; after a relaunch it is only saved.
  readonly waitingNow: boolean;
}

// A lower display reading offers a retry, not proof that execution is allowed.
// The provider's rejection can remain in force until this window resets.
export function usageBelowLimit(facts: LimitFacts): boolean {
  if (facts.used === null) return false;
  return facts.used < (facts.question.can_continue ? (facts.cap ?? 100) : 100);
}

// The effort carries over only when the new model offers it.
export function keepEffort(effort: Effort | null | undefined, capability: ModelCapability): Effort | null {
  if (capability.effort.kind === "model_defined") return { kind: "model_defined" };
  const value = effortLevel(effort);
  return value !== null && capability.effort.values.includes(value) ? level(value) : null;
}

export function limitActionTitle(pick: LimitPick | null, below: boolean): string {
  switch (pick?.kind) {
    case "continueTo100": return "Continue to 100%";
    case "wait": return "Wait";
    case "other": return "Continue with this model";
    default: return below ? "Check and continue" : "Choose one";
  }
}

export function limitChosen(question: LimitQuestion, pick: LimitPick | null): ModelCapability | null {
  if (pick?.kind !== "other") return null;
  return question.models.find((c) => sameModel(c.model, pick.model)) ?? null;
}

// The answer to send, or null while the card cannot answer yet.
export function limitAnswer(facts: LimitFacts, pick: LimitPick | null, effort: Effort | null): LimitChoice | null {
  switch (pick?.kind) {
    case "continueTo100": return { choice: "continue_to_100" };
    case "wait": return facts.waitingNow ? null : { choice: "wait" };
    case "other": {
      const chosen = limitChosen(facts.question, pick);
      if (chosen?.effort.kind === "model_defined") return { choice: "switch", model: pick.model, effort: { kind: "model_defined" } };
      if (chosen?.effort.kind === "levels" && effort === null) return null;
      return effort === null ? { choice: "switch", model: pick.model } : { choice: "switch", model: pick.model, effort };
    }
    default: return usageBelowLimit(facts) ? { choice: "retry" } : null;
  }
}

// What a switch to `to` does to the other tasks, as "2 tasks switch to Opus 5.5
// · 1 waits until 14:20": a task stopped on the same model switches when its
// question offers `to`; any other waits for its reset, unless it already does.
export function sameCausePreview(others: readonly SameCauseLimit[], stopped: ModelIdentity, to: ModelIdentity): string {
  const switching = others.filter((o) => sameModel(o.model, stopped) && o.models.some((m) => sameModel(m, to)));
  const waiting = others.filter((o) => !switching.includes(o) && !o.waiting);
  const tasks = (n: number) => `${n} ${n === 1 ? "task" : "tasks"}`;
  const parts = [];
  if (switching.length > 0) parts.push(`${tasks(switching.length)} ${switching.length === 1 ? "switches" : "switch"} to ${modelTitle(to.model)}`);
  if (waiting.length > 0) {
    const until = stamp(Math.max(...waiting.map((o) => o.resets_ms)));
    parts.push(`${tasks(waiting.length)} ${waiting.length === 1 ? "waits" : "wait"} until ${until}`);
  }
  return parts.join(" · ");
}
