// Teams are lists of roles; a role's name, instructions, model and effort live
// on the role, and every team using it shares them. A team can set its own
// model and effort for a role, and its own instructions, which replace the
// role's in that team; those stay when the shared role changes. Changes apply
// to new tasks. The list on the left holds Auto, the saved teams and the roles;
// the page beside it shows the one selected, and a team's role opens in a side
// sheet.
import { useEffect, useLayoutEffect, useMemo, useState } from "preact/hooks";
import { counted, day, duration, modelTitle, tokenCount } from "../app/format";
import { wordRuns } from "../app/diff";
import { type AppModel, type WaitingModel, bindingsOf } from "../app/model";
import { crewEditKey } from "../app/crewDrafts";
import { editNote, roleEdits, type RoleFieldEdit } from "../app/roleEdits";
import { useStore, useStoreKeys } from "../app/store";
import type {
  CallTotals, Effort, ExecutionSnapshot, ModelCapability, ModelIdentity, RecordBook, RepoFiles, RoleDefinition, RoleOverride, RoleRevision,
} from "../native/types";
import { Chooser } from "../ui/Chooser";
import { Button, CopyButton, Icon } from "../ui/common";
import { RoleGrass } from "../ui/Grass";
import { showMenu } from "../ui/menu";
import { ErrorLine } from "../ui/messageBox";
import { askName, confirm } from "../ui/Modal";
import { ModelEffortChip, ModelName } from "../ui/RoleSettings";
import { RoleTile } from "../ui/RoleTile";
import { tipped } from "../ui/tips";

// Product decision: a role's description is one line of at most 200
// characters, as the core keeps it.
const DESCRIPTION_CHARS = 200;
// Product decision: a role's calendar shows 46 weeks, which fills the 688pt
// page beside the weekday names.
const ROLE_WEEKS = 46;

type Selection = { kind: "auto" } | { kind: "team"; id: number } | { kind: "role"; id: number };

export function TeamsScreen({ model }: { model: AppModel }) {
  const [selection, select] = useState<Selection>({ kind: "auto" });
  const opening = useStore(model.store, (state) => state.teamsOpen);
  const [sheet, setSheet] = useState<number | null>(null);
  const s = useStoreKeys(model.store, ["crews", "home"]);
  const teams = model.savedTeams(s);
  const roles = model.roleList(s);
  const lead = model.leadRoleReference(s);
  // A task's "Saved as" opens its team.
  useEffect(() => {
    if (opening === null) return;
    open({ kind: "team", id: opening });
    model.teamOpened();
  }, [opening]);
  useEffect(() => {
    model.loadCrews();
    model.loadRecords();
  }, []);
  const team = selection.kind === "team" ? teams.find((t) => t.reference.id === selection.id) ?? null : null;
  const role = selection.kind === "role" ? roles.find((r) => r.reference.id === selection.id) ?? null : null;
  const open = (next: Selection) => {
    setSheet(null);
    select(next);
  };

  const newTeam = () => askName("New team", "Create", (name) => {
    if (lead) model.createCrew(name, [{ role: lead, required: true }], (created) => open({ kind: "team", id: created.reference.id }));
  });
  // A new role starts with Lead's model; from Add role it joins that team.
  const newRole = (into: readonly ExecutionSnapshot[] = []) => {
    const leadDefinition = roles.find((r) => r.reference.id === lead?.id)?.definition;
    const draft: RoleDefinition = {
      name: "New role", instructions: "", speed: "standard", symbol: "sparkles", functions: [],
      model: leadDefinition?.model, effort: leadDefinition?.effort,
    };
    model.createRole(draft, into, undefined, (created) => open({ kind: "role", id: created.reference.id }));
  };
  const deleteTeam = (item: ExecutionSnapshot) => {
    confirm(`Delete ${item.config.name}?`, "Tasks that used it keep their roles.", "Delete", () => {
      model.deleteCrew(item);
      open({ kind: "auto" });
    });
  };
  return (
    <div class="sheet-screen teams-screen">
      <nav class="teams-list" aria-label="Teams and roles">
        <ListHead title="Teams" add={newTeam} addLabel="New team" />
        <Button class={`teams-row tall${selection.kind === "auto" ? " on" : ""}`} aria-current={selection.kind === "auto"}
          onClick={() => open({ kind: "auto" })}>
          <span class="teams-row-name">Auto</span>
          <span class="teams-row-note">Lead proposes a team per task</span>
        </Button>
        {teams.map((item) => {
          const on = team?.reference.id === item.reference.id;
          return (
            <Button key={item.reference.id} class={`teams-row tall${on ? " on" : ""}`} aria-current={on}
              onClick={() => open({ kind: "team", id: item.reference.id })}>
              <span class="teams-row-name">{item.config.name}</span>
              <span class="teams-row-marks">
                {item.config.roles.map((member) => <RoleTile key={member.id} symbol={member.symbol} size={12} bare />)}
              </span>
            </Button>
          );
        })}
        <ListHead title="Roles" add={() => newRole()} addLabel="New role" />
        {roles.map((item) => {
          const on = role?.reference.id === item.reference.id;
          return (
            <Button key={item.reference.id} class={`teams-row${on ? " on" : ""}`} aria-current={on}
              onClick={() => open({ kind: "role", id: item.reference.id })}>
              <RoleTile symbol={item.definition.symbol} size={14} bare />
              <span class="teams-row-name">{item.definition.name}</span>
            </Button>
          );
        })}
      </nav>
      <div class="page-scroll">
        <div class="teams-error"><ErrorLine model={model} /></div>
        {role ? <RoleDetail key={role.reference.id} model={model} role={role} open={open} />
          : team ? <TeamDetail key={team.reference.id} model={model} team={team} remove={deleteTeam} sheet={sheet} setSheet={setSheet}
            newRole={() => newRole([team])} />
          : <AutoDetail model={model} open={open} />}
      </div>
      {team && sheet !== null ? (
        <TeamRoleSheet key={`${team.reference.id} ${sheet}`} model={model} team={team} roleID={sheet} close={() => setSheet(null)} open={open} />
      ) : null}
    </div>
  );
}

