// The panel's Team tab: the task's roles in the team's order, each with its
// mark, name, reported tokens and the model and effort it runs with in this
// task, then the accounts the task uses. A working role's mark has the arc.
// A role that has run opens its latest call as the panel's role tab; the
// Lead's own conversation is the thread. An Auto team not yet saved offers
// Save as team.
//
// The tab reads only the report and crew the task view already keeps.
import { useMemo } from "preact/hooks";
import { effortLevel } from "../../app/effort";
import { effortTitle, modelTitle, tokenCount } from "../../app/format";
import { useStore } from "../../app/store";
import { sameAttempts, teamRoles, workingAttempts, type TeamRole } from "../../app/teamRoles";
import type { TaskView } from "../../app/taskView";
import { rowTitle } from "../../app/text";
import type { AccountLabel } from "../../native/types";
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
  // Product decision: Save as team only for an Auto team not yet saved, as on the result card.
  const saveable = !row?.alone && crew !== null && crew.name === null;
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
            <Icon name="plus" size={10} />Save as team
          </Button>
        ) : null}
      </div>
      {roles.map((role) => {
        const opens = !role.lead && role.calls.length > 0;
        // The Lead's mark breathes; a working role's row is also filled.
        const lit = role.working && !role.lead;
        const body = (
          <>
            <span class="team-line">
              <RoleTile symbol={role.symbol ?? "nodes"} size={14} working={role.working} bare />
              <span class="team-name">{role.name}</span>
              <span class="spacer" />
              <span class="team-tokens">{role.tokens ? tokenCount(role.tokens) : "–"}</span>
            </span>
            {role.model ? (
              <span class="team-model">
                <span>{modelTitle(role.model.model)}</span>
                {role.effort ? <span class="fog">{effortTitle(effortLevel(role.effort) ?? "")}</span> : null}
              </span>
            ) : null}
          </>
        );
        const label = `${role.name}, ${role.tokens ? `${tokenCount(role.tokens)} tokens` : "not started"}`;
        return opens ? (
          <button key={role.id} type="button" class={`team-role${lit ? " working" : ""}`} aria-label={label}
            data-tip={`Open ${role.name}'s latest call`} onClick={() => open(role)}>{body}</button>
        ) : (
          <div key={role.id} class={`team-role${lit ? " working" : ""}`} aria-label={label}>{body}</div>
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
