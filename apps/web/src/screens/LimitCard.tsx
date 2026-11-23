// The usage-limit question (the Limit card board): the model that hit a cap and
// its windows against the saved ceilings. The sheet head already names the role,
// so the card names it only when another role hit the limit; other models show
// an account's usage once, not on every model of that account. Waiting for the reset is
// the default while the app runs; the card offers what else the user can do:
// check again after usage falls, switch account or model, or continue to 100%
// at a Bremen cap. The composer's stop button stops the task.
import type { ComponentChildren } from "preact";
import {
  effortLevel, effortLevels, keepEffort, level, limitActionTitle, limitAnswer, limitChosen, limitWindow, usageBelowLimit, usageFor,
  type LimitFacts, type LimitPick,
} from "../app/effort";
import { effortTitle, modelTitle, sameModel, stamp, usageWindowLabel } from "../app/format";
import { providers } from "../app/model";
import type { TaskView } from "../app/taskView";
import { useCanAct, useSheetDraft } from "./paneHooks";
import { useStore, useStoreKeys } from "../app/store";
import type { Effort, LimitQuestion, ModelIdentity, ProviderUsage } from "../native/types";
import { Chooser } from "../ui/Chooser";
import { Button, Copyable, Icon, ProviderMark, providerTint, UsageRefreshButton } from "../ui/common";
import { UsageCells, usageOver } from "../ui/UsageCells";
import { RoleMark } from "../ui/RoleTile";