function ListHead({ title, add, addLabel }: { title: string; add: () => void; addLabel: string }) {
  return (
    <div class="teams-list-head">
      <span>{title}</span>
      <Button tactile="ghost" class="teams-list-add" aria-label={addLabel} {...tipped(addLabel)} onClick={add}>
        <Icon name="plus" size={12} />
      </Button>
    </div>
  );
}

// Auto has no roster: Lead proposes one per task. The page shows that, and the
// Lead's model and effort, which are the Lead role's.
function AutoDetail({ model, open }: { model: AppModel; open: (next: Selection) => void }) {
  const s = useStoreKeys(model.store, ["crews", "home"]);
  const lead = model.roleList(s).find((r) => r.reference.id === model.leadRoleReference(s)?.id) ?? null;
  const capabilities = model.modelChoices(s);
  return (
    <div class="page team-page">
      <h1 class="page-title">Auto</h1>
      <p class="team-lead">Lead proposes a team for each task. You approve it, change it or turn it down.</p>
      {lead ? (
        <div class="team-table">
          <div class="team-table-head">
            <span class="team-cell-role">Role</span>
            <span class="team-cell-model">Model · effort</span>
          </div>
          <div class="team-table-row">
            <Button tactile="plain" class="team-cell-role team-role-open" onClick={() => open({ kind: "role", id: lead.reference.id })}>
              <RoleTile symbol={lead.definition.symbol} size={16} bare />
              <span class="team-role-name" {...described(lead)}>{lead.definition.name}</span>
            </Button>
            <LeadRun model={model} lead={lead} capabilities={capabilities} />
          </div>
        </div>
      ) : null}
      <p class="team-foot">Lead's model and effort are the Lead role's, so every team uses them too.</p>
    </div>
  );
}

function LeadRun({ model, lead, capabilities }: { model: AppModel; lead: RoleRevision; capabilities: readonly ModelCapability[] }) {
  const current = { model: lead.definition.model ?? null, effort: lead.definition.effort ?? null };
  return (
    <RunCells capabilities={capabilities} waiting={model.waitingModels()} model={current.model} effort={current.effort}
      choose={(change) => model.updateRole(lead, {
        ...lead.definition,
        model: change.model ?? lead.definition.model,
        effort: change.effort ?? undefined,
      })} />
  );
}

