// Teams are lists of roles; a role's name, instructions, model and effort live
// on the role, and every team using it shares them. A team can set its own
// instructions, model and effort for a role; those stay when the shared role
// changes. Changes apply to new tasks.
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import type { ComponentChildren } from "preact";
import { effortLevel, level, sameEffort } from "../app/effort";
import { counted, day, duration, modelTitle, sameModel, tokenCount } from "../app/format";
import { type AppModel, bindingsOf } from "../app/model";
import { useStoreKeys } from "../app/store";
import type {
  CallTotals, Effort, ExecutionSnapshot, ModelCapability, ModelIdentity, RecordBook, RoleDefinition, RoleOverride, RoleRevision,
} from "../native/types";
import { Chooser } from "../ui/Chooser";
import { Button, CopyButton, Icon } from "../ui/common";
import { RoleGrass, WeekGrass } from "../ui/Grass";
import { askName, confirm } from "../ui/Modal";
import { EffortControl, ModelChooser, ModelName, effortLevelsFor } from "../ui/RoleSettings";
import { RoleTile } from "../ui/RoleTile";
import { Segments } from "../ui/Segments";
import { tipped } from "../ui/tips";
import { TeamTile } from "../ui/Who";

// Product decision: typing saves after a short pause.
const SAVE_DELAY = 700;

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

  const newTeam = () => askName("New team", "Create", (name) => {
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
              <Button tactile="ghost" class="teams-add" onClick={newTeam}><Icon name="plus" size={11} />New team</Button>
            </>
          ) : (
            <>
              {roles.map((item) => (
                <ListRow key={item.reference.id} name={item.definition.name} on={item.reference.id === role?.reference.id}
                  select={() => setRole(item.reference.id)} symbol={item.definition.symbol} />
              ))}
              <Button tactile="ghost" class="teams-add" onClick={newRole}><Icon name="plus" size={11} />New role</Button>
            </>
          )}
        </div>
      </div>
      <div class="page-scroll">
        {tab === "roles" && role ? <RoleDetail key={role.reference.id} model={model} role={role} />
          : tab === "teams" && team ? <TeamDetail key={team.reference.id} model={model} team={team} remove={deleteTeam} /> : null}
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
  const capabilities = model.modelChoices(s);
  const members = team.config.roles.flatMap((member) => roles.filter((r) => r.reference.id === member.definition?.id)
    .map((role) => ({ member, role })));
  const others = roles.filter((role) => !members.some((m) => m.role.reference.id === role.reference.id));
  return (
    <div class={`page team-page${record ? " with-record" : ""}`}>
      <div class="team-head">
        <h1 class="page-title">{team.config.name}</h1>
        <span class="spacer" />
        {several ? <Button tactile="ghost" class="settings-quiet-action page-head-action" onClick={() => remove(team)}>Delete</Button> : null}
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
      {members.map(({ member, role }) => (
        <TeamRole key={role.reference.id} model={model} team={team} custom={member.custom ?? null} role={role} capabilities={capabilities}
          record={record ? { starts: record.members.find((m) => m.role_id === role.reference.id)?.starts ?? [] } : null}
          remove={role.reference.id !== lead?.id && !s.busy
            ? () => model.setCrewMembers(team, bindingsOf(team).filter((b) => b.role.id !== role.reference.id)) : null} />
      ))}
      {others.length > 0 ? (
        <div class="team-add">
          <Chooser width={240} tactile="ghost" sections={() => [{
            choices: others.map((role) => ({
              id: String(role.reference.id), title: role.definition.name,
              pick: () => model.setCrewMembers(team, [...bindingsOf(team), { role: role.reference, required: false }]),
            })),
          }]}>
            <span class="settings-action team-add-label"><Icon name="plus" size={11} />Add role</span>
          </Chooser>
        </div>
      ) : null}
    </div>
  );
}

interface TeamValues {
  readonly instructions: string;
  readonly model: ModelIdentity | null;
  readonly effort: Effort | null;
}

