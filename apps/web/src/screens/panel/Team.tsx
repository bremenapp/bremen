// The panel's Team tab: the task's roles in the team's order, each with its
// mark, name, reported tokens and the model and effort it runs with in this
// task, then the accounts the task uses. A working role's mark has the arc.
// A role that has run opens its latest call as the panel's role tab; the
// Lead's own conversation is the thread. In a team task each role's model is
// a chip that changes the role's model and effort for this task only. An Auto
// team not yet saved offers Save team.
//
// The tab reads the report and crew the task view already keeps, and the
// model list Teams reads.
import { useEffect, useMemo, useRef } from "preact/hooks";
import { effortLevel, level } from "../../app/effort";
import { effortTitle, modelTitle, tokenCount } from "../../app/format";
import { useStore, useStoreKeys } from "../../app/store";
import { roleMember, sameAttempts, teamRoles, workingAttempts, type TeamRole } from "../../app/teamRoles";
import type { TaskView } from "../../app/taskView";
import { rowTitle } from "../../app/text";
import type { AccountLabel } from "../../native/types";
import { modelSections, openUnder } from "../../ui/Chooser";
import { EffortRow, effortLevelsFor, pickModel } from "../../ui/RoleSettings";
import { RoleTile } from "../../ui/RoleTile";
import { Glyph, Icon, providerLetter } from "../../ui/common";
import { SaveTeam, saveState } from "../thread/Result";

export function TeamPanel({ view }: { view: TaskView }) {
  const report = useStore(view.store, (s) => s.report);
  const crew = useStore(view.store, (s) => s.taskCrew);
  const row = useStore(view.app.store, (s) => view.app.taskRow(view.id, s));
  const busy = useStore(view.app.store, (s) => s.busy);
  const working = useStore(view.store, (s) => workingAttempts(s.control, s.report), sameAttempts);
  const roles = useMemo(() => teamRoles(report, crew, working, (id) => view.roleLabel(id)), [report, crew, working]);
  const accounts = useMemo(() => usedAccounts(roles, report?.account_labels ?? []), [roles, report]);
  // Product decision: Save team as on the result card.
  const saving = saveState(row ?? null, crew);
  // A chat changes its model in the composer; a role the task's team lost has none to change.
  const changeable = (role: TeamRole) => !row?.alone && role.model !== null && (crew?.members.some((m) => m.id === role.id) ?? false);
  const open = (role: TeamRole) => {
    const latest = role.calls.at(-1);
    if (!latest) return;
    view.openCall(latest.attempt);
  };
  return (
    <div class="panel-scroll team">
      <div class="team-head">
        <span>This task's team</span>
        <span class="spacer" />
        {saving ? <SaveTeam task={view} crew={saving} name={row ? rowTitle(row) : ""} class="team-save" disabled={busy} /> : null}
      </div>
      {roles.map((role) => {
        const opens = !role.lead && role.calls.length > 0;
        // The Lead's mark breathes; a working role's row is also filled.
        const lit = role.working && !role.lead;
        const tokens = role.tokens === null ? null : tokenCount(role.tokens);
        const line = (
          <span class="team-line">
            <RoleTile symbol={role.symbol ?? "nodes"} size={14} working={role.working} bare />
            <span class="team-name">{role.name}</span>
            <span class="spacer" />
            <span class="team-tokens">{tokens ?? "–"}</span>
          </span>
        );
        const usage = tokens !== null ? `${tokens} tokens` : role.calls.length ? "tokens not reported" : "not started";
        const label = [role.name, role.working && "working", usage].filter(Boolean).join(", ");
        return (
          <div key={role.id} class={`team-role${lit ? " working" : ""}`}>
            {opens ? (
              <button type="button" class="team-open" aria-label={label} data-tip={`Open ${role.name}'s latest call`}
                onClick={() => open(role)}>{line}</button>
            ) : <span class="team-open" aria-label={label}>{line}</span>}
            {role.model ? (
              <span class="team-model-line">
                {changeable(role) ? <ModelChip view={view} role={role} /> : <span class="team-model"><ModelLabel role={role} /></span>}
                <ModelScope scope={roleMember(crew, role.id)?.scope} />
              </span>
            ) : null}
          </div>
        );
      })}
      {accounts.length > 0 ? (
        <div class="team-accounts" aria-label="Accounts">
          <Glyph kind="person" size={12} />
          {accounts.map((account) => (
            <span key={`${account.provider}:${account.account}`} class="team-account">
              <span class="usage-tile">{providerLetter(account.provider)}</span>{account.label}
            </span>
          ))}
        </div>
      ) : null}
    </div>
  );
}