// A team's roster as a table: each role with its model and effort in this
// team. The role's name opens its sheet.
function TeamDetail({ model, team, remove, sheet, setSheet, newRole }: {
  model: AppModel; team: ExecutionSnapshot; remove: (team: ExecutionSnapshot) => void;
  sheet: number | null; setSheet: (role: number | null) => void; newRole: () => void;
}) {
  const s = useStoreKeys(model.store, ["crews", "home", "records", "busy"]);
  const record = s.records?.teams.find((t) => t.team_id === team.reference.id);
  const roles = model.roleList(s);
  const capabilities = model.modelChoices(s);
  const members = team.config.roles.flatMap((member) => roles.filter((r) => r.reference.id === member.definition?.id)
    .map((role) => ({ member, role })));
  const others = roles.filter((role) => !members.some((m) => m.role.reference.id === role.reference.id));
  const first = record ? Math.min(...record.members.flatMap((m) => m.starts.slice(0, 1))) : Infinity;
  const duplicate = () => askName("Duplicate team", "Duplicate", (name) => model.saveTeam(team.reference, name),
    { initial: `${team.config.name} copy` });
  return (
    <div class="page team-page">
      <div class="team-page-head">
        <h1 class="page-title">{team.config.name}</h1>
        <span class="spacer" />
        <Button tactile="ghost" class="page-head-icon" aria-label="Duplicate team" {...tipped("Duplicate team")} onClick={duplicate}>
          <Icon name="copy" size={13} />
        </Button>
        <Button tactile="ghost" class="page-head-icon" aria-label="More" {...tipped("More")}
          onClick={(event: MouseEvent) => showMenu(event, [{ title: "Delete team…", run: () => remove(team) }])}>
          <Icon name="ellipsis" size={13} />
        </Button>
      </div>
      <p class="team-lead">
        {record && Number.isFinite(first) ? `Used for ${counted(record.tasks, "task")} since ${day(first)}. ` : ""}
        Pick it under Who in a new task. Changes apply from the next task.
      </p>
      <div class="team-table">
        <div class="team-table-head">
          <span class="team-cell-role">Role</span>
          <span class="team-cell-model">Model · effort</span>
        </div>
        {members.map(({ member, role }) => (
          <TeamRow key={role.reference.id} model={model} team={team} custom={member.custom ?? null} role={role}
            capabilities={capabilities} on={sheet === role.reference.id} open={() => setSheet(role.reference.id)} />
        ))}
        {!s.busy ? (
          <div class="team-table-row team-add">
            <Chooser width={300} tactile="ghost" sections={() => [{
              choices: others.map((role) => ({
                id: String(role.reference.id), title: role.definition.name, description: role.definition.description ?? undefined,
                leading: <RoleTile symbol={role.definition.symbol} size={14} bare />,
                pick: () => model.setCrewMembers(team, [...bindingsOf(team), { role: role.reference, required: false }]),
              })),
            }, {
              choices: [{ id: "new", title: "New role", leading: <Icon name="plus" size={11} />, pick: newRole }],
            }].filter((section) => section.choices.length > 0)}>
              <span class="team-add-label"><Icon name="plus" size={11} />Add role</span>
            </Chooser>
          </div>
        ) : null}
      </div>
    </div>
  );
}

