// Teams are lists of roles; a role's name, instructions, model and effort live
// on the role, and every team using it shares them. Changes apply to new tasks.
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { effortLevel, level } from "../app/effort";
import { counted, day, duration, modelTitle, tokenCount } from "../app/format";
import { type AppModel, bindingsOf } from "../app/model";
import { useStoreKeys } from "../app/store";
import type { CallTotals, ExecutionSnapshot, ModelIdentity, RecordBook, RoleDefinition, RoleRevision } from "../native/types";
import { Chooser } from "../ui/Chooser";
import { Button, CopyButton, Icon } from "../ui/common";
import { RoleGrass, WeekGrass } from "../ui/Grass";
import { confirm, dismiss, present } from "../ui/Modal";
import { EffortRail, ModelChooser, ModelName, effortLevelsFor } from "../ui/RoleSettings";
import { RoleTile } from "../ui/RoleTile";
import { Segments } from "../ui/Segments";
import { composingKey } from "../ui/sendsOnReturn";

// Product decision: typing saves after a short pause.
const SAVE_DELAY = 700;
const LIST = new Intl.ListFormat("en", { type: "conjunction" });

export function TeamsScreen({ model }: { model: AppModel }) {
  const [tab, setTab] = useState<"teams" | "roles">("teams");
  const [teamID, setTeam] = useState<number | null>(null);
  const [roleID, setRole] = useState<number | null>(null);
  const s = useStoreKeys(model.store, ["crews", "home"]);
  const teams = model.savedTeams(s);
  const roles = model.roleList(s);
  const defaultTeam = s.home?.default_team.id ?? null;
  const lead = model.leadRoleReference(s);
  useEffect(() => {
    model.loadCrews();
    model.loadRecords();
  }, []);
  const team = teams.find((t) => t.reference.id === teamID) ?? teams[0] ?? null;
  const role = roles.find((r) => r.reference.id === roleID) ?? roles[0] ?? null;

  const newTeam = () => askName((name) => {
    if (lead) model.createCrew(name, [{ role: lead, required: true }], (created) => setTeam(created.reference.id));
  });
  const newRole = () => {
    const leadDefinition = roles.find((r) => r.reference.id === lead?.id)?.definition;
    const draft: RoleDefinition = {
      name: "New role", instructions: "", speed: "standard", symbol: "sparkles", functions: [],
      model: leadDefinition?.model, effort: leadDefinition?.effort,
    };
    model.createRole(draft, [], undefined, (created) => setRole(created.reference.id));
  };
  // The host keeps one default: deleting it needs the replacement here.
  const deleteTeam = (item: ExecutionSnapshot) => {
    const replacement = item.reference.id === defaultTeam
      ? (teams.find((t) => t.reference.id !== item.reference.id)?.reference.id ?? null) : null;
    confirm(`Delete ${item.config.name}?`, "Tasks that used it keep their roles.", "Delete", () => model.deleteCrew(item, replacement));
  };
  return (
    <div class="sheet-screen teams-screen">
      <div class="teams-list">
        <Segments value={tab} choose={setTab} options={[["teams", "Teams"], ["roles", "Roles"]]} />
        <div class="teams-rows">
          {tab === "teams" ? (
            <>
              {teams.map((item) => (
                <ListRow key={item.reference.id} name={item.config.name} on={item.reference.id === team?.reference.id}
                  select={() => setTeam(item.reference.id)} />
              ))}
              <Button tactile="ghost" class="teams-add" onClick={newTeam}>New team</Button>
            </>
          ) : (
            <>
              {roles.map((item) => (
                <ListRow key={item.reference.id} name={item.definition.name} on={item.reference.id === role?.reference.id}
                  select={() => setRole(item.reference.id)} symbol={item.definition.symbol} />
              ))}
              <Button tactile="ghost" class="teams-add" onClick={newRole}>New role</Button>
            </>
          )}
        </div>
      </div>
      <div class="page-scroll">
        {tab === "roles" && role ? <RoleDetail key={role.reference.id} model={model} role={role} />
          : tab === "teams" && team ? <TeamDetail model={model} team={team} remove={deleteTeam} /> : null}
      </div>
    </div>
  );
}

function ListRow({ name, on, select, symbol }: { name: string; on: boolean; select: () => void; symbol?: RoleRevision["definition"]["symbol"] }) {
  return (
    <Button class={`teams-row${on ? " on" : ""}`} aria-current={on} onClick={select}>
      {symbol ? <RoleTile symbol={symbol} size={18} /> : null}
      <span class="teams-row-name">{name}</span>
    </Button>
  );
}