// A changed question starts over with nothing picked; the pick lives in the
// sheet's draft until then.
// `asker` is the role the sheet head already names.
export function LimitCard({ task, question, asker }: { task: TaskView; question: LimitQuestion; asker: string }) {
  const model = task.app;
  const s = useStoreKeys(model.store, ["home"]);
  const waitingUntil = useStore(task.store, (state) => state.control?.waiting_until ?? null);
  const canAct = useCanAct(task);
  const [{ pick, effort }, change] = useSheetDraft(task);
  const setPick = (value: LimitPick) => change((d) => { d.pick = value; });
  const setEffort = (value: Effort | null) => change((d) => { d.effort = value; });

  const { provider, account } = question.model;
  const usage = usageFor(s.home?.usage ?? [], question.model);
  const hit = usage?.windows.find((w) => w.window === question.window) ?? null;
  const capOf = (window: string) => model.cap(provider, account, window);
  const facts: LimitFacts = {
    question,
    used: hit?.used_percent ?? null,
    cap: question.window ? capOf(question.window) : null,
    waitingNow: question.waiting && waitingUntil != null,
  };
  const below = usageBelowLimit(facts);
  // Names the window, as "5h ", wherever the card quotes its numbers.
  const span = limitWindow(s.home?.usage ?? [], question);
  const named = span ? `${span} ` : "";
  const others = question.models.filter((c) => !sameModel(c.model, question.model));
  const usageOf = usageLabels(s.home?.usage ?? [], usage, others.map((c) => c.model));
  // Another account of the same provider is on offer, not only other models.
  const otherAccounts = question.models.some((c) => c.model.provider === provider && c.model.account !== account);
  const chosen = limitChosen(question, pick);
  const answer = limitAnswer(facts, pick, effort);
  const role = task.roleLabel(question.role);
  // Repeat the role only when another role hit the limit.
  const ownRole = role.name !== asker;
  const used = facts.used === null ? null : Math.round(facts.used);
  // Red only when this window passed the saved cap; a provider-side limit can stop work before it.
  const over = facts.cap !== null && facts.used !== null && facts.used >= facts.cap;

  return (
    <div class="limit-card">
      <div class="limit-head">
        <div class="limit-line">
          <span class="fog"><Icon name="gauge" size={13} /></span>
          {ownRole && (
            <>
              {role.symbol ? <RoleMark symbol={role.symbol} size={15} /> : null}
              <span class="limit-role">{role.name}</span>
            </>
          )}
          <ProviderMark provider={provider} size={6} />
          <span class={ownRole ? "limit-model" : "limit-role"}>{modelTitle(question.model.model)}</span>
          <span class="spacer" />
          {facts.cap !== null ? <span class={`limit-cap mono${over ? " red" : ""}`}>{span ? `${span} cap` : "Cap"} {Math.round(facts.cap)}%</span> : null}
          {usage ? <UsageRefreshButton model={model} usages={[usage]} /> : null}
        </div>
        {question.reason ? <Copyable class="limit-reason" text={question.reason} /> : null}
        {/* The task stays paused or waiting until admission checks allow it to
            run; a reason already says it stopped at the limit. */}
        {facts.waitingNow && (
          <div class="limit-line">
            <span class="fog"><Icon name="clock" size={12} /></span>
            <span class="limit-status">Waiting for the reset at {stamp(question.resets_ms)}</span>
            <span class="limit-status fog">Continues on its own</span>
          </div>
        )}
        {!facts.waitingNow && !question.reason && <div class="limit-line"><span class="limit-status">Paused at the limit</span></div>}
        {/* Windows the provider reported no usage for say nothing about this limit. */}
        {(usage?.windows ?? []).filter((w) => w.used_percent != null || w.window === question.window).map((window) => (
          <Meter key={window.window} window={window} cap={capOf(window.window)} tint={providerTint(provider)} />
        ))}
      </div>
      {question.can_continue && !below ? (
        <Option on={pick?.kind === "continueTo100"} title="Continue to 100%"
          detail={used !== null ? `Current ${named}usage ${used}%` : undefined} choose={() => setPick({ kind: "continueTo100" })}>
          {used !== null ? <span class="limit-trailing mono">{named}{used} → 100%</span> : null}
        </Option>
      ) : null}
      {!facts.waitingNow ? (
        <Option on={pick?.kind === "wait"} title="Wait for reset" detail={`Resets at ${stamp(question.resets_ms)}`}
          choose={() => setPick({ kind: "wait" })}>
          <span class="limit-trailing">{stamp(question.resets_ms)}</span>
        </Option>
      ) : null}
      {others.length > 0 ? (
        <div class={`limit-others${pick?.kind === "other" ? " on" : ""}`}>
          <div class="limit-option-line">
            <Radio on={pick?.kind === "other"} />
            <span class="limit-option-title">{otherAccounts ? "Switch account or model" : "Switch model"}</span>
          </div>
          {others.map((capability) => {
            const on = pick?.kind === "other" && sameModel(pick.model, capability.model);
            const label = accountLabel(capability.model, question);
            const hot = usageOf.get(capability.model);
            return (
              <Button key={`${capability.model.provider}/${capability.model.account}/${capability.model.model}`}
                class={`limit-model-row${on ? " on" : ""}`} aria-pressed={on}
                aria-label={[providers.name(capability.model.provider), modelTitle(capability.model.model), label, hot?.label].filter(Boolean).join(", ")}
                onClick={() => {
                  setPick({ kind: "other", model: capability.model });
                  setEffort(keepEffort(question.effort, capability));
                }}>
                <ProviderMark provider={capability.model.provider} size={7} />
                <span>{modelTitle(capability.model.model)}</span>
                {label ? <span class="fog">· {label}</span> : null}
                <span class="spacer" />
                {hot?.shown ? <span class="fog">{hot.label}</span> : null}
              </Button>
            );
          })}
          {chosen?.effort.kind === "levels" ? (
            <div class="limit-effort">
              <span class="limit-effort-label">effort</span>
              <Chooser width={180} tactile="plain" sections={() => [{
                choices: effortLevels(chosen.effort).map((value) => ({
                  id: value, title: effortTitle(value), selected: effortLevel(effort) === value, pick: () => setEffort(level(value)),
                })),
              }]}>
                <span class="limit-effort-chip">
                  <span class={effort === null ? "fog" : undefined}>{effortTitle(effortLevel(effort) ?? "") || "Choose"}</span>
                  <span class="fog"><Icon name="chevronUpDown" size={9} /></span>
                </span>
              </Chooser>
              {effort === null ? <span class="fog">Choose an effort this model supports</span> : null}
            </div>
          ) : null}
        </div>
      ) : null}
      <div class="sheet-footer limit-footer">
        <span class="fog">Your saved cap stays the same</span>
        <span class="spacer" />
        <Button tactile="solid" class={`sheet-answer${answer !== null && canAct ? " on" : ""}`} disabled={answer === null || !canAct}
          onClick={() => { if (answer) task.action({ kind: "answerLimit", choice: answer }); }}>
          {limitActionTitle(pick, below)}
        </Button>
      </div>
    </div>
  );
}