// A role in a team runs with the shared role's values or the team's own. The
// row opens to edit them for this team; Reset returns to the shared values.
function TeamRole({ model, team, custom, role, capabilities, record, remove }: {
  model: AppModel; team: ExecutionSnapshot; custom: RoleOverride | null; role: RoleRevision;
  capabilities: readonly ModelCapability[]; record: { starts: readonly number[] } | null; remove: (() => void) | null;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div class="team-role-block">
      <div class="team-role">
        <Button tactile="plain" class="team-role-open" aria-expanded={open} onClick={() => setOpen(!open)}>
          <RoleTile symbol={role.definition.symbol} size={28} />
          <span class="team-role-name">{role.definition.name}</span>
          {custom ? <span class="team-role-own" {...tipped("Set for this team")}><Icon name="pencil" size={12} /></span> : null}
        </Button>
        <span class="team-model-column">
          <ModelName model={custom?.run?.model ?? role.definition.model ?? null} />
          <span class="spacer" />
          {/* Remove shows on hover and to the keyboard. */}
          {remove ? <Button tactile="ghost" class="settings-quiet-action team-remove" onClick={remove}>Remove</Button> : null}
        </span>
        {record ? (
          <>
            <span class="team-weeks-column">{record.starts.length > 0 ? <WeekGrass starts={record.starts} weeks={TEAM_WEEKS} /> : null}</span>
            <span class="team-calls-column">{record.starts.length}</span>
          </>
        ) : null}
      </div>
      {open ? <TeamRoleEditor model={model} team={team} custom={custom} role={role} capabilities={capabilities} /> : null}
    </div>
  );
}

function TeamRoleEditor({ model, team, custom, role, capabilities }: {
  model: AppModel; team: ExecutionSnapshot; custom: RoleOverride | null; role: RoleRevision; capabilities: readonly ModelCapability[];
}) {
  const shared = role.definition;
  const valuesOf = (own: RoleOverride | null): TeamValues => ({
    instructions: own?.instructions ?? shared.instructions,
    model: own?.run?.model ?? shared.model ?? null,
    effort: own?.run?.effort ?? shared.effort ?? null,
  });
  const [draft, setDraft] = useState<TeamValues>(() => valuesOf(custom));
  const saved = valuesOf(custom);
  const unsaved = draft.instructions !== saved.instructions
    || !(draft.model === saved.model || sameModel(draft.model, saved.model)) || !sameEffort(draft.effort, saved.effort);
  // The host keeps only what differs from the shared role, so Reset just
  // returns the draft to the shared values.
  const { error, setError } = useAutosave(draft, unsaved, (failed) => model.setTeamRole(team, role.reference.id, {
    instructions: draft.instructions,
    run: draft.model && draft.effort ? { model: draft.model, effort: draft.effort } : undefined,
  }, failed));
  const edit = (change: Partial<TeamValues>) => setDraft((current) => ({ ...current, ...change }));
  return (
    <div class="team-role-edit">
      <div class="role-field top">
        <span class="role-label">Instructions</span>
        <textarea class="role-instructions" aria-label="Instructions" value={draft.instructions}
          onInput={(event) => edit({ instructions: event.currentTarget.value })} />
      </div>
      <RunFields capabilities={capabilities} model={draft.model} effort={draft.effort} choose={edit}
        action={custom ? <Button tactile="ghost" class="settings-quiet-action" onClick={() => setDraft(valuesOf(null))}>Reset</Button> : null} />
      {error ? <SaveError error={error} close={() => setError(null)} /> : null}
    </div>
  );
}

// A role's model and effort rows, on a role's page and in a team's role row.
function RunFields({ capabilities, model, effort, choose, action = null }: {
  capabilities: readonly ModelCapability[]; model: ModelIdentity | null; effort: Effort | null;
  choose: (change: { model?: ModelIdentity; effort: Effort | null }) => void; action?: ComponentChildren;
}) {
  const levels = effortLevelsFor(capabilities, model);
  return (
    <>
      <div class="role-field">
        <span class="role-label">Model</span>
        <ModelChooser capabilities={capabilities} model={model} effort={effort}
          label={`Model, ${model ? modelTitle(model.model) : "none"}`}
          choose={(model, effort) => choose({ model, effort })} />
        <span class="spacer" />
        {action}
      </div>
      {levels.length > 1 ? (
        <div class="role-field">
          <span class="role-label">Effort</span>
          <EffortControl levels={levels} model={model}
            value={effortLevel(effort)} choose={(value) => choose({ effort: level(value) })} />
        </div>
      ) : null}
    </>
  );
}