// A new team's name, asked like the native alert with a field.
function askName(create: (name: string) => void): void {
  function Card() {
    const [name, setName] = useState("");
    const ok = name.trim() !== "";
    const done = () => {
      if (!ok) return;
      dismiss();
      create(name);
    };
    return (
      <div class="dialog" role="dialog" aria-label="New team">
        <div class="dialog-title">New team</div>
        <input class="text-field" placeholder="Team name" aria-label="Team name" value={name} ref={(field) => field?.focus()}
          onInput={(event) => setName(event.currentTarget.value)}
          onKeyDown={(event) => { if (event.key === "Enter" && !composingKey(event)) done(); }} />
        <div class="dialog-buttons">
          <button type="button" class="dialog-button secondary" onClick={dismiss}>Cancel</button>
          <button type="button" class="dialog-button primary" disabled={!ok} onClick={done}>Create</button>
        </div>
      </div>
    );
  }
  present(<Card />);
}

// Product decision: a role's calendar shows 46 weeks, which fills the 720pt
// page beside the weekday names; a team member's row shows 26 weeks.
const ROLE_WEEKS = 46;
const TEAM_WEEKS = 26;

function TeamDetail({ model, team, remove }: { model: AppModel; team: ExecutionSnapshot; remove: (team: ExecutionSnapshot) => void }) {
  const s = useStoreKeys(model.store, ["crews", "home", "busy", "records"]);
  const record = s.records?.teams.find((t) => t.team_id === team.reference.id);
  const roles = model.roleList(s);
  const several = model.savedTeams(s).length > 1;
  const lead = model.leadRoleReference(s);
  const members = team.config.roles.flatMap((member) => roles.filter((r) => r.reference.id === member.definition?.id));
  const others = roles.filter((role) => !members.some((m) => m.reference.id === role.reference.id));
  return (
    <div class={`page team-page${record ? " with-record" : ""}`}>
      <div class="team-head">
        <h1 class="page-title">{team.config.name}</h1>
        <span class="spacer" />
        {several ? <Button tactile="ghost" class="settings-quiet-action" onClick={() => remove(team)}>Delete</Button> : null}
      </div>
      {record ? (
        <div class="team-record">
          Used for {counted(record.tasks, "task")} since {day(Math.min(...record.members.map((m) => m.starts[0]!)))}.
        </div>
      ) : null}
      <div class="team-columns">
        <span class="team-role-column">Role</span><span class="team-model-column">Model</span>
        {record ? <><span class="team-weeks-column">Last {TEAM_WEEKS} weeks</span><span class="team-calls-column">Calls</span></> : null}
      </div>
      {members.map((role) => {
        const member = record?.members.find((m) => m.role_id === role.reference.id);
        return (
          <div key={role.reference.id} class="team-role">
            <RoleTile symbol={role.definition.symbol} size={28} />
            <span class="team-role-name">{role.definition.name}</span>
            <span class="spacer" />
            <span class="team-model-column">
              <ModelName model={role.definition.model ?? null} />
              <span class="spacer" />
              {/* Remove shows on hover and to the keyboard. */}
              {role.reference.id !== lead?.id && !s.busy ? (
                <Button tactile="ghost" class="settings-quiet-action team-remove"
                  onClick={() => model.setCrewMembers(team, bindingsOf(team).filter((b) => b.role.id !== role.reference.id))}>
                  Remove
                </Button>
              ) : null}
            </span>
            {record ? (
              <>
                <span class="team-weeks-column">{member ? <WeekGrass starts={member.starts} weeks={TEAM_WEEKS} /> : null}</span>
                <span class="team-calls-column">{member?.starts.length ?? 0}</span>
              </>
            ) : null}
          </div>
        );
      })}
      {others.length > 0 ? (
        <div class="team-add">
          <Chooser width={240} tactile="ghost" sections={() => [{
            choices: others.map((role) => ({
              id: String(role.reference.id), title: role.definition.name,
              pick: () => model.setCrewMembers(team, [...bindingsOf(team), { role: role.reference, required: false }]),
            })),
          }]}>
            <span class="settings-action">Add role</span>
          </Chooser>
        </div>
      ) : null}
    </div>
  );
}

