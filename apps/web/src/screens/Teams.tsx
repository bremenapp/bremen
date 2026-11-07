// Teams are lists of roles; a role's name, instructions, model and effort live
// on the role, and every team using it shares them. Changes apply to new tasks.
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { effortForModel, effortLevel, effortLevels, level } from "../app/effort";
import { capitalized, modelTitle, sameModel } from "../app/format";
import { type AppModel, bindingsOf } from "../app/model";
import { useStoreKeys } from "../app/store";
import type { ExecutionSnapshot, ModelIdentity, RoleDefinition, RoleRevision } from "../native/types";
import { Chooser, modelSections } from "../ui/Chooser";
import { Button, Icon, ProviderMark, providerColors } from "../ui/common";
import { confirm, dismiss, present } from "../ui/Modal";
import { RoleTile } from "../ui/RoleTile";
import { Segments } from "../ui/Segments";
import { composingKey } from "../ui/sendsOnReturn";
import "./teams.css";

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
  useEffect(() => model.loadCrews(), []);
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
    <div class="sheet-screen page-screen teams-screen">
      <div class="teams-list" data-tauri-drag-region>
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

function TeamDetail({ model, team, remove }: { model: AppModel; team: ExecutionSnapshot; remove: (team: ExecutionSnapshot) => void }) {
  const s = useStoreKeys(model.store, ["crews", "home", "busy"]);
  const roles = model.roleList(s);
  const several = model.savedTeams(s).length > 1;
  const lead = model.leadRoleReference(s);
  const members = team.config.roles.flatMap((member) => roles.filter((r) => r.reference.id === member.definition?.id));
  const others = roles.filter((role) => !members.some((m) => m.reference.id === role.reference.id));
  return (
    <div class="page team-page">
      <div class="team-head">
        <h1 class="page-title">{team.config.name}</h1>
        <span class="spacer" />
        {several ? <Button tactile="ghost" class="settings-quiet-action" onClick={() => remove(team)}>Delete</Button> : null}
      </div>
      <div class="team-columns"><span class="team-role-column">Role</span><span class="team-model-column">Model</span></div>
      {members.map((role) => (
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
        </div>
      ))}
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

function ModelName({ model }: { model: ModelIdentity | null }) {
  if (!model) return <span class="model-name red">Choose a model</span>;
  return (
    <span class="model-name">
      <ProviderMark provider={model.provider} size={6} />
      <span class="model-name-title">{modelTitle(model.model)}</span>
    </span>
  );
}

// A role's fields save as they change; there is no Save.
function RoleDetail({ model, role }: { model: AppModel; role: RoleRevision }) {
  const [draft, setDraft] = useState<RoleDefinition>(role.definition);
  const [saveError, setSaveError] = useState<string | null>(null);
  const s = useStoreKeys(model.store, ["crews", "home"]);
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

  const levels = effortLevels(capabilities.find((c) => sameModel(c.model, draft.model))?.effort);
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
      <div class="role-field top first">
        <span class="role-label">Instructions</span>
        <textarea class="role-instructions" aria-label="Instructions" value={draft.instructions}
          onInput={(event) => edit({ instructions: event.currentTarget.value })} />
      </div>
      <div class="role-field">
        <span class="role-label">Model</span>
        <Chooser width={260} filterPrompt="Filter models" tactile="ghost" label={`Model, ${draft.model ? modelTitle(draft.model.model) : "none"}`}
          sections={() => modelSections(capabilities, draft.model, (chosen) =>
            edit({ model: chosen.model, effort: effortForModel(chosen, draft.effort) }))}>
          <span class="model-choice">
            <ModelName model={draft.model ?? null} />
            <span class="quiet"><Icon name="chevronDown" size={8} weight={1.2} /></span>
          </span>
        </Chooser>
      </div>
      {levels.length > 1 ? (
        <div class="role-field">
          <span class="role-label">Effort</span>
          <EffortRail levels={levels} tint={draft.model ? (providerColors(draft.model.provider)[0] ?? "var(--ink)") : "var(--ink)"}
            value={effortLevel(draft.effort)} choose={(value) => edit({ effort: level(value) })} />
        </div>
      ) : null}
      {saveError ? (
        <div class="error-banner role-error">
          <span class="selectable">{saveError}</span>
          <button type="button" class="error-close" aria-label="Dismiss" onClick={() => setSaveError(null)}>
            <Icon name="xmark" size={10} weight={1.3} />
          </button>
        </div>
      ) : null}
    </div>
  );
}

// Product decision: effort is a 240pt rail with a stop per level. Names show only
// while it is being changed; at rest it stays still and unlabeled.
const RAIL = 240;
function EffortRail({ levels, tint, value, choose }: {
  levels: readonly string[]; tint: string; value: string | null; choose: (value: string) => void;
}) {
  const [dragging, setDragging] = useState(false);
  const index = Math.max(0, levels.indexOf(value ?? ""));
  const step = RAIL / Math.max(1, levels.length - 1);
  const x = (stop: number) => step * stop;
  const pick = (stop: number) => {
    const bounded = Math.min(levels.length - 1, Math.max(0, stop));
    if (levels[bounded] !== value) choose(levels[bounded]!);
  };
  const track = (event: PointerEvent) => {
    const box = (event.currentTarget as HTMLElement).getBoundingClientRect();
    pick(Math.round((event.clientX - box.left) / step));
  };
  return (
    <div class={`effort-rail${dragging ? " dragging" : ""}`} role="slider" tabIndex={0} aria-label="Effort"
      aria-valuemin={0} aria-valuemax={levels.length - 1} aria-valuenow={index} aria-valuetext={capitalized(value ?? "")}
      style={{ width: RAIL }}
      onPointerDown={(event) => { event.currentTarget.setPointerCapture(event.pointerId); setDragging(true); track(event); }}
      onPointerMove={(event) => { if (dragging) track(event); }}
      onPointerUp={() => setDragging(false)}
      onPointerCancel={() => setDragging(false)}
      onKeyDown={(event) => {
        if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
          event.preventDefault();
          pick(index + (event.key === "ArrowRight" ? 1 : -1));
        }
      }}>
      <span class="effort-track" />
      <span class="effort-fill" style={{ width: Math.max(4, x(index)), background: tint }} />
      {levels.map((_, stop) => (
        <span key={stop} class={`effort-stop${stop < index ? " passed" : ""}`} style={{ left: x(stop) - 2, opacity: stop === index ? 0 : 1 }} />
      ))}
      <span class="effort-thumb" style={{ transform: `translateX(${x(index)}px)` }} />
      {dragging ? levels.map((name, stop) => (
        <span key={name} class={`effort-name${stop === index ? " on" : ""}`} style={{ left: Math.min(Math.max(x(stop), 18), RAIL - 18) }}>
          {capitalized(name)}
        </span>
      )) : null}
    </div>
  );
}