// Saves after a short pause in typing, and once more on closing with changes
// left. `save` runs with the latest render's values.
function useAutosave(draft: unknown, unsaved: boolean, save: (failed: (message: string) => void) => void) {
  const [error, setError] = useState<string | null>(null);
  const latest = useRef({ unsaved, save });
  latest.current = { unsaved, save };
  const run = () => latest.current.save(setError);
  useEffect(() => {
    if (!unsaved) return;
    setError(null);
    const timer = setTimeout(run, SAVE_DELAY);
    return () => clearTimeout(timer);
  }, [draft]);
  useEffect(() => () => { if (latest.current.unsaved) run(); }, []);
  return { error, setError };
}

function SaveError({ error, close }: { error: string; close: () => void }) {
  return (
    <div class="error-banner role-error">
      <span class="selectable">{error}</span>
      <CopyButton text={() => error} tip="Copy error" />
      <button type="button" class="error-close" aria-label="Dismiss" onClick={close}>
        <Icon name="xmark" size={10} />
      </button>
    </div>
  );
}

// A role's fields save as they change; there is no Save.
function RoleDetail({ model, role }: { model: AppModel; role: RoleRevision }) {
  const [draft, setDraft] = useState<RoleDefinition>(role.definition);
  const s = useStoreKeys(model.store, ["crews", "home", "records"]);
  const capabilities = model.modelChoices(s);
  const lead = model.leadRoleReference(s)?.id === role.reference.id;
  const builtIn = s.home?.recommendations?.roles.some((r) => r.name === role.definition.name) === true;
  const usedIn = model.savedTeams(s)
    .filter((team) => team.config.roles.some((member) => member.definition?.id === role.reference.id))
    .map((team) => team.config.name);
  const saved = useMemo(() => JSON.stringify(role.definition), [role.definition]);
  const unsaved = draft !== role.definition && JSON.stringify(draft) !== saved && draft.name.trim() !== "";
  const { error, setError } = useAutosave(draft, unsaved, (failed) => model.updateRole(role, draft, failed));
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
          <Button tactile="ghost" class="settings-quiet-action page-head-action" onClick={() => model.resetRole(role, (saved) => setDraft(saved.definition))}>Reset</Button>
        ) : null}
        {!lead ? (
          <Button tactile="ghost" class="settings-quiet-action page-head-action" onClick={() => confirm(`Delete ${role.definition.name}?`,
            "Tasks that used it keep their settings.", "Delete", () => model.deleteRole(role))}>Delete</Button>
        ) : null}
      </div>
      {usedIn.length > 0 ? (
        // Product decision: the teams that use the role as chips after a
        // short label, not a sentence that lists them.
        <div class="role-used">
          <span>Used in</span>
          {usedIn.map((name) => <span key={name} class="role-used-team"><TeamTile size={14} />{name}</span>)}
        </div>
      ) : null}
      {s.records ? <RoleRecordView record={s.records.roles.find((r) => r.role_id === role.reference.id)} /> : null}
      <div class="role-fields">
        <div class="role-field top">
          <span class="role-label">Instructions</span>
          <textarea class="role-instructions" aria-label="Instructions" value={draft.instructions}
            onInput={(event) => edit({ instructions: event.currentTarget.value })} />
        </div>
        <RunFields capabilities={capabilities} model={draft.model ?? null} effort={draft.effort ?? null} choose={edit} />
      </div>
      {error ? <SaveError error={error} close={() => setError(null)} /> : null}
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
        <span {...tipped(totals.tokens_incomplete ? "Some calls did not report tokens" : null)}>
          {tokenCount(totals.tokens)}{totals.tokens_incomplete ? "+" : ""} tokens
        </span>
      ) : null}
    </>
  );
}