// Where the chip's model comes from, beside it (E09).
function ModelScope({ scope }: { scope: "role" | "team" | "this task" | null | undefined }) {
  if (!scope) return null;
  return <span class="team-scope" data-tip="Where this model comes from">{scope}</span>;
}

function ModelLabel({ role }: { role: TeamRole }) {
  return (
    <>
      <span>{role.model ? modelTitle(role.model.model) : ""}</span>
      {role.effort ? <span class="fog">{effortTitle(effortLevel(role.effort) ?? "")}</span> : null}
    </>
  );
}

// Product decision: the chip opens the model list with the model's effort
// levels and "From the next call, this task only." under it (E56). A pick
// changes this task's role from its next call; the saved team keeps its
// models. ⌘K's "Change <role>'s model" opens the same list.
function ModelChip({ view, role }: { view: TaskView; role: TeamRole }) {
  const app = useStoreKeys(view.app.store, ["crews"]);
  const asked = useStore(view.store, (s) => s.roleChip === role.id);
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => { if (app.crews === null) view.app.loadCrews(); }, []);
  const open = () => {
    if (!button.current) return;
    openUnder(button.current, {
      width: 260, filterPrompt: "Search models",
      sections: modelSections(view.app.modelChoices(), role.model,
        (chosen) => pickModel(chosen, role.effort, (model, effort) => view.setRoleModel(role.id, model, effort)),
        view.app.accountProblemTitle, view.app.waitingModels()),
      footer: <ChipEffort view={view} role={role.id} />,
    });
  };
  // Once the model list has arrived, so the chip never opens empty.
  useEffect(() => {
    if (!asked || app.crews === null) return;
    view.closeRoleChip();
    open();
  }, [asked, app.crews]);
  return (
    <button ref={button} type="button" class="tactile row team-model team-chip" aria-haspopup="listbox"
      aria-label={`${role.name}'s model in this task`} onClick={open}>
      <ModelLabel role={role} />
      <span class="quiet"><Icon name="chevronDown" size={8} /></span>
    </button>
  );
}

// The chip list's foot: the effort levels the role's current model offers
// and when a change applies.
function ChipEffort({ view, role }: { view: TaskView; role: string }) {
  const member = useStore(view.store, (s) => roleMember(s.taskCrew, role));
  const app = useStoreKeys(view.app.store, ["crews"]);
  const model = member?.model ?? null;
  return (
    <EffortRow levels={effortLevelsFor(view.app.modelChoices(app), model)} value={effortLevel(member?.effort)}
      note="From the next call, this task only."
      choose={model ? (value) => view.setRoleModel(role, model, level(value)) : undefined} />
  );
}

// The accounts the task's roles run on, once each, named as the task saved
// them; an account without a saved name is left out rather than guessed.
function usedAccounts(roles: readonly TeamRole[], labels: readonly AccountLabel[]): AccountLabel[] {
  const seen = new Map<string, AccountLabel>();
  for (const role of roles) {
    const model = role.model;
    if (!model) continue;
    const label = labels.find((l) => l.provider === model.provider && l.account === model.account);
    if (label) seen.set(`${label.provider}:${label.account}`, label);
  }
  return [...seen.values()];
}
