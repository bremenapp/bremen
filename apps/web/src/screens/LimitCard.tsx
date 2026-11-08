// The usage-limit question (the Limit card board): the role and model that hit
// a cap and its windows against the saved ceilings. Waiting for the reset is
// the default while the app runs; the card offers what else the user can do:
// check again after usage falls, switch account or model, or continue to 100%
// at a Bremen cap. The composer's stop button stops the task.
import type { ComponentChildren } from "preact";
import { useState } from "preact/hooks";
import {
  effortLevel, effortLevels, keepEffort, level, limitActionTitle, limitAnswer, limitChosen, usageBelowLimit, usageFor,
  type LimitFacts, type LimitPick,
} from "../app/effort";
import { modelTitle, sameModel, stamp, usageWindowLabel } from "../app/format";
import { providers } from "../app/model";
import type { TaskView } from "../app/taskView";
import { useCanAct } from "./paneHooks";
import { useStore, useStoreKeys } from "../app/store";
import type { Effort, LimitQuestion, ModelIdentity, ProviderUsage } from "../native/types";
import { Chooser } from "../ui/Chooser";
import { Button, Copyable, Icon, ProviderMark, UsageRefreshButton } from "../ui/common";
import { RoleMark } from "../ui/RoleTile";

// A changed question starts over with nothing picked (WaitSheet keys it).
export function LimitCard({ task, question }: { task: TaskView; question: LimitQuestion }) {
  const model = task.app;
  const s = useStoreKeys(model.store, ["home"]);
  const waitingUntil = useStore(task.store, (state) => state.control?.waiting_until ?? null);
  const canAct = useCanAct(task);
  const [pick, setPick] = useState<LimitPick | null>(null);
  const [effort, setEffort] = useState<Effort | null>(null);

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
  const others = question.models.filter((c) => !sameModel(c.model, question.model));
  // Another account of the same provider is on offer, not only other models.
  const otherAccounts = question.models.some((c) => c.model.provider === provider && c.model.account !== account);
  const chosen = limitChosen(question, pick);
  const answer = limitAnswer(facts, pick, effort);
  const role = task.roleLabel(question.role);
  const used = facts.used === null ? null : Math.round(facts.used);
  // Red only when this window passed the saved cap; a provider-side limit can stop work before it.
  const over = facts.cap !== null && facts.used !== null && facts.used >= facts.cap;

  return (
    <div class="limit-card">
      <div class="limit-head">
        <div class="limit-line">
          <Icon name="gauge" size={13} />
          {role.symbol ? <RoleMark symbol={role.symbol} size={15} /> : null}
          <span class="limit-role">{role.name}</span>
          <ProviderMark provider={provider} size={6} />
          <span class="limit-model">{modelTitle(question.model.model)}</span>
          <span class="spacer" />
          {facts.cap !== null ? <span class={`limit-cap mono${over ? " red" : ""}`}>Cap {Math.round(facts.cap)}%</span> : null}
        </div>
        {question.reason ? <Copyable text={question.reason}><div class="limit-reason">{question.reason}</div></Copyable> : null}
        {/* The task stays paused or waiting until admission checks allow it to run. */}
        <div class="limit-line">
          {facts.waitingNow ? (
            <>
              <span class="fog"><Icon name="clock" size={12} /></span>
              <span class="limit-status">Waiting for the reset at {stamp(question.resets_ms)}</span>
              <span class="limit-status fog">Continues on its own</span>
            </>
          ) : <span class="limit-status">Paused at the limit</span>}
          <span class="spacer" />
          {usage ? <UsageRefreshButton model={model} usages={[usage]} /> : null}
        </div>
        {/* Windows the provider reported no usage for say nothing about this limit. */}
        {(usage?.windows ?? []).filter((w) => w.used_percent != null || w.window === question.window).map((window) => (
          <Meter key={window.window} window={window} cap={capOf(window.window)} />
        ))}
      </div>
      {question.can_continue && !below ? (
        <Option on={pick?.kind === "continueTo100"} title="Continue to 100%"
          detail={used !== null ? `Current usage ${used}%` : undefined} choose={() => setPick({ kind: "continueTo100" })}>
          {used !== null ? <span class="limit-trailing mono">{used} → 100%</span> : null}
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
            const hot = hottest(usageFor(s.home?.usage ?? [], capability.model));
            return (
              <Button key={`${capability.model.provider}/${capability.model.account}/${capability.model.model}`}
                class={`limit-model-row${on ? " on" : ""}`} aria-pressed={on}
                aria-label={[providers.name(capability.model.provider), modelTitle(capability.model.model), label, hot].filter(Boolean).join(", ")}
                onClick={() => {
                  setPick({ kind: "other", model: capability.model });
                  setEffort(keepEffort(question.effort, capability));
                }}>
                <ProviderMark provider={capability.model.provider} size={7} />
                <span>{modelTitle(capability.model.model)}</span>
                {label ? <span class="fog">· {label}</span> : null}
                <span class="spacer" />
                {hot ? <span class="fog">{hot}</span> : null}
              </Button>
            );
          })}
          {chosen?.effort.kind === "levels" ? (
            <div class="limit-effort">
              <span class="limit-effort-label">effort</span>
              <Chooser width={180} tactile="plain" sections={() => [{
                choices: effortLevels(chosen.effort).map((value) => ({
                  id: value, title: value, selected: effortLevel(effort) === value, pick: () => setEffort(level(value)),
                })),
              }]}>
                <span class="limit-effort-chip">
                  <span class={effort === null ? "fog" : undefined}>{effortLevel(effort) ?? "Choose"}</span>
                  <span class="fog"><Icon name="chevronUpDown" size={9} /></span>
                </span>
              </Chooser>
              {effort === null ? <span class="fog">Choose an effort this model supports</span> : null}
            </div>
          ) : null}
        </div>
      ) : null}
      <div class="limit-footer">
        <span class="fog">Your saved cap stays the same</span>
        <span class="spacer" />
        <Button tactile="solid" class="limit-answer" disabled={answer === null || !canAct}
          onClick={() => { if (answer) task.action({ kind: "answerLimit", choice: answer }); }}>
          {limitActionTitle(pick, below)}
        </Button>
      </div>
    </div>
  );
}

function Meter({ window, cap }: { window: ProviderUsage["windows"][number]; cap: number | null }) {
  const used = window.used_percent ?? null;
  const over = used !== null && cap !== null && used >= cap;
  const clamp = (value: number) => Math.min(Math.max(value, 0), 100);
  return (
    <div class="limit-meter">
      <span class="limit-meter-label">{usageWindowLabel(window)}</span>
      <span class="limit-meter-bar">
        <span class="limit-meter-track" />
        {used !== null ? <span class={`limit-meter-fill${over ? " over" : ""}`} style={{ width: `${clamp(used)}%` }} /> : null}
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

// A model's fullest window, as "5h 82%".
function hottest(usage: ProviderUsage | null): string | null {
  const top = usage?.windows.reduce<ProviderUsage["windows"][number] | null>(
    (best, w) => ((w.used_percent ?? -1) >= (best?.used_percent ?? -1) ? w : best), null);
  if (top?.used_percent == null) return null;
  return `${usageWindowLabel(top)} ${Math.round(top.used_percent)}%`;
}
