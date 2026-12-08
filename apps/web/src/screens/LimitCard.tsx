// The usage-limit question (E38): what stopped and until when, and for the
// stopped role another connected model to continue with. The sheet head
// already names the role, so the card names it again only when another role
// hit the limit; other models show an account's usage once, not on every model
// of that account. The card also offers waiting for the reset, checking again
// after usage falls, or continuing to 100% at a Bremen cap. The composer's stop
// button stops the task. When other tasks wait on the same cause (E40), a
// switch, on by default, sends the switch or the wait to them too, and a line
// says beforehand which of them switch and which wait. When the stopped
// account is its subscription's default and another account offers the same
// model, Change default account… makes that account the default and the role
// continues on it (E39); a model fixed to an account stays.
import { useState } from "preact/hooks";
import {
  effortLevel, effortLevels, keepEffort, level, limitActionTitle, limitAnswer, limitChosen, limitWindow, sameCausePreview,
  usageBelowLimit, usageFor, type LimitFacts, type LimitPick,
} from "../app/effort";
import { effortTitle, modelTitle, sameModel, stamp, usageWindowLabel } from "../app/format";
import { providers } from "../app/model";
import type { TaskView } from "../app/taskView";
import { useCanAct, useSheetDraft } from "./paneHooks";
import { useStore, useStoreKeys } from "../app/store";
import type { Effort, LimitQuestion, ModelIdentity, ProviderUsage } from "../native/types";
import { Chooser, type ChoiceSection } from "../ui/Chooser";
import { Button, Copyable, Icon, UsageRefreshButton } from "../ui/common";
import { RoleMark } from "../ui/RoleTile";
import { EffortRow } from "../ui/RoleSettings";