// A role in a team runs with the shared role's values or the team's own.
function TeamRow({ model, team, custom, role, capabilities, on, open }: {
  model: AppModel; team: ExecutionSnapshot; custom: RoleOverride | null; role: RoleRevision;
  capabilities: readonly ModelCapability[]; on: boolean; open: () => void;
}) {
  const run = { model: custom?.run?.model ?? role.definition.model ?? null, effort: custom?.run?.effort ?? role.definition.effort ?? null };
  const [error, setError] = useState<string | null>(null);
  return (
    <>
      <div class={`team-table-row${on ? " on" : ""}`}>
        <Button tactile="plain" class="team-cell-role team-role-open" aria-expanded={on} onClick={open}>
          <RoleTile symbol={role.definition.symbol} size={16} bare />
          <span class="team-role-name" {...described(role)}>{role.definition.name}</span>
          {custom?.instructions != null || custom?.added != null ? (
            <span class="team-role-own" {...tipped("Has instructions for this team")}><Icon name="doc" size={11} /></span>
          ) : null}
        </Button>
        <RunCells capabilities={capabilities} waiting={model.waitingModels()} model={run.model} effort={run.effort}
          choose={(change) => {
            const nextModel = change.model ?? run.model;
            const nextEffort = change.effort ?? (change.model ? null : run.effort);
            setError(null);
            model.setTeamRole(team, role.reference.id, {
              ...custom,
              run: nextModel && nextEffort ? { model: nextModel, effort: nextEffort } : undefined,
            }, setError);
          }} />
      </div>
      {error ? <SaveError error={error} close={() => setError(null)} /> : null}
    </>
  );
}

// What a role does, as the tip on its name in a table. A role without a
// description has no tip; a cut-off name then shows itself whole.
function described(role: RoleRevision) {
  return role.definition.description ? tipped(role.definition.description) : {};
}

// The model chip of one table row.
function RunCells({ capabilities, waiting, model, effort, choose }: {
  capabilities: readonly ModelCapability[]; waiting: readonly WaitingModel[]; model: ModelIdentity | null; effort: Effort | null;
  choose: (change: { model?: ModelIdentity; effort: Effort | null }) => void;
}) {
  return (
    <span class="team-cell-model">
      <ModelEffortChip capabilities={capabilities} waiting={waiting} model={model} effort={effort}
        label={`Model and effort, ${model ? modelTitle(model.model) : "none"}`}
        choose={(model, effort) => choose({ model, effort })} />
    </span>
  );
}

// One role in one team: the team's own instructions, sent after the role's,
// beside the role's for reference and the repository files the CLIs read.
// Instructions saved before adding existed still replace the role's; one
// action switches them to adding and keeps the text for the user to trim.
function TeamRoleSheet({ model, team, roleID, close, open }: {
  model: AppModel; team: ExecutionSnapshot; roleID: number; close: () => void; open: (next: Selection) => void;
}) {
  const s = useStoreKeys(model.store, ["crews", "home", "busy"]);
  const role = model.roleList(s).find((r) => r.reference.id === roleID) ?? null;
  const member = team.config.roles.find((m) => m.definition?.id === roleID) ?? null;
  const key = crewEditKey(team.reference.id, roleID);
  const pending = useCrewDraft(model, key);
  const custom = pending && "custom" in pending.edit ? pending.edit.custom : member?.custom;
  const replaces = custom?.instructions != null;
  const draft = custom?.instructions ?? custom?.added ?? "";
  const lead = model.leadRoleReference(s)?.id === roleID;
  const edit = (custom: RoleOverride) => model.crewDrafts.change({ team, member: roleID, custom });
  const [repo, setRepo] = useState<RepoFiles>(null);
  useEffect(() => {
    let live = true;
    model.teamRepoFiles(team.reference.id).then((files) => { if (live) setRepo(files); });
    return () => { live = false; };
  }, [team.reference.id]);
  useEffect(() => {
    const key = (event: KeyboardEvent) => { if (event.key === "Escape") close(); };
    addEventListener("keydown", key);
    return () => removeEventListener("keydown", key);
  }, []);
  if (!role || !member) return null;
  return (
    <aside class="team-sheet" aria-label={`${role.definition.name} in ${team.config.name}`}>
      <div class="team-sheet-head">
        <RoleTile symbol={role.definition.symbol} size={16} bare />
        <span class="team-sheet-title">{role.definition.name}<span class="quiet"> in {team.config.name}</span></span>
        <span class="spacer" />
        <Button tactile="ghost" class="page-head-icon" aria-label="Close" onClick={close}><Icon name="xmark" size={11} /></Button>
      </div>
      <div class="team-sheet-label">
        <b {...tipped(replaces ? "Replaces the role's instructions." : "Added after the role's instructions. Later wins: repo file, role, team, task.")}>This team only</b>
      </div>
      <textarea class="role-instructions" aria-label="Instructions in this team" value={draft}
        placeholder={replaces ? "Empty: the role's instructions apply" : "Empty: only the role's instructions apply"}
        onInput={({ currentTarget }) => edit(replaces ? { ...custom, instructions: currentTarget.value } : { ...custom, added: currentTarget.value })} />
      {replaces ? (
        <div class="team-sheet-actions">
          <Button tactile="ghost" class="settings-quiet-action" onClick={() => {
            edit({ ...custom, instructions: undefined, added: draft });
          }}>Add after the role's instead</Button>
        </div>
      ) : null}
      {pending?.error ? <SaveError error={pending.error} close={() => model.crewDrafts.discard(key)}
        retry={() => model.crewDrafts.retry(key)} /> : null}
      <div class="team-sheet-label">
        <b>Every team</b>
        <span class="spacer" />
        <Button tactile="ghost" class="settings-quiet-action" onClick={() => open({ kind: "role", id: roleID })}>
          Edit role <Icon name="arrowRight" size={10} />
        </Button>
      </div>
      <div class="team-sheet-shared selectable">{role.definition.instructions || "No instructions"}</div>
      {repo && repo.files.length > 0 ? (
        <>
          <div class="team-sheet-label"><b>From the repo</b></div>
          <ul class="team-sheet-files">
            {repo.files.map((file, index) => (
              <li key={file}>
                <Icon name="doc" size={11} /><code>{file}</code>
                <span>
                  {file === "AGENTS.md" ? "read by Codex itself" : `used when ${role.definition.name} runs on Claude`}
                  {index === 0 ? ` · ${model.projectName(repo.folder)}` : ""}
                </span>
              </li>
            ))}
          </ul>
        </>
      ) : null}
      <div class="team-sheet-actions">
        {custom ? (
          <Button tactile="ghost" class="settings-quiet-action" onClick={() => {
            edit({});
          }}>Reset to the role's values</Button>
        ) : null}
        <span class="spacer" />
        {!lead && !s.busy ? (
          <Button tactile="ghost" class="settings-quiet-action" onClick={() => {
            close();
            model.setCrewMembers(team, bindingsOf(team).filter((b) => b.role.id !== roleID));
          }}>Remove from team</Button>
        ) : null}
      </div>
    </aside>
  );
}

