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
import { effortForModel, effortLevel, level } from "../../app/effort";
import { effortTitle, modelTitle, tokenCount } from "../../app/format";
import { useStore, useStoreKeys } from "../../app/store";
import { sameAttempts, teamRoles, workingAttempts, type TeamRole } from "../../app/teamRoles";
import type { TaskView } from "../../app/taskView";
import { rowTitle } from "../../app/text";
import type { AccountLabel } from "../../native/types";
import { modelSections, openUnder } from "../../ui/Chooser";
import { EffortControl, effortLevelsFor } from "../../ui/RoleSettings";
import { RoleTile } from "../../ui/RoleTile";
import { Button, Glyph, Icon, providerLetter } from "../../ui/common";
import { askSaveTeam } from "../thread/Result";

export function TeamPanel({ view }: { view: TaskView }) {
  const report = useStore(view.store, (s) => s.report);
  const crew = useStore(view.store, (s) => s.taskCrew);
  const row = useStore(view.app.store, (s) => view.app.taskRow(view.id, s));
  const busy = useStore(view.app.store, (s) => s.busy);
  const working = useStore(view.store, (s) => workingAttempts(s.control, s.report), sameAttempts);
  const roles = useMemo(() => teamRoles(report, crew, working, (id) => view.roleLabel(id)), [report, crew, working]);
  const accounts = useMemo(() => usedAccounts(roles, report?.account_labels ?? []), [roles, report]);
  // Product decision: Save team as on the result card: an Auto team, or a
  // saved team this task ran on other models.
  const saveable = !row?.alone && crew !== null && (crew.name === null || crew.changed);
  // A chat changes its model in the composer; a role the task's team lost has none to change.
  const changeable = (role: TeamRole) => !row?.alone && role.model !== null && (crew?.members.some((m) => m.id === role.id) ?? false);
  const open = (role: TeamRole) => {
    const latest = role.calls.at(-1);
    if (!latest) return;
    void view.callEntry(latest.attempt).then((entry) => { if (entry !== null) view.openRole(entry); });
  };
  return (
    <div class="panel-scroll team">
      <div class="team-head">
        <span>This task's team</span>
        <span class="spacer" />
        {saveable ? (
          <Button tactile="ghost" class="team-save" disabled={busy} onClick={() => askSaveTeam(view, crew, row ? rowTitle(row) : "")}>
            <Icon name="plus" size={10} />Save team
          </Button>
        ) : null}
      </div>
      {roles.map((role) => {
        const opens = !role.lead && role.calls.length > 0;
        // The Lead's mark breathes; a working role's row is also filled.
        const lit = role.working && !role.lead;
        const line = (
          <span class="team-line">
            <RoleTile symbol={role.symbol ?? "nodes"} size={14} working={role.working} bare />
            <span class="team-name">{role.name}</span>
            <span class="spacer" />
            <span class="team-tokens">{role.tokens ? tokenCount(role.tokens) : "–"}</span>
          </span>
        );
        const label = `${role.name}, ${role.tokens ? `${tokenCount(role.tokens)} tokens` : "not started"}`;
        return (
          <div key={role.id} class={`team-role${lit ? " working" : ""}`}>
            {opens ? (
              <button type="button" class="team-open" aria-label={label} data-tip={`Open ${role.name}'s latest call`}
                onClick={() => open(role)}>{line}</button>
            ) : <span class="team-open" aria-label={label}>{line}</span>}
            {changeable(role) ? <ModelChip view={view} role={role} /> : role.model ? (
              <span class="team-model"><ModelLabel role={role} /></span>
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
      width: 260, filterPrompt: "Filter models",
      sections: modelSections(view.app.modelChoices(), role.model,
        (chosen) => view.setRoleModel(role.id, chosen.model, effortForModel(chosen, role.effort) ?? undefined),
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
    <button ref={button} type="button" class="team-model team-chip" aria-haspopup="listbox"
      aria-label={`${role.name}'s model in this task`} onClick={open}>
      <ModelLabel role={role} />
      <span class="quiet"><Icon name="chevronDown" size={8} /></span>
    </button>
  );
}

// The chip list's foot: the effort levels the role's current model offers,
// read live so a pick shows at once, and when a change applies.
function ChipEffort({ view, role }: { view: TaskView; role: string }) {
  const member = useStore(view.store, (s) => s.taskCrew?.members.find((m) => m.id === role) ?? null);
  const app = useStoreKeys(view.app.store, ["crews"]);
  const model = member?.model ?? null;
  const levels = effortLevelsFor(view.app.modelChoices(app), model);
  return (
    <>
      {model && levels.length > 1 ? (
        <EffortControl compact levels={levels} model={model} value={effortLevel(member?.effort)}
          label={`${member?.name ?? "Role"}'s effort`} choose={(value) => view.setRoleModel(role, model, level(value))} />
      ) : null}
      <span class="chooser-foot-note">From the next call, this task only.</span>
    </>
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