// A changed question starts over with nothing picked; the pick lives in the
// sheet's draft until then.
// `asker` is the role the sheet head already names.
export function LimitCard({ task, question, asker }: { task: TaskView; question: LimitQuestion; asker: string }) {
  const model = task.app;
  const s = useStoreKeys(model.store, ["home"]);
  const waitingUntil = useStore(task.store, (state) => state.control?.waiting_until ?? null);
  const sameCause = useStore(task.store, (state) => state.control?.same_cause_limits ?? []);
  const canAct = useCanAct(task);
  const [{ pick, effort, sameCause: alsoOthers }, change] = useSheetDraft(task);
  const setPick = (value: LimitPick) => change((d) => { d.pick = value; });
  const setEffort = (value: Effort | null) => change((d) => { d.effort = value; });
  const toOthers = alsoOthers && sameCause.length > 0;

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
  const chosen = limitChosen(question, pick);
  const answer = limitAnswer(facts, pick, effort);
  const role = task.roleLabel(question.role);
  // Repeat the role only when another role hit the limit.
  const ownRole = role.name !== asker;
  const used = facts.used === null ? null : Math.round(facts.used);

  const stamped = stamp(question.resets_ms);
  // Continuing to 100% passes the cap the user saved, so it asks once more.
  const [confirming, setConfirming] = useState(false);
  const choose = (value: LimitPick) => {
    const reply = limitAnswer(facts, value, effort);
    if (reply && canAct) task.action({ kind: "answerLimit", choice: reply, sameCause: toOthers && value.kind === "wait" });
  };
  const switchAnswer = pick?.kind === "other" ? answer : null;
  // Other accounts that offer the stopped model, when the stopped account is
  // the default.
  const isDefault = s.home?.default_accounts?.[provider] === account && !question.chosen_for_task;
  const accounts = isDefault ? others.filter((c) => c.model.provider === provider && c.model.account !== account
    && c.model.product === question.model.product && c.model.model === question.model.model) : [];
  const cli = providers.info(provider)?.cli_name ?? providers.name(provider);
  const defaults = (): ChoiceSection[] => [{
    title: `Default ${cli} account`,
    choices: accounts.map((capability) => ({
      id: capability.model.account,
      title: capability.account_label ?? capability.model.account,
      detail: usageOf.get(capability.model)?.label,
      pick: () => {
        if (canAct) task.action({ kind: "answerLimit", choice: { choice: "default_account", account: capability.model.account }, sameCause: toOthers });
      },
    })),
  }];
  const models = (): ChoiceSection[] => [{
    choices: others.map((capability) => {
      const label = accountLabel(capability.model, question);
      const hot = usageOf.get(capability.model);
      return {
        id: `${capability.model.provider}/${capability.model.account}/${capability.model.model}`,
        title: label ? `${modelTitle(capability.model.model)} · ${label}` : modelTitle(capability.model.model),
        provider: capability.model.provider,
        detail: hot?.shown ? hot.label : undefined,
        selected: pick?.kind === "other" && sameModel(pick.model, capability.model),
        pick: () => {
          setPick({ kind: "other", model: capability.model });
          setEffort(keepEffort(question.effort, capability));
        },
      };
    }),
  }];
  // Product decision: the card says what stopped and offers, per stopped role,
  // another connected model in one row (the role, its model struck out, an
  // arrow, the model to continue with). Continuing with it is the main step;
  // waiting for the reset is the next; continuing to 100% at a Bremen cap or
  // checking again once usage fell are quiet steps at the right. Each answers
  // in one press, except continuing to 100%: it passes the user's saved cap,
  // so the row turns into a confirm (Continue / Cancel) first.
  return (
    <div class="limit-card">
      <div class="card-text">
        {facts.waitingNow ? `Waiting for the reset at ${stamped}. ${role.name} continues on its own.`
          : others.length > 0 ? `${ownRole ? role.name : "This role"} stops until then. Only this task changes.`
            : `${ownRole ? role.name : "This role"} stops until then.`}
      </div>
      {question.reason ? <Copyable class="limit-reason" text={question.reason} /> : null}
      {others.length > 0 ? (
        <div class="limit-swaps">
          <div class="limit-swap">
            <span class="limit-swap-role">{role.symbol ? <RoleMark symbol={role.symbol} size={14} /> : null}{role.name}</span>
            <span class="limit-swap-from">{modelTitle(question.model.model)}</span>
            <span class="fog"><Icon name="arrowRight" size={10} /></span>
            <Chooser width={260} tactile="plain" label={`Model and effort for ${role.name}`} disabled={!canAct} sections={models}
              footer={chosen ? <EffortRow levels={effortLevels(chosen.effort)} value={effortLevel(effort)}
                choose={(value) => setEffort(level(value))} /> : undefined}>
              <span class="limit-swap-to">
                <span class={chosen ? undefined : "fog"}>{chosen ? modelTitle(chosen.model.model) : "Choose a model"}</span>
                {effortLevel(effort) ? <span class="fog">{effortTitle(effortLevel(effort)!)}</span> : null}
                <span class="fog"><Icon name="chevronDown" size={8} /></span>
              </span>
            </Chooser>
          </div>
          {chosen?.effort.kind === "levels" && effort === null ? (
            <div class="limit-effort fog">Choose an effort this model supports</div>
          ) : null}
        </div>
      ) : null}
      {sameCause.length > 0 ? (
        <div class="limit-others">
          <label class="limit-others-line">
            <input type="checkbox" class="settings-toggle" {...{ switch: true }} checked={alsoOthers} disabled={!canAct}
              onChange={(event) => { const on = event.currentTarget.checked; change((d) => { d.sameCause = on; }); }} />
            <span class="limit-others-text">
              Same for {sameCause.length} other {sameCause.length === 1 ? "task" : "tasks"} waiting on {providers.name(provider)}
              <span class="fog"> · {sameCause.map((other) => other.title).join(", ")}</span>
            </span>
          </label>
          {alsoOthers ? <div class="limit-others-preview fog">Applies to a model switch, a new default account and Wait. Other choices change this task only.</div> : null}
          {toOthers && chosen ? <div class="limit-others-preview fog">{sameCausePreview(sameCause, question.model, chosen.model)}</div> : null}
        </div>
      ) : null}
      {confirming ? (
        <div class="card-actions limit-confirm">
          <span class="limit-confirm-text">Use up to 100% of {span ? `the ${span} window` : "this window"} until {stamped}?</span>
          <Button tactile="solid" class="card-primary" disabled={!canAct} why={task.whyNot()}
            onClick={() => { setConfirming(false); choose({ kind: "continueTo100" }); }}>Continue</Button>
          <Button tactile="ghost" class="card-secondary" onClick={() => setConfirming(false)}>Cancel</Button>
        </div>
      ) : (
      <div class="card-actions">
        {others.length > 0 ? (
          <Button tactile="solid" class="card-primary" disabled={switchAnswer === null || !canAct}
            onClick={() => { if (switchAnswer && canAct) task.action({ kind: "answerLimit", choice: switchAnswer, sameCause: toOthers }); }}>
            {limitActionTitle(pick?.kind === "other" ? pick : { kind: "other", model: question.model }, below)}
          </Button>
        ) : null}
        {!facts.waitingNow ? (
          <Button tactile={others.length > 0 ? "ghost" : "solid"} class={others.length > 0 ? "card-secondary" : "card-primary"}
            disabled={!canAct} why={task.whyNot()} onClick={() => choose({ kind: "wait" })}>Wait until {stamped}</Button>
        ) : null}
        <span class="card-quiet">
          {below ? (
            <Button tactile="ghost" class="card-tertiary" disabled={!canAct} why={task.whyNot()} tip={used !== null ? `Current ${named}usage ${used}%` : undefined}
              onClick={() => { if (canAct) task.action({ kind: "answerLimit", choice: { choice: "retry" } }); }}>Check and continue</Button>
          ) : question.can_continue ? (
            <Button tactile="ghost" class="card-tertiary" disabled={!canAct} why={task.whyNot()}
              tip={used !== null ? `${named}${used}% → 100%. Your saved cap stays the same` : "Your saved cap stays the same"}
              onClick={() => setConfirming(true)}>Continue to 100%</Button>
          ) : null}
          {accounts.length > 0 ? (
            <Chooser width={240} tactile="ghost" label="Change default account" disabled={!canAct} sections={defaults}>
              Change default account…
            </Chooser>
          ) : null}
          {usage ? <UsageRefreshButton model={model} usages={[usage]} /> : null}
        </span>
      </div>
      )}
    </div>
  );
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