// A role's fields save as they change; there is no Save.
function RoleDetail({ model, role }: { model: AppModel; role: RoleRevision }) {
  const [draft, setDraft] = useState<RoleDefinition>(role.definition);
  const [saveError, setSaveError] = useState<string | null>(null);
  const s = useStoreKeys(model.store, ["crews", "home", "records"]);
  const capabilities = model.modelChoices(s);
  const lead = model.leadRoleReference(s)?.id === role.reference.id;
  const builtIn = s.home?.recommendations?.roles.some((r) => r.name === role.definition.name) === true;
  const usedIn = model.savedTeams(s)
    .filter((team) => team.config.roles.some((member) => member.definition?.id === role.reference.id))
    .map((team) => team.config.name);
  const saved = useMemo(() => JSON.stringify(role.definition), [role.definition]);
  const unsaved = draft !== role.definition && JSON.stringify(draft) !== saved && draft.name.trim() !== "";
  // The latest values for the save on leaving, after this render's closure is gone.
  const latest = useRef({ draft, role, unsaved });
  latest.current = { draft, role, unsaved };
  const save = () => model.updateRole(latest.current.role, latest.current.draft, setSaveError);
  useEffect(() => {
    if (!unsaved) return;
    setSaveError(null);
    const timer = setTimeout(save, SAVE_DELAY);
    return () => clearTimeout(timer);
  }, [draft]);
  useEffect(() => () => { if (latest.current.unsaved) save(); }, []);

  const levels = effortLevelsFor(capabilities, draft.model);
  const edit = (change: Partial<RoleDefinition>) => setDraft((current) => ({ ...current, ...change }));
  return (
    <div class="page role-page">
      <div class="role-head">
        <RoleTile symbol={draft.symbol} size={28} />
        {lead ? <span class="page-title">{draft.name}</span> : (
          <input class="role-name" placeholder="Role name" aria-label="Role name" value={draft.name}
            onInput={(event) => edit({ name: event.currentTarget.value })} />
        )}
        <span class="spacer" />
        {builtIn ? (
          <Button tactile="ghost" class="role-head-action reset" onClick={() => model.resetRole(role, (saved) => setDraft(saved.definition))}>Reset</Button>
        ) : null}
        {!lead ? (
          <Button tactile="ghost" class="role-head-action" onClick={() => confirm(`Delete ${role.definition.name}?`,
            "Tasks that used it keep their settings.", "Delete", () => model.deleteRole(role))}>Delete</Button>
        ) : null}
      </div>
      {usedIn.length > 0 ? (
        <div class="role-used">Used in {LIST.format(usedIn)}</div>
      ) : null}
      {s.records ? <RoleRecordView record={s.records.roles.find((r) => r.role_id === role.reference.id)} /> : null}
      <div class="role-field top first">
        <span class="role-label">Instructions</span>
        <textarea class="role-instructions" aria-label="Instructions" value={draft.instructions}
          onInput={(event) => edit({ instructions: event.currentTarget.value })} />
      </div>
      <div class="role-field">
        <span class="role-label">Model</span>
        <ModelChooser capabilities={capabilities} model={draft.model ?? null} effort={draft.effort}
          label={`Model, ${draft.model ? modelTitle(draft.model.model) : "none"}`}
          choose={(model, effort) => edit({ model, effort })} />
      </div>
      {levels.length > 1 ? (
        <div class="role-field">
          <span class="role-label">Effort</span>
          <EffortRail width={240} levels={levels} model={draft.model ?? null}
            value={effortLevel(draft.effort)} choose={(value) => edit({ effort: level(value) })} />
        </div>
      ) : null}
      {saveError ? (
        <div class="error-banner role-error">
          <span class="selectable">{saveError}</span>
          <CopyButton text={() => saveError} tip="Copy error" />
          <button type="button" class="error-close" aria-label="Dismiss" onClick={() => setSaveError(null)}>
            <Icon name="xmark" size={10} />
          </button>
        </div>
      ) : null}
    </div>
  );
}

// What the role has done: its days in brass, then each model it ran on.
function RoleRecordView({ record }: { record: RecordBook["roles"][number] | undefined }) {
  if (!record) return <div class="role-record"><div class="role-record-summary">No calls yet.</div></div>;
  return (
    <div class="role-record">
      <div class="role-record-summary">
        {counted(record.starts.length, "call")} in {counted(record.tasks, "task")} since {day(record.starts[0]!)}.
      </div>
      <RoleGrass starts={record.starts} weeks={ROLE_WEEKS} />
      <div class="role-record-models">
        {record.models.map((line) => (
          <div key={`${line.model.provider} ${line.model.model}`} class="role-record-model">
            <ModelName model={line.model} />
            <span class="spacer" />
            <RecordNumbers totals={line.totals} />
          </div>
        ))}
      </div>
    </div>
  );
}

function RecordNumbers({ totals }: { totals: CallTotals }) {
  return (
    <>
      <span>{counted(totals.calls, "call")}</span>
      {totals.failed ? <span class="red">{totals.failed} failed</span> : null}
      {totals.active_ms ? <span>{duration(totals.active_ms)}</span> : null}
      {totals.tokens != null ? (
        <span data-tip={totals.tokens_incomplete ? "Some calls did not report tokens" : undefined}>
          {tokenCount(totals.tokens)}{totals.tokens_incomplete ? "+" : ""} tokens
        </span>
      ) : null}
    </>
  );
}