// The window's cells as the sidebar draws them, with the saved cap marked.
function Meter({ window, cap, tint }: { window: ProviderUsage["windows"][number]; cap: number | null; tint: string }) {
  const used = window.used_percent ?? null;
  const over = usageOver(used, cap);
  const clamp = (value: number) => Math.min(Math.max(value, 0), 100);
  return (
    <div class="limit-meter">
      <span class="limit-meter-label">{usageWindowLabel(window)}</span>
      <span class="limit-meter-bar">
        <UsageCells used={used} cap={cap} tint={tint} height={6} />
        {cap !== null ? <span class="limit-meter-cap" style={{ left: `calc(${clamp(cap)}% - 1px)` }} /> : null}
      </span>
      <span class={`limit-meter-percent mono${over ? " red" : ""}`}>{used === null ? "Unknown" : `${Math.round(used)}%`}</span>
    </div>
  );
}

function Option({ on, title, detail, choose, children }: {
  on: boolean; title: string; detail?: string; choose: () => void; children?: ComponentChildren;
}) {
  return (
    <Button class={`limit-option${on ? " on" : ""}`} aria-pressed={on} aria-label={[title, detail].filter(Boolean).join(", ")} onClick={choose}>
      <Radio on={on} />
      <span class="limit-option-title">{title}</span>
      <span class="spacer" />
      {children}
    </Button>
  );
}

function Radio({ on }: { on: boolean }) {
  return <span class={`limit-radio${on ? " on" : ""}`} />;
}

// The account a model runs on, when its provider has more than one.
function accountLabel(identity: ModelIdentity, question: LimitQuestion): string | null {
  const accounts = new Set(question.models.filter((c) => c.model.provider === identity.provider).map((c) => c.model.account));
  if (accounts.size < 2) return null;
  return question.models.find((c) => sameModel(c.model, identity))?.account_label ?? "Default";
}

// Each other model's fullest window, as "5h 82%". An account-wide window is
// shown once: not when the meters above show it, and only on the first model
// of its account. Labels name it either way.
function usageLabels(usages: readonly ProviderUsage[], current: ProviderUsage | null, models: readonly ModelIdentity[]) {
  const key = (u: ProviderUsage, w: ProviderUsage["windows"][number]) => `${u.provider}/${u.account}/${w.product}/${w.window}`;
  const seen = new Set((current?.windows ?? []).filter((w) => w.scope == null).map((w) => key(current!, w)));
  const labels = new Map<ModelIdentity, { label: string; shown: boolean }>();
  for (const identity of models) {
    const usage = usageFor(usages, identity);
    const top = usage?.windows.reduce<ProviderUsage["windows"][number] | null>(
      (best, w) => ((w.used_percent ?? -1) >= (best?.used_percent ?? -1) ? w : best), null);
    if (!usage || top?.used_percent == null) continue;
    const wide = top.scope == null ? key(usage, top) : null;
    labels.set(identity, { label: `${usageWindowLabel(top)} ${Math.round(top.used_percent)}%`, shown: wide === null || !seen.has(wide) });
    if (wide) seen.add(wide);
  }
  return labels;
}