// Product decision: Compare opens in the team role sheet's place and shows only
// what differs from Bremen's default, field by field: the default's lines
// removed in red, the role's added in green, the changed words marked (E60).
function CompareSheet({ name, edits, reset, close }: {
  name: string; edits: readonly RoleFieldEdit[]; reset: () => void; close: () => void;
}) {
  useEffect(() => {
    const key = (event: KeyboardEvent) => { if (event.key === "Escape") close(); };
    addEventListener("keydown", key);
    return () => removeEventListener("keydown", key);
  }, []);
  return (
    <aside class="team-sheet" aria-label={`${name} compared with Bremen's default`}>
      <div class="team-sheet-head">
        <span class="team-sheet-title">{name}<span class="quiet"> · Bremen's default</span></span>
        <span class="spacer" />
        <Button tactile="ghost" class="page-head-icon" aria-label="Close" onClick={close}><Icon name="xmark" size={11} /></Button>
      </div>
      {edits.map((edit) => <CompareField key={edit.label} edit={edit} />)}
      <div class="team-sheet-actions">
        <Button tactile="ghost" class="settings-quiet-action" onClick={reset}>Reset to default</Button>
      </div>
    </aside>
  );
}

function CompareField({ edit }: { edit: RoleFieldEdit }) {
  const words = useMemo(() => wordRuns(edit.lines), [edit.lines]);
  return (
    <>
      <div class="team-sheet-label"><b>{edit.label}</b></div>
      <div class="diff role-compare selectable">
        {edit.lines.map((line) => (
          <div key={line.id} class={`diff-line ${line.kind}`}>
            <span class="hidden-label">{line.kind === "added" ? "Added: " : "Removed: "}</span>
            <span class="diff-text">{words.get(line.id)?.map((run, at) => (run.changed
              ? <mark key={at} class="diff-word">{run.text}</mark> : run.text)) ?? (line.text || " ")}</span>
          </div>
        ))}
      </div>
    </>
  );
}

function useCrewDraft(model: AppModel, key: string) {
  const pending = useStore(model.crewDrafts.store, s => s.drafts.get(key));
  useLayoutEffect(() => () => model.crewDrafts.flush(key), [model, key]);
  return pending;
}

function SaveError({ error, close, retry }: { error: string; close: () => void; retry?: () => void }) {
  return (
    <div class="error-banner role-error">
      <span class="selectable">{error}</span>
      <CopyButton text={() => error} tip="Copy error" />
      {retry ? <>
        <Button tactile="ghost" onClick={retry}>Try again</Button>
        <Button tactile="ghost" onClick={close}>Discard changes</Button>
      </> : <button type="button" class="error-close" aria-label="Dismiss" onClick={close}>
        <Icon name="xmark" size={10} />
      </button>}
    </div>
  );
}

// A role's fields save as they change; there is no Save.
function RoleDetail({ model, role, open }: { model: AppModel; role: RoleRevision; open: (next: Selection) => void }) {
  const key = crewEditKey(role.reference.id);
  const pending = useCrewDraft(model, key);
  const draft = pending && "definition" in pending.edit ? pending.edit.definition : role.definition;
  const s = useStoreKeys(model.store, ["crews", "home", "records"]);
  const capabilities = model.modelChoices(s);
  const lead = model.leadRoleReference(s)?.id === role.reference.id;
  const builtIn = role.built_in != null;
  const usedIn = model.savedTeams(s).flatMap((team) => {
    const member = team.config.roles.find((m) => m.definition?.id === role.reference.id);
    return member ? [{ team, replaces: member.custom?.instructions != null, adds: member.custom?.added != null }] : [];
  });
  const replacing = usedIn.filter((u) => u.replaces).map((u) => u.team.config.name);
  const adding = usedIn.filter((u) => u.adds).map((u) => u.team.config.name);
  const edit = (change: Partial<RoleDefinition>) => model.crewDrafts.change({ role, definition: { ...draft, ...change } });
  const edits = useMemo(() => roleEdits(draft, role.default), [draft, role.default]);
  const note = editNote(draft, role.default);
  const [comparing, setComparing] = useState(false);
  const reset = () => model.resetRole(role, (saved) => {
    const latest = model.crewDrafts.store.state.drafts.get(key);
    if (latest === pending) model.crewDrafts.discard(key);
    else if (latest && "definition" in latest.edit) model.crewDrafts.change({ role: saved, definition: latest.edit.definition });
    setComparing(false);
  });
  return (
    <div class="page role-page">
      <div class="role-head">
        <RoleTile symbol={draft.symbol} size={20} bare />
        {lead ? <span class="page-title">{draft.name}</span> : (
          <input class="role-name" placeholder="Role name" aria-label="Role name" value={draft.name}
            onInput={(event) => edit({ name: event.currentTarget.value })} />
        )}
        {!lead ? (
          <Button tactile="ghost" class="page-head-icon" aria-label="More" {...tipped("More")}
            onClick={(event: MouseEvent) => showMenu(event, [{
              title: "Delete role…",
              run: () => confirm(`Delete ${role.definition.name}?`, "Tasks that used it keep their settings.", "Delete", () => {
                model.deleteRole(role);
                open({ kind: "auto" });
              }),
            }])}>
            <Icon name="ellipsis" size={13} />
          </Button>
        ) : null}
      </div>
      <input class="role-does" placeholder="What this role does, in one line" aria-label="What this role does"
        maxLength={DESCRIPTION_CHARS} value={draft.description ?? ""}
        onInput={(event) => edit({ description: event.currentTarget.value })}
        onKeyDown={(event) => { if (event.key === "Enter") event.currentTarget.blur(); }} />
      <div class="role-section-label"><b>Instructions</b><span>sent with every call this role makes, in every team</span></div>
      <textarea class="role-instructions" aria-label="Instructions" value={draft.instructions}
        onInput={(event) => edit({ instructions: event.currentTarget.value })} />
      {builtIn ? (
        <div class="role-under">
          {edits.length > 0 ? (
            <>
              <span class="role-edited">{note ? `Edited · ${note}` : "Edited"}</span>
              <Button tactile="ghost" class="settings-quiet-action" aria-expanded={comparing} onClick={() => setComparing(true)}>Compare</Button>
            </>
          ) : null}
          <Button tactile="ghost" class="settings-quiet-action" onClick={reset}>Reset to default</Button>
        </div>
      ) : null}
      {comparing && edits.length > 0 ? <CompareSheet name={draft.name} edits={edits} reset={reset} close={() => setComparing(false)} /> : null}
      {pending?.error ? <SaveError error={pending.error} close={() => model.crewDrafts.discard(key)}
        retry={() => model.crewDrafts.retry(key)} /> : null}
      <div class="role-fields">
        <div class="role-field">
          <span class="role-label">Model</span>
          <ModelEffortChip capabilities={capabilities} waiting={model.waitingModels()} model={draft.model ?? null} effort={draft.effort ?? null}
            label={`Model and effort, ${draft.model ? modelTitle(draft.model.model) : "none"}`}
            choose={(model, effort) => edit({ model, effort: effort ?? undefined })} />
        </div>
      </div>
      {usedIn.length > 0 ? (
        <>
          <div class="role-section-label"><b>Used in</b></div>
          <div class="role-used">
            {usedIn.map(({ team }) => (
              <Button key={team.reference.id} tactile="ghost" class="role-used-team" onClick={() => open({ kind: "team", id: team.reference.id })}>
                {team.config.name}
              </Button>
            ))}
            {replacing.length > 0 ? <span>· {replacing.join(", ")} {replacing.length > 1 ? "replace" : "replaces"} these instructions</span> : null}
            {adding.length > 0 ? <span>· {adding.join(", ")} {adding.length > 1 ? "add their" : "adds its"} own lines</span> : null}
          </div>
        </>
      ) : null}
      {!lead ? <HowItRuns /> : null}
      {s.records ? <RoleRecordView record={s.records.roles.find((r) => r.role_id === role.reference.id)} /> : null}
    </div>
  );
}

// How Bremen runs any role but Lead. It is the same for every role, so it is
// read-only text.
function HowItRuns() {
  return (
    <>
      <div class="role-section-label"><b>How it runs</b></div>
      <div class="role-how">
        <p>Lead picks how each call runs: <b>work</b> changes the task's copy, one call at a time; <b>read-only</b> looks and reports; <b>review</b> checks finished work.</p>
        <p>Inside the task's copy, a role can do anything. Outside it, what can be undone goes ahead; what can't, like deleting, overwriting or pushing, comes to you first.</p>
      </div>
    </>
  );
}

// What the role has done: its days in brass, then each model it ran on.
function RoleRecordView({ record }: { record: RecordBook["roles"][number] | undefined }) {
  return (
    <div class="role-record">
      <div class="role-section-label">
        <b>Record</b>
        <span>{record ? `${counted(record.starts.length, "call")} · ${counted(record.tasks, "task")} · first call ${day(record.starts[0]!)}` : "No calls yet"}</span>
      </div>
      {record ? (
        <>
          <RoleGrass starts={record.starts} weeks={ROLE_WEEKS} />
          <div class="role-record-table">
            <span>Model</span><span>Calls</span><span>Failed</span><span>Time</span><span>Tokens</span>
            {record.models.map((line) => <RecordLine key={`${line.model.provider} ${line.model.model}`} model={line.model} totals={line.totals} />)}
          </div>
        </>
      ) : null}
    </div>
  );
}

function RecordLine({ model, totals }: { model: ModelIdentity; totals: CallTotals }) {
  return (
    <>
      <span><ModelName model={model} plain /></span>
      <span>{totals.calls}</span>
      <span class={totals.failed ? "red" : "quiet"}>{totals.failed ? `${totals.failed} failed` : "–"}</span>
      <span>{totals.active_ms ? duration(totals.active_ms) : "–"}</span>
      <span {...tipped(totals.tokens_incomplete ? "Some calls did not report tokens" : null)}>
        {totals.tokens != null ? `${tokenCount(totals.tokens)}${totals.tokens_incomplete ? "+" : ""}` : "–"}
      </span>
    </>
  );
}
